//! Vista rápida: Espacio muestra en grande lo seleccionado, como en macOS.
//! Imágenes, vídeo y audio, PDF, texto y código con colores, archivos
//! comprimidos, documentos de Office y resumen de carpetas. Con las flechas
//! se pasa al siguiente sin cerrarla.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme, ThemeSet};
use syntect::parsing::SyntaxSet;

use crate::archivos::{self, Entrada};
use crate::panel::{Panel, Ubic};
use crate::remoto;
use crate::ui;

static SINTAXIS: OnceLock<SyntaxSet> = OnceLock::new();
static TEMA: OnceLock<Theme> = OnceLock::new();

/// Carga las sintaxis en segundo plano al arrancar (tarda unas décimas).
pub fn precalentar() {
    std::thread::spawn(|| {
        sintaxis();
        tema();
    });
}

fn sintaxis() -> &'static SyntaxSet {
    SINTAXIS.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn tema() -> &'static Theme {
    TEMA.get_or_init(|| {
        let mut ts = ThemeSet::load_defaults();
        ts.themes.remove("base16-mocha.dark").or_else(|| ts.themes.remove("base16-ocean.dark")).unwrap_or_default()
    })
}

pub fn rect_redondo(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

pub struct VistaRapida {
    capa: gtk::Overlay,
    fondo: gtk::Box,
    tarjeta: gtk::Box,
    icono: gtk::Image,
    titulo: gtk::Label,
    sub: gtk::Label,
    nav: gtk::Label,
    cuerpo: gtk::Stack,
    abierta: Cell<bool>,
    actual: RefCell<Option<(Entrada, PathBuf)>>,
    turno: Cell<u64>,
    video: RefCell<Option<gtk::Video>>,
}

impl VistaRapida {
    pub fn new(capa: &gtk::Overlay) -> Rc<Self> {
        let fondo = gtk::Box::new(gtk::Orientation::Vertical, 0);
        fondo.add_css_class("vr-fondo");
        let tarjeta = gtk::Box::new(gtk::Orientation::Vertical, 0);
        tarjeta.add_css_class("vr-tarjeta");
        tarjeta.set_halign(gtk::Align::Center);
        tarjeta.set_valign(gtk::Align::Center);
        tarjeta.set_hexpand(true);
        tarjeta.set_vexpand(true);

        let cab = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        cab.add_css_class("vr-cab");
        let icono = gtk::Image::new();
        icono.set_pixel_size(32);
        cab.append(&icono);
        let textos = gtk::Box::new(gtk::Orientation::Vertical, 1);
        textos.set_hexpand(true);
        let titulo = ui::etiqueta("", "titulo");
        titulo.set_xalign(0.0);
        titulo.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let sub = ui::etiqueta("", "sub");
        sub.set_xalign(0.0);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
        textos.append(&titulo);
        textos.append(&sub);
        cab.append(&textos);
        let nav = ui::etiqueta("", "vr-nav");
        cab.append(&nav);
        let b_copiar = ui::boton("\u{f0c5}", "Copiar la ruta");
        let b_abrir = ui::boton_texto("Abrir", "primario");
        let b_cerrar = ui::boton("\u{f00d}", "Cerrar (Espacio / Esc)");
        cab.append(&b_copiar);
        cab.append(&b_abrir);
        cab.append(&b_cerrar);
        tarjeta.append(&cab);

        let cuerpo = gtk::Stack::new();
        cuerpo.set_transition_type(gtk::StackTransitionType::Crossfade);
        cuerpo.set_transition_duration(160);
        cuerpo.set_vexpand(true);
        cuerpo.add_css_class("vr-cuerpo");
        tarjeta.append(&cuerpo);
        fondo.append(&tarjeta);
        fondo.set_visible(false);
        fondo.set_can_target(true);
        capa.add_overlay(&fondo);

        let v = Rc::new(VistaRapida {
            capa: capa.clone(),
            fondo,
            tarjeta,
            icono,
            titulo,
            sub,
            nav,
            cuerpo,
            abierta: Cell::new(false),
            actual: RefCell::new(None),
            turno: Cell::new(0),
            video: RefCell::new(None),
        });
        let w = Rc::downgrade(&v);
        b_cerrar.connect_clicked(move |_| {
            if let Some(v) = w.upgrade() {
                v.cerrar();
            }
        });
        let w = Rc::downgrade(&v);
        b_abrir.connect_clicked(move |_| {
            if let Some(v) = w.upgrade() {
                v.abrir_con_app();
            }
        });
        let w = Rc::downgrade(&v);
        b_copiar.connect_clicked(move |b| {
            if let Some(v) = w.upgrade()
                && let Some((e, _)) = &*v.actual.borrow()
            {
                b.clipboard().set_text(&e.ruta);
                ui::aviso("Ruta copiada");
            }
        });
        // Clic en el fondo oscuro: cerrar.
        let gc = gtk::GestureClick::new();
        let w = Rc::downgrade(&v);
        gc.connect_released(move |g, _, x, y| {
            let Some(v) = w.upgrade() else { return };
            let Some(wid) = g.widget() else { return };
            let t = &v.tarjeta;
            let dentro = wid
                .compute_point(t, &gtk::graphene::Point::new(x as f32, y as f32))
                .is_some_and(|p| p.x() >= 0.0 && p.y() >= 0.0 && p.x() <= t.width() as f32 && p.y() <= t.height() as f32);
            if !dentro {
                v.cerrar();
            }
        });
        v.fondo.add_controller(gc);
        v
    }

    pub fn abierta(&self) -> bool {
        self.abierta.get()
    }

    pub fn abrir(self: &Rc<Self>, panel: &Panel) {
        let sel = panel.seleccionadas();
        let e = match sel.first() {
            Some(e) => e.clone(),
            None => match panel.mover_seleccion(0, false) {
                Some(e) => e,
                None => return,
            },
        };
        let w = self.capa.width() as f64;
        let h = self.capa.height() as f64;
        self.tarjeta.set_size_request((w * 0.80).max(420.0) as i32, (h * 0.84).max(320.0) as i32);
        self.fondo.set_visible(true);
        self.abierta.set(true);
        let (f, t) = (self.fondo.clone(), self.tarjeta.clone());
        glib::timeout_add_local_once(Duration::from_millis(16), move || {
            f.add_css_class("visible");
            t.add_css_class("visible");
        });
        self.mostrar(panel, e);
    }

    pub fn cerrar(&self) {
        if !self.abierta.replace(false) {
            return;
        }
        if let Some(v) = self.video.take() {
            if let Some(m) = v.media_stream() {
                m.pause();
            }
            v.set_file(None::<&gio::File>);
        }
        self.tarjeta.remove_css_class("visible");
        self.fondo.remove_css_class("visible");
        self.turno.set(self.turno.get() + 1);
        let f = self.fondo.clone();
        let t = self.tarjeta.clone();
        let c = self.cuerpo.clone();
        glib::timeout_add_local_once(Duration::from_millis(240), move || {
            f.set_visible(false);
            t.set_size_request(-1, -1);
            while let Some(h) = c.first_child() {
                c.remove(&h);
            }
        });
    }

    fn abrir_con_app(&self) {
        if let Some((_, local)) = &*self.actual.borrow() {
            archivos::abrir(&local.to_string_lossy());
        }
        self.cerrar();
    }

    /// Pasa al anterior o al siguiente (flechas).
    pub fn mover(self: &Rc<Self>, panel: &Panel, delta: i32, vertical: bool) {
        if let Some(e) = panel.mover_seleccion(delta, vertical) {
            self.mostrar(panel, e);
        }
    }

    pub fn mostrar(self: &Rc<Self>, panel: &Panel, e: Entrada) {
        let turno = self.turno.get() + 1;
        self.turno.set(turno);
        if let Some(v) = self.video.take() {
            if let Some(m) = v.media_stream() {
                m.pause();
            }
        }
        self.icono.set_from_gicon(&e.icono());
        self.titulo.set_text(&e.nombre);
        let tipo = gio::content_type_get_description(&gio::content_type_from_mime_type(&e.tipo()).unwrap_or_else(|| e.tipo().into()));
        let mut sub = vec![tipo.to_string()];
        if !e.dir {
            sub.push(archivos::tam_humano(e.tam));
        }
        sub.push(archivos::fecha_larga(e.mtime));
        if e.remota {
            sub.push("en el servidor".into());
        }
        self.sub.set_text(&sub.join("  ·  "));
        let pos = panel.posiciones().first().copied().unwrap_or(0);
        self.nav.set_text(&format!("{} / {}   ← →", pos + 1, panel.n()));

        // Las remotas se bajan antes a la caché.
        let conexion = match panel.ubic() {
            Ubic::Remota(c, _) => Some(c),
            _ => None,
        };
        let yo = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let local = if e.remota {
                let Some(c) = conexion else { return };
                if e.dir {
                    PathBuf::from(&e.ruta)
                } else if e.tam > 80 * 1024 * 1024 {
                    if let Some(v) = yo.upgrade() {
                        v.poner(turno, generico(&e, Some("Es demasiado grande para verlo sin descargarlo")));
                    }
                    return;
                } else {
                    if let Some(v) = yo.upgrade() {
                        v.poner(turno, cargando("Descargando para la vista previa…"));
                    }
                    match bajar_a_cache(c, &e).await {
                        Ok(p) => p,
                        Err(err) => {
                            if let Some(v) = yo.upgrade() {
                                v.poner(turno, generico(&e, Some(&err)));
                            }
                            return;
                        }
                    }
                }
            } else {
                PathBuf::from(&e.ruta)
            };
            let Some(v) = yo.upgrade() else { return };
            if v.turno.get() != turno {
                return;
            }
            *v.actual.borrow_mut() = Some((e.clone(), local.clone()));
            let w = v.contenido(&e, &local, turno).await;
            if let Some(w) = w {
                v.poner(turno, w);
            }
        });
    }

    fn poner(&self, turno: u64, w: gtk::Widget) {
        if self.turno.get() != turno || !self.abierta.get() {
            return;
        }
        let viejos: Vec<gtk::Widget> = {
            let mut v = Vec::new();
            let mut h = self.cuerpo.first_child();
            while let Some(x) = h {
                h = x.next_sibling();
                v.push(x);
            }
            v
        };
        let nombre = format!("v{turno}");
        self.cuerpo.add_named(&w, Some(&nombre));
        self.cuerpo.set_visible_child_name(&nombre);
        let c = self.cuerpo.clone();
        glib::timeout_add_local_once(Duration::from_millis(220), move || {
            for x in viejos {
                if x.parent().is_some() {
                    c.remove(&x);
                }
            }
        });
    }

    async fn contenido(self: &Rc<Self>, e: &Entrada, local: &Path, turno: u64) -> Option<gtk::Widget> {
        if e.dir {
            if e.remota {
                return Some(generico(e, Some("Carpeta del servidor: pulsa Intro para entrar")));
            }
            return Some(carpeta(local, turno, Rc::downgrade(self)));
        }
        let mime = detectar(local, e);
        let ext = e.extension();
        if mime.starts_with("image/") && ext != "psd" && ext != "xcf" {
            return Some(imagen(local));
        }
        if mime.starts_with("video/") || mime.starts_with("audio/") {
            let v = gtk::Video::for_filename(Some(local));
            v.set_autoplay(true);
            v.set_loop(mime.starts_with("video/"));
            v.set_vexpand(true);
            *self.video.borrow_mut() = Some(v.clone());
            if mime.starts_with("audio/") {
                let caja = gtk::Box::new(gtk::Orientation::Vertical, 14);
                caja.set_valign(gtk::Align::Center);
                let i = gtk::Image::from_gicon(&e.icono());
                i.set_pixel_size(160);
                i.add_css_class("vr-icono");
                caja.append(&i);
                v.set_vexpand(false);
                v.set_size_request(480, 60);
                v.set_halign(gtk::Align::Center);
                caja.append(&v);
                return Some(caja.upcast());
            }
            return Some(v.upcast());
        }
        if mime == "application/pdf" {
            return Some(pdf(local, turno, Rc::downgrade(self)));
        }
        if es_comprimido(&mime, &e.nombre) {
            return Some(comprimido(local, turno, Rc::downgrade(self)));
        }
        if matches!(ext.as_str(), "docx" | "odt" | "pptx" | "odp" | "xlsx" | "ods") {
            return Some(oficina(local, &ext, turno, Rc::downgrade(self)));
        }
        if es_texto(&mime, &ext) || e.tam < 2 * 1024 * 1024 && pareca_texto(local) {
            return Some(texto(local, &e.nombre, turno, Rc::downgrade(self)));
        }
        Some(generico(e, None))
    }
}

