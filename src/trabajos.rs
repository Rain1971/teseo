//! Copias y movimientos en segundo plano (local ↔ local, local ↔ SFTP),
//! con su tarjeta de progreso animada en la esquina de la ventana.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;

use crate::archivos::{self, tam_humano};
use crate::remoto::{self, Conexion};
use crate::ui;

thread_local! {
    static CAJA: RefCell<Option<gtk::Box>> = const { RefCell::new(None) };
    /// Rutas de este equipo que usa cada copia en marcha (de dónde lee y dónde escribe).
    static EN_USO: RefCell<Vec<(u64, Vec<PathBuf>)>> = const { RefCell::new(Vec::new()) };
    static SIGUIENTE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Alguna copia en marcha lee o escribe en estas unidades.
pub fn usan(puntos: &[PathBuf]) -> bool {
    EN_USO.with_borrow(|v| v.iter().any(|(_, rs)| rs.iter().any(|r| crate::expulsar::dentro(r, puntos))))
}

/// Las rutas locales de un trabajo, siguiendo enlaces (un acceso directo a un USB es el USB).
fn locales(de: &Sitio, rutas: &[String], a: &Sitio, destino: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if matches!(de, Sitio::Local) {
        v.extend(rutas.iter().map(PathBuf::from));
    }
    if matches!(a, Sitio::Local) {
        v.push(PathBuf::from(destino));
    }
    let reales: Vec<PathBuf> = v.iter().filter_map(|p| p.canonicalize().ok()).collect();
    v.extend(reales);
    v
}

pub fn registrar(caja: &gtk::Box) {
    CAJA.with_borrow_mut(|c| *c = Some(caja.clone()));
}

/// Dónde está algo: en este equipo o en un servidor.
#[derive(Clone, Debug)]
pub enum Sitio {
    Local,
    Remoto(Arc<Conexion>),
}

impl Sitio {
    fn misma(&self, o: &Sitio) -> bool {
        match (self, o) {
            (Sitio::Local, Sitio::Local) => true,
            (Sitio::Remoto(a), Sitio::Remoto(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tipo {
    Copiar,
    Mover,
}

enum Msg {
    Total(u64),
    Archivo(String),
    Fin(Result<Vec<(String, String)>, String>),
}

/// Copia o mueve `rutas` (en `de`) a la carpeta `destino` (en `a`). Devuelve `false` si no se
/// ha empezado porque una de las unidades se está expulsando.
pub fn lanzar(tipo: Tipo, de: Sitio, rutas: Vec<String>, a: Sitio, destino: String, al_terminar: impl Fn() + 'static) -> bool {
    if rutas.is_empty() {
        return true;
    }
    if matches!((&de, &a), (Sitio::Remoto(x), Sitio::Remoto(y)) if !Arc::ptr_eq(x, y)) {
        ui::aviso_error("Entre dos servidores distintos todavía no: pásalo primero a una carpeta local");
        return true;
    }
    if de.misma(&a)
        && rutas.iter().any(|r| {
            let p = remoto::padre(r).unwrap_or_default();
            tipo == Tipo::Mover && p == destino
        })
    {
        return true; // mover a la misma carpeta: nada que hacer
    }
    let en_uso = locales(&de, &rutas, &a, &destino);
    if en_uso.iter().any(|r| crate::expulsar::en_curso(r)) {
        ui::aviso_error("Esa unidad se está expulsando");
        return false;
    }
    let id = SIGUIENTE.replace(SIGUIENTE.get() + 1);
    EN_USO.with_borrow_mut(|v| v.push((id, en_uso)));
    let cancelar = Arc::new(AtomicBool::new(false));
    let hecho = Arc::new(AtomicU64::new(0));
    let (tx, rx) = async_channel::unbounded::<Msg>();

    let n = rutas.len();
    let primero = rutas[0].rsplit('/').next().unwrap_or("").to_string();
    let verbo = match tipo {
        Tipo::Copiar => "Copiando",
        Tipo::Mover => "Moviendo",
    };
    let titulo = if n == 1 { format!("{verbo} «{primero}»") } else { format!("{verbo} {n} elementos") };
    let hacia = match &a {
        Sitio::Local => format!("a {}", archivos::bonita(&destino)),
        Sitio::Remoto(c) => format!("a {}:{}", c.srv.titulo(), destino),
    };
    let tarjeta = Tarjeta::nueva(&titulo, &hacia, cancelar.clone());

    // El trabajo corre en el runtime de red (sirve igual para lo local).
    {
        let (cancelar, hecho, tx) = (cancelar.clone(), hecho.clone(), tx.clone());
        remoto::rt().spawn(async move {
            let r = ejecutar(tipo, de, rutas, a, destino, cancelar, hecho, tx.clone()).await;
            let _ = tx.send(Msg::Fin(r)).await;
        });
    }

    let inicio = Instant::now();
    let total = std::rc::Rc::new(std::cell::Cell::new(0u64));
    // Refresco de la barra cada 100 ms (sin inundar GTK de mensajes).
    {
        let (t, hecho, total) = (tarjeta.clone(), hecho.clone(), total.clone());
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if t.terminada.get() {
                return glib::ControlFlow::Break;
            }
            let h = hecho.load(Ordering::Relaxed);
            let tot = total.get();
            if tot > 0 {
                t.barra.set_fraction((h as f64 / tot as f64).min(1.0));
                let s = inicio.elapsed().as_secs_f64().max(0.1);
                let vel = h as f64 / s;
                let resta = if vel > 1.0 { ((tot.saturating_sub(h)) as f64 / vel) as u64 } else { 0 };
                t.detalle.set_text(&format!(
                    "{} de {} · {}/s · {}",
                    tam_humano(h),
                    tam_humano(tot),
                    tam_humano(vel as u64),
                    if resta > 0 { format!("quedan {}", duracion(resta)) } else { "calculando…".into() }
                ));
            } else {
                t.barra.pulse();
            }
            glib::ControlFlow::Continue
        });
    }
    glib::spawn_future_local(async move {
        while let Ok(m) = rx.recv().await {
            match m {
                Msg::Total(t) => total.set(t),
                Msg::Archivo(n) => tarjeta.sub.set_text(&n),
                Msg::Fin(r) => {
                    tarjeta.terminar(&r.as_ref().map(|_| ()).map_err(|e| e.clone()), inicio.elapsed());
                    if let Ok(movidos) = r {
                        for (de, a) in movidos {
                            crate::etiquetas::mover_ruta(&de, &a);
                        }
                    }
                    al_terminar();
                    break;
                }
            }
        }
        EN_USO.with_borrow_mut(|v| v.retain(|(i, _)| *i != id));
    });
    true
}

fn duracion(s: u64) -> String {
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

#[allow(clippy::too_many_arguments)]
async fn ejecutar(
    tipo: Tipo,
    de: Sitio,
    rutas: Vec<String>,
    a: Sitio,
    destino: String,
    cancelar: Arc<AtomicBool>,
    hecho: Arc<AtomicU64>,
    tx: async_channel::Sender<Msg>,
) -> Result<Vec<(String, String)>, String> {
    // 1. Medir.
    let total = match &de {
        Sitio::Local => {
            let p: Vec<PathBuf> = rutas.iter().map(PathBuf::from).collect();
            tokio::task::spawn_blocking(move || archivos::medir(&p).0).await.unwrap_or(0)
        }
        Sitio::Remoto(c) => {
            let mut t = 0;
            for r in &rutas {
                t += c.medir(r).await;
            }
            t
        }
    };
    let _ = tx.send(Msg::Total(total.max(1))).await;
    let mut movidos = Vec::new();

    for r in rutas {
        if cancelar.load(Ordering::Relaxed) {
            return Err("Cancelado".into());
        }
        let nombre = r.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
        let _ = tx.send(Msg::Archivo(nombre.clone())).await;
        let can = cancelar.clone();
        let can2 = cancelar.clone();
        let h = hecho.clone();
        let h2 = hecho.clone();
        match (&de, &a) {
            (Sitio::Local, Sitio::Local) => {
                let dst = archivos::nombre_libre(Path::new(&destino), &nombre);
                let (src, d2) = (PathBuf::from(&r), dst.clone());
                let res = tokio::task::spawn_blocking(move || {
                    let mut prog = |n: u64, _: &str| {
                        h.fetch_add(n, Ordering::Relaxed);
                    };
                    let c = || can.load(Ordering::Relaxed);
                    match tipo {
                        Tipo::Copiar => archivos::copiar_local(&src, &d2, &mut prog, &c),
                        Tipo::Mover => archivos::mover_local(&src, &d2, &mut prog, &c),
                    }
                })
                .await
                .map_err(|e| e.to_string())?;
                res?;
                if tipo == Tipo::Mover {
                    movidos.push((r.clone(), dst.to_string_lossy().into_owned()));
                }
            }
            (Sitio::Local, Sitio::Remoto(c)) => {
                let dst = libre_remoto(c, &destino, &nombre).await;
                let prog = move |n: u64, _: &str| {
                    h2.fetch_add(n, Ordering::Relaxed);
                };
                let cf = move || can2.load(Ordering::Relaxed);
                c.subir(Path::new(&r), &dst, &prog, &cf).await?;
                if tipo == Tipo::Mover {
                    let p = PathBuf::from(&r);
                    tokio::task::spawn_blocking(move || archivos::borrar_local(&p)).await.map_err(|e| e.to_string())??;
                }
            }
            (Sitio::Remoto(c), Sitio::Local) => {
                let dst = archivos::nombre_libre(Path::new(&destino), &nombre);
                let prog = move |n: u64, _: &str| {
                    h2.fetch_add(n, Ordering::Relaxed);
                };
                let cf = move || can2.load(Ordering::Relaxed);
                c.bajar(&r, &dst, &prog, &cf).await?;
                if tipo == Tipo::Mover {
                    c.borrar(&r).await?;
                }
            }
            (Sitio::Remoto(c), Sitio::Remoto(_)) => {
                let dst = libre_remoto(c, &destino, &nombre).await;
                match tipo {
                    Tipo::Mover => c.renombrar(&r, &dst).await?,
                    Tipo::Copiar => {
                        // Copia dentro del mismo servidor: bajar a un temporal y volver a subir.
                        let tmp = std::env::temp_dir().join(format!("teseo-{}", std::process::id())).join(&nombre);
                        let _ = tokio::fs::create_dir_all(tmp.parent().unwrap()).await;
                        let p1 = {
                            let h = h2.clone();
                            move |n: u64, _: &str| {
                                h.fetch_add(n / 2, Ordering::Relaxed);
                            }
                        };
                        let cf = {
                            let c = can2.clone();
                            move || c.load(Ordering::Relaxed)
                        };
                        c.bajar(&r, &tmp, &p1, &cf).await?;
                        c.subir(&tmp, &dst, &p1, &cf).await?;
                        let _ = tokio::fs::remove_dir_all(&tmp).await;
                        let _ = tokio::fs::remove_file(&tmp).await;
                    }
                }
            }
        }
    }
    hecho.store(total.max(1), Ordering::Relaxed);
    Ok(movidos)
}

async fn libre_remoto(c: &Conexion, dir: &str, nombre: &str) -> String {
    let p = remoto::unir(dir, nombre);
    if !c.sftp.try_exists(p.as_str()).await.unwrap_or(false) {
        return p;
    }
    let (base, ext) = archivos::partir_extension(nombre);
    for i in 2..1000 {
        let n = if ext.is_empty() { format!("{base} ({i})") } else { format!("{base} ({i}).{ext}") };
        let p = remoto::unir(dir, &n);
        if !c.sftp.try_exists(p.as_str()).await.unwrap_or(false) {
            return p;
        }
    }
    p
}

// ── Tarjeta de progreso ─────────────────────────────────────────────

#[derive(Clone)]
struct Tarjeta {
    rev: gtk::Revealer,
    caja: gtk::Box,
    titulo: gtk::Label,
    sub: gtk::Label,
    detalle: gtk::Label,
    barra: gtk::ProgressBar,
    boton: gtk::Button,
    terminada: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Tarjeta {
    fn nueva(titulo: &str, hacia: &str, cancelar: Arc<AtomicBool>) -> Self {
        let rev = gtk::Revealer::new();
        rev.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        rev.set_transition_duration(280);
        let caja = gtk::Box::new(gtk::Orientation::Vertical, 5);
        caja.add_css_class("vidrio");
        caja.add_css_class("trabajo");
        let fila = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let t = ui::etiqueta(titulo, "titulo");
        t.set_xalign(0.0);
        t.set_hexpand(true);
        t.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        t.set_max_width_chars(36);
        fila.append(&t);
        let b = ui::boton("\u{f00d}", "Cancelar");
        b.add_css_class("mini");
        fila.append(&b);
        caja.append(&fila);
        let sub = ui::etiqueta(hacia, "sub");
        sub.set_xalign(0.0);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        sub.set_max_width_chars(44);
        caja.append(&sub);
        let barra = gtk::ProgressBar::new();
        barra.set_pulse_step(0.08);
        caja.append(&barra);
        let detalle = ui::etiqueta("Preparando…", "sub");
        detalle.set_xalign(0.0);
        caja.append(&detalle);
        rev.set_child(Some(&caja));
        let terminada = std::rc::Rc::new(std::cell::Cell::new(false));
        {
            let (r, term) = (rev.clone(), terminada.clone());
            b.connect_clicked(move |_| {
                if term.get() {
                    Self::quitar(&r);
                } else {
                    cancelar.store(true, Ordering::Relaxed);
                }
            });
        }
        if let Some(c) = CAJA.with_borrow(|c| c.clone()) {
            c.append(&rev);
            let r = rev.clone();
            glib::idle_add_local_once(move || r.set_reveal_child(true));
        }
        Tarjeta { rev, caja, titulo: t, sub, detalle, barra, boton: b, terminada }
    }

    fn terminar(&self, r: &Result<(), String>, t: Duration) {
        self.terminada.set(true);
        self.boton.set_tooltip_text(Some("Cerrar"));
        match r {
            Ok(()) => {
                self.caja.add_css_class("hecho");
                self.barra.set_fraction(1.0);
                self.titulo.set_text(&self.titulo.text().replace("Copiando", "Copiado").replace("Moviendo", "Movido"));
                self.detalle.set_text(&format!("Hecho en {}", duracion(t.as_secs().max(1))));
                let r = self.rev.clone();
                glib::timeout_add_local_once(Duration::from_millis(2200), move || Self::quitar(&r));
            }
            Err(e) => {
                self.caja.add_css_class("error");
                self.detalle.set_text(e);
                self.detalle.set_wrap(true);
                if e == "Cancelado" {
                    let r = self.rev.clone();
                    glib::timeout_add_local_once(Duration::from_millis(1500), move || Self::quitar(&r));
                }
            }
        }
    }

    fn quitar(r: &gtk::Revealer) {
        r.set_reveal_child(false);
        let r = r.clone();
        glib::timeout_add_local_once(Duration::from_millis(320), move || {
            if let Some(p) = r.parent().and_downcast::<gtk::Box>() {
                p.remove(&r);
            }
        });
    }
}
