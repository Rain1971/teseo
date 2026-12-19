//! Expulsar unidades extraíbles (USB, tarjetas) sin perder datos.
//!
//! El sistema copia a la memoria y escribe en el USB después, y al desmontar quita la
//! unidad de la lista de montajes *antes* de haber escrito lo que falta: que desaparezca
//! no significa que se pueda retirar. Por eso aquí se hace por pasos, y la unidad sigue en
//! la barra lateral, con lo que está haciendo, hasta el último:
//!
//! 1. Esperar a que acaben las copias de Teseo que la usan (y no dejar empezar otras).
//! 2. Escribir todo lo pendiente (`syncfs`), comprobando que no haya errores.
//! 3. Desmontar todas sus particiones con UDisks2, que responde cuando ha terminado.
//! 4. Apagarla (o expulsar el medio en lectores y discos ópticos). UDisks2 la abre en
//!    exclusiva y vacía su caché: si algo la usara todavía, no se apaga.
//! 5. Esperar a que el sistema deje de ver el disco.
//!
//! Solo se dice que se puede retirar si todo ha ido bien; ante la duda, se queda en la barra.

use crate::formatear::{self, Disco, UDISKS, Unidad};
use crate::{panel, red, trabajos, ui};
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Una expulsión en marcha.
pub struct Expulsion {
    pub nombre: String,
    /// Todos los puntos de montaje de la unidad al empezar.
    puntos: Vec<PathBuf>,
    /// Nombre del disco en el sistema (`sdb`) y su ruta en UDisks2.
    disco: String,
    ruta: String,
    /// Falló después de desmontar: sigue en la barra, con un botón para volver a intentarlo.
    pendiente: Cell<bool>,
    texto: RefCell<String>,
    /// Escribiendo lo pendiente: el texto lleva cuánto se ha escrito ya.
    escribiendo: Cell<bool>,
    vistas: RefCell<Vec<(glib::WeakRef<gtk::Label>, glib::WeakRef<gtk::ProgressBar>)>>,
}

thread_local! {
    static EN_CURSO: RefCell<Vec<Rc<Expulsion>>> = const { RefCell::new(Vec::new()) };
}

/// La ruta está en una unidad que se está expulsando.
pub fn en_curso(ruta: &Path) -> bool {
    EN_CURSO.with_borrow(|v| v.iter().any(|e| !e.pendiente.get() && dentro(ruta, &e.puntos)))
}

fn olvidar(e: &Rc<Expulsion>) {
    EN_CURSO.with_borrow_mut(|v| v.retain(|x| !Rc::ptr_eq(x, e)));
}

/// Las expulsiones en marcha, para la barra lateral.
pub fn activas() -> Vec<Rc<Expulsion>> {
    EN_CURSO.with_borrow(|v| v.clone())
}

/// La ruta es uno de los puntos de montaje o está dentro de alguno.
pub fn dentro(ruta: &Path, puntos: &[PathBuf]) -> bool {
    puntos.iter().any(|p| ruta.starts_with(p))
}

impl Expulsion {
    fn decir(&self, t: &str) {
        *self.texto.borrow_mut() = t.to_string();
        self.pintar();
    }

    fn pintar(&self) {
        let t = self.texto.borrow();
        self.vistas.borrow_mut().retain(|(l, b)| match (l.upgrade(), b.upgrade()) {
            (Some(l), Some(b)) => {
                l.set_text(&t);
                l.set_tooltip_text(Some(&t));
                if !self.pendiente.get() {
                    b.pulse();
                }
                true
            }
            _ => false,
        });
    }