/// Tipo real mirando también el contenido (local).
fn detectar(local: &Path, e: &Entrada) -> String {
    let mut buf = [0u8; 4096];
    let n = std::fs::File::open(local).and_then(|mut f| std::io::Read::read(&mut f, &mut buf)).unwrap_or(0);
    let (ct, _) = gio::content_type_guess(Some(&e.nombre), Some(&buf[..n]));
    gio::content_type_get_mime_type(&ct).map(|m| m.to_string()).unwrap_or_else(|| e.tipo())
}

fn es_texto(mime: &str, ext: &str) -> bool {
    mime.starts_with("text/")
        || matches!(
            mime,
            "application/json" | "application/xml" | "application/x-shellscript" | "application/javascript" | "application/toml" | "application/x-yaml" | "application/sql"
        )
        || matches!(
            ext,
            "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp" | "go" | "java" | "kt" | "swift" | "rb" | "php" | "lua" | "sh" | "zsh" | "bash"
                | "fish" | "toml" | "yaml" | "yml" | "json" | "jsonc" | "md" | "conf" | "ini" | "cfg" | "css" | "scss" | "html" | "xml" | "svg" | "sql" | "log"
                | "txt" | "csv" | "service" | "desktop" | "lock" | "gitignore" | "env" | "cs" | "dart" | "vue" | "zig" | "nix" | "mk" | "cmake" | "tex"
        )
}

fn pareca_texto(p: &Path) -> bool {
    let mut buf = [0u8; 2048];
    let n = std::fs::File::open(p).and_then(|mut f| std::io::Read::read(&mut f, &mut buf)).unwrap_or(0);
    n > 0 && !buf[..n].contains(&0) && std::str::from_utf8(&buf[..n]).is_ok()
}

fn es_comprimido(mime: &str, nombre: &str) -> bool {
    let n = nombre.to_lowercase();
    mime.contains("zip")
        || mime.contains("tar")
        || mime.contains("7z")
        || mime.contains("rar")
        || [".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar.zst", ".zip", ".7z", ".rar", ".deb", ".jar", ".apk", ".iso"]
            .iter()
            .any(|s| n.ends_with(s))
}

async fn bajar_a_cache(c: std::sync::Arc<remoto::Conexion>, e: &Entrada) -> Result<PathBuf, String> {
    let dir = glib::user_cache_dir().join("teseo").join("remotos").join(format!("{}-{}", c.srv.host, c.srv.usuario));
    let destino = dir.join(e.ruta.trim_start_matches('/'));
    if let Ok(m) = std::fs::metadata(&destino)
        && m.len() == e.tam
    {
        return Ok(destino);
    }
    if let Some(p) = destino.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let (ruta, d2) = (e.ruta.clone(), destino.clone());
    remoto::en_rt(async move { c.bajar(&ruta, &d2, &|_, _| {}, &|| false).await }).await?;
    Ok(destino)
}