    /// Fila de la barra lateral mientras dura la expulsión.
    pub fn fila(self: &Rc<Self>) -> gtk::Widget {
        let b = gtk::Button::new();
        b.add_css_class("lugar");
        b.add_css_class("expulsando");
        b.set_focusable(false);
        b.set_tooltip_text(Some("No la retires todavía: Teseo avisará cuando se pueda"));
        let f = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let i = ui::etiqueta("", "icono");
        i.set_markup("<span foreground='#f9e2af'>\u{f052}</span>");
        f.append(&i);
        let t = gtk::Box::new(gtk::Orientation::Vertical, 0);
        t.set_hexpand(true);
        let n = ui::etiqueta(&self.nombre, "nombre");
        n.set_xalign(0.0);
        n.set_ellipsize(gtk::pango::EllipsizeMode::End);
        t.append(&n);
        let a = ui::etiqueta("No la retires todavía", "extra");
        a.add_css_class("aviso-escritura");
        a.set_xalign(0.0);
        t.append(&a);
        let l = ui::etiqueta("", "extra");
        l.set_xalign(0.0);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        t.append(&l);
        let barra = gtk::ProgressBar::new();
        barra.add_css_class("uso");
        barra.set_pulse_step(0.12);
        barra.set_visible(!self.pendiente.get());
        t.append(&barra);
        f.append(&t);
        b.set_child(Some(&f));
        b.set_hexpand(true);
        self.vistas.borrow_mut().push((l.downgrade(), barra.downgrade()));
        self.pintar();
        let fila = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        fila.append(&b);
        if self.pendiente.get() {
            let r = ui::boton("\u{f052}", "Volver a intentarlo");
            r.add_css_class("mini");
            r.set_valign(gtk::Align::Center);
            let w = Rc::downgrade(self);
            r.connect_clicked(move |_| {
                if let Some(e) = w.upgrade().filter(|e| e.pendiente.get()) {
                    en_marcha(e);
                }
            });
            fila.append(&r);
        }
        fila.upcast()
    }
}

// ── Piezas ──────────────────────────────────────────────────────────

/// Cómo se termina con la unidad después de desmontarla.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Final {
    Apagar,
    Expulsar,
    /// El mismo aparato lleva otro disco con algo montado: no se puede desenchufar.
    Compartida(String),
    Nada,
}

/// Los USB se apagan. En un lector de tarjetas o un disco óptico se expulsa el medio (apagar
/// el lector obligaría a desenchufarlo). Si el aparato lleva más discos (una base de dos
/// bahías), se apaga con todos, y solo cuando ninguno tiene nada montado.
pub fn como_terminar(d: &Disco, todas: &[Unidad]) -> Final {
    let otro = todas.iter().find(|o| !d.aparato.is_empty() && o.disco.ruta != d.ruta && o.disco.aparato == d.aparato && o.montada());
    if let Some(o) = otro.filter(|_| !d.lector) {
        Final::Compartida(o.titulo())
    } else if d.apagable && !d.lector {
        Final::Apagar
    } else if d.expulsable {
        Final::Expulsar
    } else {
        Final::Nada
    }
}

/// El error de UDisks2 significa que algo usa todavía la unidad.
pub fn es_ocupado(m: &str) -> bool {
    let l = m.to_lowercase();
    l.contains("devicebusy") || l.contains("busy") || l.contains("ocupado") || l.contains("in use")
}

/// Errores que UDisks2 da después de comprobar que nada usa la unidad y de escribir lo que
/// quedara: está a salvo, solo que el aparato no admite que lo apaguen o lo expulsen.
/// Cualquier otro error (uno al escribir, por ejemplo) no permite decir que se puede retirar.
pub fn es_inofensivo(m: &str) -> bool {
    let l = m.to_lowercase();
    ["no usb device", "for device removal", "writing to sysfs file", "error ejecting"].iter().any(|t| l.contains(t))
}

/// Bytes escritos en un disco según su `stat` de sysfs (7.º campo, en sectores de 512).
pub fn bytes_escritos(stat: &str) -> Option<u64> {
    stat.split_whitespace().nth(6)?.parse::<u64>().ok().map(|s| s * 512)
}

fn escritos(disco: &str) -> Option<u64> {
    bytes_escritos(&std::fs::read_to_string(format!("/sys/class/block/{disco}/stat")).ok()?)
}