/// Doble clic en un archivo remoto: se baja a la caché y se abre.
pub fn abrir_remoto(panel: &Panel, e: &Entrada) {
    let Ubic::Remota(c, _) = panel.ubic() else { return };
    let e = e.clone();
    ui::aviso(&format!("Abriendo «{}»…", e.nombre));
    glib::spawn_future_local(async move {
        match bajar_a_cache(c, &e).await {
            Ok(p) => archivos::abrir(&p.to_string_lossy()),
            Err(err) => ui::aviso_error(&err),
        }
    });
}

// ── Tipos de vista ──────────────────────────────────────────────────

fn cargando(t: &str) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.set_valign(gtk::Align::Center);
    let s = gtk::Spinner::new();
    s.set_spinning(true);
    s.set_size_request(32, 32);
    b.append(&s);
    b.append(&ui::etiqueta(t, "vr-nav"));
    b.upcast()
}

fn dato(k: &str, v: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    b.add_css_class("vr-dato");
    let kl = ui::etiqueta(k, "k");
    kl.set_xalign(1.0);
    kl.set_width_request(130);
    let vl = ui::etiqueta(v, "v");
    vl.set_xalign(0.0);
    vl.set_selectable(true);
    vl.set_wrap(true);
    b.append(&kl);
    b.append(&vl);
    b
}