/// Escribe todo lo pendiente del sistema de archivos montado en `punto`. No vuelve hasta que
/// está en la unidad, y falla si algo no se ha podido escribir.
fn sincronizar(punto: &Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let d = match std::fs::File::open(punto) {
        Ok(d) => d,
        // Sin permiso para abrir su raíz, o ya desmontada: lo escribe el desmontaje.
        Err(e) if matches!(e.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound) => return Ok(()),
        Err(e) => return Err(e),
    };
    if unsafe { libc::syncfs(d.as_raw_fd()) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Programas con algo abierto (archivos o carpeta de trabajo) dentro de la unidad. Solo se ven
/// los del propio usuario.
fn programas_en(puntos: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        if !p.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let base = p.path();
        let sueltos = ["cwd", "root", "exe"].iter().map(|n| base.join(n));
        let abiertos = std::fs::read_dir(base.join("fd")).into_iter().flatten().flatten().map(|e| e.path());
        if sueltos.chain(abiertos).filter_map(|l| std::fs::read_link(l).ok()).any(|r| dentro(&r, puntos))
            && let Ok(n) = std::fs::read_to_string(base.join("comm"))
        {
            let n = n.trim().to_string();
            if !n.is_empty() && !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out.sort();
    out
}

fn texto_ocupada(programas: &[String]) -> String {
    if programas.is_empty() {
        "Algún programa la está usando. Cierra los archivos y las terminales que tengas abiertos en ella y vuelve a expulsarla.".into()
    } else {
        format!("La está usando: {}. Ciérralo y vuelve a expulsarla.", programas.join(", "))
    }
}

async fn llamar(c: &gio::DBusConnection, ruta: &str, iface: &str, metodo: &str) -> Result<(), String> {
    let args = glib::Variant::tuple_from_iter([formatear::opciones(&[])]);
    c.call_future(Some(UDISKS), ruta, iface, metodo, Some(&args), None, gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION, i32::MAX)
        .await
        .map(|_| ())
        .map_err(|e| e.message().to_string())
}

/// La unidad tal como está ahora, con todas las demás (None = ya no está).
async fn releer(ruta: &str) -> Result<Option<(Unidad, Vec<Unidad>)>, String> {
    let todas = gio::spawn_blocking(formatear::todas).await.map_err(|_| "Error al leer las unidades".to_string())??;
    let todas: Vec<Unidad> = todas.into_iter().map(|(u, _)| u).collect();
    Ok(todas.iter().find(|u| u.disco.ruta == ruta).cloned().map(|u| (u, todas)))
}

// ── El proceso ──────────────────────────────────────────────────────

const RETIRADA: &str = "La unidad se ha desconectado antes de terminar: puede haber archivos incompletos. Vuelve a conectarla y compruébalos.";
/// Cuánto se insiste si está ocupada: al desmontar (una miniatura a medio leer…) y al apagar.
const ESPERA_DESMONTAR: Duration = Duration::from_secs(5);
const ESPERA_APAGAR: Duration = Duration::from_secs(60);

const OTRA_VEZ_MONTADA: &str = "La unidad se ha vuelto a montar. Vuelve a expulsarla.";

/// Expulsa la unidad. Si acaba bien puede llevar una advertencia en vez del aviso normal.
async fn proceso(e: &Expulsion, c: &gio::DBusConnection) -> Result<Option<String>, String> {
    let ruta = e.ruta.as_str();
    // 1. Copias de Teseo en marcha.
    while trabajos::usan(&e.puntos) {
        e.decir("Esperando a que acabe la copia…");
        glib::timeout_future(Duration::from_millis(250)).await;
    }

    // 2. Escribir lo pendiente, con la unidad todavía montada.
    e.decir("Guardando los datos…");
    e.escribiendo.set(true);
    // Lo que tiene montado ahora: puede haber cambiado mientras se esperaba.
    let puntos: Vec<PathBuf> = match releer(ruta).await {
        Ok(Some((u, _))) => u.montajes().map(PathBuf::from).collect(),
        Ok(None) => return Err(RETIRADA.into()),
        Err(m) => return Err(m),
    };
    for p in puntos {
        let r = gio::spawn_blocking(move || sincronizar(&p)).await.unwrap_or_else(|_| Err(std::io::Error::other("error interno")));
        if let Err(err) = r {
            e.escribiendo.set(false);
            if matches!(releer(ruta).await, Ok(None)) {
                return Err(RETIRADA.into());
            }
            return Err(format!("No se han podido guardar todos los datos ({err}). La unidad sigue conectada: comprueba los últimos archivos que copiaste y vuelve a copiarlos."));
        }
    }
    e.escribiendo.set(false);

    // 3. Desmontar todo lo que tenga montado, aunque se haya montado después.
    e.decir("Desmontando…");
    let mut limite = Instant::now() + ESPERA_DESMONTAR;
    let (unidad, todas) = loop {
        let Some((u, d)) = releer(ruta).await? else { return Err(RETIRADA.into()) };
        let Some(b) = u.bloques().find(|b| !b.montajes.is_empty()) else { break (u, d) };
        match llamar(c, &b.ruta, "org.freedesktop.UDisks2.Filesystem", "Unmount").await {
            Ok(()) => limite = Instant::now() + ESPERA_DESMONTAR,
            Err(m) if m.contains("NotMounted") || es_ocupado(&m) => {
                if Instant::now() > limite {
                    let puntos = e.puntos.clone();
                    let p = gio::spawn_blocking(move || programas_en(&puntos)).await.unwrap_or_default();
                    return Err(texto_ocupada(&p));
                }
                glib::timeout_future(Duration::from_millis(400)).await;
            }
            Err(m) => return Err(formatear::limpiar_error(&m)),
        }
    };
    // Las particiones cifradas abiertas se cierran después de desmontar lo que llevan dentro.
    for b in unidad.bloques().filter(|b| !b.cifrado_de.is_empty() && b.cifrado_de != "/") {
        let limite = Instant::now() + ESPERA_DESMONTAR;
        while let Err(m) = llamar(c, &b.cifrado_de, "org.freedesktop.UDisks2.Encrypted", "Lock").await {
            if !es_ocupado(&m) || Instant::now() > limite {
                return Err(format!("No se ha podido cerrar el cifrado: {}", formatear::limpiar_error(&m)));
            }
            glib::timeout_future(Duration::from_millis(400)).await;
        }
    }

    // 4. Apagar o expulsar.
    let (metodo, texto) = match como_terminar(&unidad.disco, &todas) {
        Final::Apagar => ("PowerOff", "Apagando la unidad…"),
        Final::Expulsar => ("Eject", "Expulsando…"),
        Final::Compartida(otro) => return Ok(Some(format!("Está guardada y desmontada, pero no desenchufes el aparato todavía: lleva también «{otro}», que sigue montado. Expúlsalo antes."))),
        Final::Nada => return Ok(None),
    };
    e.decir(texto);
    let limite = Instant::now() + ESPERA_APAGAR;
    loop {
        let Err(m) = llamar(c, ruta, "org.freedesktop.UDisks2.Drive", metodo).await else { break };
        match releer(ruta).await {
            // Ya estaba desmontada y escrita: si ha desaparecido, es que se ha ido bien.
            Ok(None) => return Ok(None),
            Ok(Some((u, _))) if u.montada() => return Err(OTRA_VEZ_MONTADA.into()),
            _ => {}
        }
        if !es_ocupado(&m) {
            if es_inofensivo(&m) {
                eprintln!("teseo: {metodo}: {m}");
                break;
            }
            return Err(format!("Está desmontada, pero no se ha podido comprobar que todo quedara guardado: {}", formatear::limpiar_error(&m)));
        }
        if Instant::now() > limite {
            return Err("Está desmontada, pero el sistema dice que algo la sigue usando. No la retires todavía: cierra los programas que la usaran y vuelve a intentarlo con el botón de expulsar.".into());
        }
        e.decir("Esperando a que quede libre…");
        glib::timeout_future(Duration::from_secs(1)).await;
    }

    // 5. Que el sistema deje de ver el disco.
    if metodo == "PowerOff" {
        let nodo = PathBuf::from(format!("/sys/class/block/{}", e.disco));
        let limite = Instant::now() + Duration::from_secs(15);
        while nodo.exists() && Instant::now() < limite {
            glib::timeout_future(Duration::from_millis(150)).await;
        }
    } else {
        // Un lector puede aceptar la orden y dejar la tarjeta puesta: el automontaje la
        // volvería a montar. Se espera a que salga, o a ver que se queda sin montar.
        let limite = Instant::now() + Duration::from_secs(3);
        while Instant::now() < limite {
            glib::timeout_future(Duration::from_millis(300)).await;
            match releer(ruta).await? {
                None => return Ok(None),
                Some((u, _)) if u.montada() => return Err(OTRA_VEZ_MONTADA.into()),
                Some((u, _)) if !u.disco.con_medio => return Ok(None),
                _ => {}
            }
        }
    }
    if let Ok(Some((u, _))) = releer(ruta).await
        && u.montada()
    {
        return Err(OTRA_VEZ_MONTADA.into());
    }
    Ok(None)
}

/// Expulsa la unidad extraíble montada en `punto`. Devuelve `false` si no es una unidad
/// extraíble que conozca UDisks2 (disco interno, imagen…): de eso no se encarga.
pub fn expulsar(punto: &Path, nombre: &str) -> bool {
    if en_curso(punto) {
        return true;
    }
    let Ok(todas) = formatear::todas() else { return false };
    let Some(u) = todas.into_iter().map(|(u, _)| u).find(|u| u.montajes().any(|m| Path::new(m) == punto)) else { return false };
    if !u.disco.extraible || u.del_sistema() {
        return false;
    }
    let disco = Path::new(&u.bloque.nodo).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let e = Rc::new(Expulsion {
        nombre: nombre.to_string(),
        puntos: u.montajes().map(PathBuf::from).collect(),
        disco,
        ruta: u.disco.ruta.clone(),
        pendiente: Cell::new(false),
        texto: RefCell::new(String::new()),
        escribiendo: Cell::new(false),
        vistas: RefCell::new(Vec::new()),
    });
    // Un intento anterior de la misma unidad que se quedó a medias.
    EN_CURSO.with_borrow_mut(|v| {
        v.retain(|x| x.ruta != e.ruta);
        v.push(e.clone());
    });
    en_marcha(e);
    true
}

/// Lanza el proceso (o lo repite, si se quedó pendiente) y cuenta cómo ha ido.
fn en_marcha(e: Rc<Expulsion>) {
    e.pendiente.set(false);
    *e.texto.borrow_mut() = "Preparando…".into();
    red::avisar();

    // La barra se mueve y, mientras se escribe, se ve cuánto lleva.
    let (w, inicio) = (Rc::downgrade(&e), escritos(&e.disco));
    glib::timeout_add_local(Duration::from_millis(250), move || {
        let Some(e) = w.upgrade().filter(|e| !e.pendiente.get()) else { return glib::ControlFlow::Break };
        match (e.escribiendo.get(), inicio, escritos(&e.disco)) {
            (true, Some(a), Some(b)) if b > a => e.decir(&format!("Guardando los datos… {}", crate::archivos::tam_humano(b - a))),
            _ => e.pintar(),
        }
        glib::ControlFlow::Continue
    });

    glib::spawn_future_local(async move {
        // Si se cierra la ventana, Teseo sigue vivo hasta terminar.
        let app = gio::Application::default();
        let _vivo = app.as_ref().map(|a| a.hold());
        let r = match formatear::bus() {
            Ok(c) => proceso(&e, &c).await,
            Err(m) => Err(m),
        };
        // Desmontada pero sin terminar: se queda en la barra hasta que se pueda retirar.
        let desmontada = r.is_err() && matches!(releer(&e.ruta).await, Ok(Some((u, _))) if !u.montada());
        if desmontada {
            e.pendiente.set(true);
            *e.texto.borrow_mut() = "Expulsión sin terminar".into();
            vigilar_pendiente(&e);
        } else {
            olvidar(&e);
        }
        if r.is_ok() || desmontada {
            panel::salir_de(&e.puntos);
        }
        red::avisar();
        contar(&e.nombre, &r);
    });
}

/// Quita de la barra una unidad pendiente cuando ya no está enchufada o se ha vuelto a montar.
fn vigilar_pendiente(e: &Rc<Expulsion>) {
    let w = Rc::downgrade(e);
    glib::spawn_future_local(async move {
        loop {
            glib::timeout_future(Duration::from_secs(2)).await;
            let Some(e) = w.upgrade().filter(|e| e.pendiente.get()) else { return };
            let fuera = match releer(&e.ruta).await {
                Ok(Some((u, _))) => u.montada(),
                Ok(None) => true,
                Err(_) => false,
            };
            // Puede haberse vuelto a intentar mientras se leía.
            if fuera && e.pendiente.get() {
                olvidar(&e);
                red::avisar();
                return;
            }
        }
    });
}

fn contar(nombre: &str, r: &Result<Option<String>, String>) {
    let (titulo, cuerpo) = match r {
        Ok(None) => (format!("Ya puedes retirar «{nombre}»"), "Todo está guardado.".to_string()),
        Ok(Some(m)) => (format!("«{nombre}» está desmontada"), m.clone()),
        Err(m) => (format!("No se ha podido expulsar «{nombre}»"), m.clone()),
    };
    if !ui::hay_ventana() {
        // La ventana desde la que se pidió ya está cerrada: aviso del escritorio.
        if let Some(a) = gio::Application::default() {
            let n = gio::Notification::new(&titulo);
            n.set_body(Some(&cuerpo));
            a.send_notification(Some("expulsar"), &n);
        }
    } else if matches!(r, Ok(None)) {
        ui::aviso_largo(&titulo);
    } else {
        ui::modal(&titulo, &cuerpo).boton_cerrar("Entendido");
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn usb(ruta: &str) -> Disco {
        Disco { ruta: ruta.into(), extraible: true, con_medio: true, apagable: true, expulsable: true, ..Default::default() }
    }

    #[test]
    fn rutas_dentro_de_la_unidad() {
        let p = vec![PathBuf::from("/run/media/u/USB")];
        assert!(dentro(Path::new("/run/media/u/USB"), &p));
        assert!(dentro(Path::new("/run/media/u/USB/fotos/a.jpg"), &p));
        assert!(!dentro(Path::new("/run/media/u/USB2/a.jpg"), &p));
        assert!(!dentro(Path::new("/home/u"), &p));
    }

    fn unidad(d: &Disco, montaje: Option<&str>) -> Unidad {
        let bloque = formatear::Bloque { montajes: montaje.into_iter().map(String::from).collect(), ..Default::default() };
        Unidad { disco: d.clone(), bloque, particiones: vec![] }
    }

    #[test]
    fn apaga_los_usb_pero_no_los_lectores() {
        let d = usb("/a");
        assert_eq!(como_terminar(&d, &[unidad(&d, None)]), Final::Apagar);
        let lector = Disco { lector: true, ..usb("/a") };
        assert_eq!(como_terminar(&lector, &[unidad(&lector, None)]), Final::Expulsar);
        let fijo = Disco { apagable: false, expulsable: false, ..usb("/a") };
        assert_eq!(como_terminar(&fijo, &[unidad(&fijo, None)]), Final::Nada);
    }

    #[test]
    fn dos_discos_en_el_mismo_aparato() {
        let (a, b) = (Disco { aparato: "caja".into(), ..usb("/a") }, Disco { aparato: "caja".into(), ..usb("/b") });
        // El otro sigue montado: ni apagar ni decir que se puede desenchufar.
        assert!(matches!(como_terminar(&a, &[unidad(&a, None), unidad(&b, Some("/run/media/u/B"))]), Final::Compartida(_)));
        assert_eq!(como_terminar(&a, &[unidad(&a, None), unidad(&b, None)]), Final::Apagar);
        // Otro USB cualquiera no tiene nada que ver.
        let c = Disco { aparato: "otra".into(), ..usb("/c") };
        assert_eq!(como_terminar(&a, &[unidad(&a, None), unidad(&c, Some("/run/media/u/C"))]), Final::Apagar);
    }

    #[test]
    fn solo_perdona_los_errores_sin_riesgo() {
        let e = |m: &str| format!("GDBus.Error:org.freedesktop.UDisks2.Error.Failed: {m}");
        assert!(es_inofensivo(&e("No usb device")));
        assert!(es_inofensivo(&e("Error opening /sys/devices/x/remove for device removal: Permission denied")));
        assert!(!es_inofensivo(&e("Error syncing  /dev/sdb: Input/output error")));
        assert!(!es_inofensivo(&e("Error closing /dev/sdb (after syncing): Input/output error")));
        assert!(!es_inofensivo("GDBus.Error:org.freedesktop.UDisks2.Error.NotAuthorized: Not authorized to perform operation"));
        assert!(!es_inofensivo("GDBus.Error:org.freedesktop.DBus.Error.NoReply: Message recipient disconnected"));
    }

    #[test]
    fn reconoce_que_esta_ocupada() {
        assert!(es_ocupado("GDBus.Error:org.freedesktop.UDisks2.Error.DeviceBusy: Error unmounting /dev/sdb1: target is busy"));
        assert!(es_ocupado("GDBus.Error:org.freedesktop.UDisks2.Error.Failed: Error opening /dev/sdb: Dispositivo o recurso ocupado"));
        assert!(!es_ocupado("GDBus.Error:org.freedesktop.UDisks2.Error.NotAuthorized: Not authorized to perform operation"));
    }

    #[test]
    fn lee_lo_escrito() {
        assert_eq!(bytes_escritos("  120  0  960  33  40  5  2048  71  0  90  104 0 0 0 0 0 0"), Some(2048 * 512));
        assert_eq!(bytes_escritos(""), None);
    }

    #[test]
    fn sincroniza_y_ve_quien_usa_la_carpeta() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().canonicalize().unwrap();
        assert!(sincronizar(&p).is_ok());
        // Ya desmontada: no es un fallo al guardar.
        assert!(sincronizar(Path::new("/no/existe")).is_ok());
        assert!(programas_en(std::slice::from_ref(&p)).is_empty());
        let _f = std::fs::File::create(p.join("abierto")).unwrap();
        assert_eq!(programas_en(&[p]).len(), 1);
    }
}