fn generico(e: &Entrada, nota: Option<&str>) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    let i = gtk::Image::from_gicon(&e.icono());
    i.set_pixel_size(150);
    i.add_css_class("vr-icono");
    b.append(&i);
    let t = ui::etiqueta(&e.nombre, "titulo-dialogo");
    t.set_wrap(true);
    b.append(&t);
    if !e.dir {
        b.append(&dato("Tamaño", &format!("{} ({} bytes)", archivos::tam_humano(e.tam), e.tam)));
    }
    b.append(&dato("Modificado", &archivos::fecha_larga(e.mtime)));
    b.append(&dato("Permisos", &permisos(e.modo)));
    if !e.remota && let Ok(o) = std::process::Command::new("file").arg("-b").arg(&e.ruta).output() {
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !s.is_empty() {
            b.append(&dato("Contenido", &s));
        }
    }
    if let Some(n) = nota {
        let l = ui::etiqueta(n, "vr-nav");
        l.set_margin_top(8);
        b.append(&l);
    }
    b.upcast()
}

fn permisos(m: u32) -> String {
    let mut s = String::new();
    for i in (0..3).rev() {
        let b = (m >> (i * 3)) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    format!("{s}  ({:o})", m & 0o7777)
}

fn imagen(p: &Path) -> gtk::Widget {
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let pic = gtk::Picture::for_filename(p);
    pic.set_content_fit(gtk::ContentFit::Contain);
    pic.set_can_shrink(true);
    pic.set_vexpand(true);
    caja.append(&pic);
    if let Some((_, w, h)) = gtk::gdk_pixbuf::Pixbuf::file_info(p) {
        let l = ui::etiqueta(&format!("{w} × {h} px"), "vr-nav");
        caja.append(&l);
    }
    caja.upcast()
}

type Debil = std::rc::Weak<VistaRapida>;

fn carpeta(p: &Path, turno: u64, v: Debil) -> gtk::Widget {
    let caja = gtk::Box::new(gtk::Orientation::Horizontal, 30);
    caja.set_valign(gtk::Align::Center);
    caja.set_halign(gtk::Align::Center);
    let i = gtk::Image::from_icon_name(archivos::icono_carpeta(&p.to_string_lossy()));
    i.set_pixel_size(170);
    i.add_css_class("vr-icono");
    caja.append(&i);
    let datos = gtk::Box::new(gtk::Orientation::Vertical, 8);
    datos.set_valign(gtk::Align::Center);
    let etqs = crate::etiquetas::de(&p.to_string_lossy());
    if !etqs.is_empty() {
        let f = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        for e in &etqs {
            f.append(&crate::etiquetas::circulo(&e.color, 12));
            f.append(&ui::etiqueta(&e.nombre, ""));
        }
        datos.append(&f);
    }
    let tam = dato("Tamaño", "calculando…");
    let n = dato("Contenido", "…");
    datos.append(&n);
    datos.append(&tam);
    let lista = gtk::Box::new(gtk::Orientation::Vertical, 2);
    lista.set_margin_top(10);
    datos.append(&lista);
    caja.append(&datos);
    let p = p.to_path_buf();
    glib::spawn_future_local(async move {
        let p2 = p.clone();
        let hijos = gio::spawn_blocking(move || archivos::listar_local(&p2).unwrap_or_default()).await.unwrap_or_default();
        let ndirs = hijos.iter().filter(|e| e.dir).count();
        if let Some(l) = n.last_child().and_downcast::<gtk::Label>() {
            l.set_text(&format!("{} elementos · {} carpetas", hijos.len(), ndirs));
        }
        let mut recientes = hijos.clone();
        recientes.sort_by_key(|e| -e.mtime);
        for e in recientes.iter().filter(|e| !e.oculta()).take(10) {
            let f = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let i = gtk::Image::from_gicon(&e.icono());
            i.set_pixel_size(16);
            f.append(&i);
            let l = ui::etiqueta(&e.nombre, "");
            l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            l.set_max_width_chars(40);
            f.append(&l);
            let d = ui::etiqueta(&archivos::fecha_corta(e.mtime), "vr-nav");
            f.append(&d);
            lista.append(&f);
        }
        let t = gio::spawn_blocking(move || archivos::medir(&[p])).await.unwrap_or((0, 0));
        if v.upgrade().is_some_and(|v| v.turno.get() == turno)
            && let Some(l) = tam.last_child().and_downcast::<gtk::Label>()
        {
            l.set_text(&format!("{} en {} archivos", archivos::tam_humano(t.0), t.1));
        }
    });
    caja.upcast()
}

fn texto(p: &Path, nombre: &str, turno: u64, v: Debil) -> gtk::Widget {
    let marco = gtk::Box::new(gtk::Orientation::Vertical, 0);
    marco.add_css_class("vr-codigo-marco");
    marco.set_vexpand(true);
    let sw = gtk::ScrolledWindow::new();
    sw.set_vexpand(true);
    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let lineas = ui::etiqueta("", "vr-lineas");
    lineas.set_yalign(0.0);
    lineas.set_xalign(1.0);
    lineas.set_valign(gtk::Align::Start);
    let codigo = gtk::Label::new(None);
    codigo.add_css_class("vr-codigo");
    codigo.set_xalign(0.0);
    codigo.set_yalign(0.0);
    codigo.set_valign(gtk::Align::Start);
    codigo.set_selectable(true);
    codigo.set_hexpand(true);
    fila.append(&lineas);
    fila.append(&codigo);
    sw.set_child(Some(&fila));
    marco.append(&sw);
    codigo.set_text("…");
    let p = p.to_path_buf();
    let nombre = nombre.to_string();
    glib::spawn_future_local(async move {
        let r = gio::spawn_blocking(move || resaltar(&p, &nombre)).await;
        let Ok((markup, n, recortado)) = r else { return };
        if !v.upgrade().is_some_and(|v| v.turno.get() == turno) {
            return;
        }
        let nums: Vec<String> = (1..=n).map(|i| i.to_string()).collect();
        lineas.set_text(&nums.join("\n"));
        codigo.set_markup(&markup);
        codigo.set_selectable(true);
        if recortado {
            let l = ui::etiqueta("Vista recortada: el archivo es más largo", "vr-nav");
            l.set_margin_top(6);
            if let Some(m) = codigo.ancestor(gtk::Box::static_type()).and_then(|f| f.parent()).and_then(|s| s.parent()).and_downcast::<gtk::Box>() {
                m.append(&l);
            }
        }
    });
    marco.upcast()
}

/// Colorea el código con syntect y devuelve marcado de Pango.
fn resaltar(p: &Path, nombre: &str) -> (String, usize, bool) {
    const MAX_BYTES: usize = 600 * 1024;
    const MAX_LINEAS: usize = 4000;
    let datos = std::fs::read(p).unwrap_or_default();
    let recortado_bytes = datos.len() > MAX_BYTES;
    let t = String::from_utf8_lossy(&datos[..datos.len().min(MAX_BYTES)]).replace('\t', "    ");
    let ss = sintaxis();
    let ext = Path::new(nombre).extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    let syn = ss
        .find_syntax_by_extension(&ext)
        .or_else(|| ss.find_syntax_by_token(&ext))
        .or_else(|| t.lines().next().and_then(|l| ss.find_syntax_by_first_line(l)))
        .unwrap_or_else(|| ss.find_syntax_plain_text());
    let mut h = HighlightLines::new(syn, tema());
    let mut out = String::with_capacity(t.len() * 2);
    let mut n = 0;
    let mut recortado = recortado_bytes;
    for linea in syntect::util::LinesWithEndings::from(&t) {
        n += 1;
        if n > MAX_LINEAS {
            recortado = true;
            n -= 1;
            break;
        }
        match h.highlight_line(linea, ss) {
            Ok(trozos) => {
                for (st, s) in trozos {
                    let c = st.foreground;
                    let mut span = format!("<span foreground='#{:02x}{:02x}{:02x}'", c.r, c.g, c.b);
                    if st.font_style.contains(FontStyle::BOLD) {
                        span.push_str(" weight='bold'");
                    }
                    if st.font_style.contains(FontStyle::ITALIC) {
                        span.push_str(" style='italic'");
                    }
                    span.push('>');
                    out.push_str(&span);
                    out.push_str(&glib::markup_escape_text(s.trim_end_matches('\n')));
                    out.push_str("</span>");
                    if s.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            Err(_) => out.push_str(&glib::markup_escape_text(linea)),
        }
    }
    (out.trim_end().to_string(), n.max(1), recortado)
}

fn pdf(p: &Path, turno: u64, v: Debil) -> gtk::Widget {
    let sw = gtk::ScrolledWindow::new();
    sw.set_vexpand(true);
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 10);
    caja.set_halign(gtk::Align::Center);
    caja.append(&cargando("Preparando las páginas…"));
    sw.set_child(Some(&caja));
    if !archivos::existe_programa("pdftoppm") {
        while let Some(h) = caja.first_child() {
            caja.remove(&h);
        }
        caja.append(&ui::etiqueta("Instala poppler-utils para ver los PDF", "vr-nav"));
        return sw.upcast();
    }
    let p = p.to_path_buf();
    glib::spawn_future_local(async move {
        let dir = glib::user_cache_dir().join("teseo").join("pdf").join(format!("{turno}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let (p2, d2) = (p.clone(), dir.clone());
        let paginas = gio::spawn_blocking(move || {
            let _ = std::process::Command::new("pdftoppm")
                .args(["-png", "-r", "80", "-f", "1", "-l", "8"])
                .arg(&p2)
                .arg(d2.join("p"))
                .output();
            let mut v: Vec<PathBuf> = std::fs::read_dir(&d2).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            v.sort();
            let total = std::process::Command::new("pdfinfo")
                .arg(&p2)
                .output()
                .ok()
                .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().find(|l| l.starts_with("Pages:")).map(|l| l[6..].trim().to_string()));
            (v, total)
        })
        .await
        .unwrap_or_default();
        if !v.upgrade().is_some_and(|v| v.turno.get() == turno) {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        while let Some(h) = caja.first_child() {
            caja.remove(&h);
        }
        if let Some(t) = &paginas.1 {
            caja.append(&ui::etiqueta(&format!("{t} páginas"), "vr-nav"));
        }
        for img in &paginas.0 {
            // Se carga en memoria para poder borrar el temporal.
            if let Ok(t) = gtk::gdk::Texture::from_filename(img) {
                let pic = gtk::Picture::for_paintable(&t);
                pic.add_css_class("vr-pagina");
                pic.set_can_shrink(false);
                caja.append(&pic);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    });
    sw.upcast()
}

fn lista_monoespacio(lineas: &[String], cabecera: &str) -> gtk::Widget {
    let marco = gtk::Box::new(gtk::Orientation::Vertical, 6);
    marco.append(&ui::etiqueta(cabecera, "vr-nav"));
    let fondo = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fondo.add_css_class("vr-codigo-marco");
    fondo.set_vexpand(true);
    let sw = gtk::ScrolledWindow::new();
    sw.set_vexpand(true);
    let l = gtk::Label::new(Some(&lineas.join("\n")));
    l.add_css_class("vr-codigo");
    l.set_xalign(0.0);
    l.set_yalign(0.0);
    l.set_selectable(true);
    l.set_margin_start(12);
    sw.set_child(Some(&l));
    fondo.append(&sw);
    marco.append(&fondo);
    marco.upcast()
}

fn comprimido(p: &Path, turno: u64, v: Debil) -> gtk::Widget {
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 0);
    caja.set_vexpand(true);
    caja.append(&cargando("Leyendo el contenido…"));
    let p = p.to_path_buf();
    let c2 = caja.clone();
    glib::spawn_future_local(async move {
        let lineas = gio::spawn_blocking(move || listar_comprimido(&p)).await.unwrap_or_default();
        if !v.upgrade().is_some_and(|v| v.turno.get() == turno) {
            return;
        }
        while let Some(h) = c2.first_child() {
            c2.remove(&h);
        }
        let n = lineas.len();
        let cab = format!("{n} elementos dentro");
        let mostrar: Vec<String> = lineas.into_iter().take(3000).collect();
        c2.append(&lista_monoespacio(&mostrar, &cab));
    });
    caja.upcast()
}

fn listar_comprimido(p: &Path) -> Vec<String> {
    let n = p.to_string_lossy().to_lowercase();
    let tar = [".tar", ".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar.zst"].iter().any(|s| n.ends_with(s));
    let out = if tar {
        std::process::Command::new("tar").arg("tf").arg(p).output()
    } else {
        std::process::Command::new("7z").args(["l", "-ba", "-slt"]).arg(p).output()
    };
    let Ok(o) = out else { return vec!["No se pudo leer (¿falta 7z?)".into()] };
    let s = String::from_utf8_lossy(&o.stdout);
    if tar {
        s.lines().map(String::from).collect()
    } else {
        // Formato técnico de 7z: bloques "Path = …".
        s.lines().filter_map(|l| l.strip_prefix("Path = ")).map(String::from).collect()
    }
}

fn oficina(p: &Path, ext: &str, turno: u64, v: Debil) -> gtk::Widget {
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 0);
    caja.set_vexpand(true);
    caja.append(&cargando("Extrayendo el texto…"));
    let p = p.to_path_buf();
    let ext = ext.to_string();
    let c2 = caja.clone();
    glib::spawn_future_local(async move {
        let t = gio::spawn_blocking(move || texto_oficina(&p, &ext)).await.unwrap_or_default();
        if !v.upgrade().is_some_and(|v| v.turno.get() == turno) {
            return;
        }
        while let Some(h) = c2.first_child() {
            c2.remove(&h);
        }
        let sw = gtk::ScrolledWindow::new();
        sw.set_vexpand(true);
        let hoja = gtk::Label::new(Some(if t.trim().is_empty() { "(sin texto que mostrar)" } else { &t }));
        hoja.set_wrap(true);
        hoja.set_xalign(0.0);
        hoja.set_yalign(0.0);
        hoja.set_selectable(true);
        hoja.set_max_width_chars(100);
        hoja.set_margin_start(30);
        hoja.set_margin_end(30);
        hoja.set_margin_top(14);
        let marco = gtk::Box::new(gtk::Orientation::Vertical, 0);
        marco.add_css_class("vr-codigo-marco");
        marco.append(&hoja);
        sw.set_child(Some(&marco));
        c2.append(&sw);
    });
    caja.upcast()
}

/// Texto de un documento de Office u OpenDocument (sin formato).
fn texto_oficina(p: &Path, ext: &str) -> String {
    let dentro: &[&str] = match ext {
        "docx" => &["word/document.xml"],
        "pptx" => &["ppt/slides/*.xml"],
        "xlsx" => &["xl/sharedStrings.xml"],
        _ => &["content.xml"],
    };
    let mut todo = String::new();
    for d in dentro {
        let Ok(o) = std::process::Command::new("7z").args(["e", "-so"]).arg(p).arg(d).output() else { continue };
        todo.push_str(&String::from_utf8_lossy(&o.stdout));
    }
    // Saltos de párrafo y fuera etiquetas.
    let todo = todo
        .replace("</w:p>", "\n")
        .replace("</text:p>", "\n")
        .replace("</text:h>", "\n\n")
        .replace("</a:p>", "\n")
        .replace("</si>", "\n")
        .replace("<w:tab/>", "\t");
    let mut out = String::with_capacity(todo.len() / 3);
    let mut dentro_etiqueta = false;
    for c in todo.chars() {
        match c {
            '<' => dentro_etiqueta = true,
            '>' => dentro_etiqueta = false,
            c if !dentro_etiqueta => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'")
}
