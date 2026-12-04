//! Teseo · uso del disco.
//!
//! Explorador visual de lo que ocupa cada carpeta. Se elige la carpeta personal, un
//! volumen montado o cualquier carpeta; mientras se analiza se ve el avance con un
//! pulso animado y, al terminar, un mapa de cuadros navegable (cada carpeta ocupa un
//! área proporcional a su tamaño, con zoom animado al entrar y salir), la lista de
//! carpetas, los archivos más grandes y el reparto por tipos con un gráfico de anillo.
//!
//! El recorrido lo hace [`crate::uso`]; aquí solo está la interfaz.
//!
//! API pública: [`vista`] devuelve la vista completa y [`CSS`] su hoja de estilo
//! (clases con prefijo `esp-`); [`conectar`] le da las funciones de la ventana,
//! [`analizar`] lanza un análisis y [`prueba`] ejecuta pasos del guion de prueba.

use crate::archivos;
use crate::uso::{self, RectF, ScanResult};
use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::f64::consts::{PI, TAU};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

// ══ Colores y utilidades ═════════════════════════════════════════════════════

type C = (f64, f64, f64);
const MALVA: C = (0.796, 0.651, 0.969);
const AZUL: C = (0.537, 0.706, 0.980);
const CIELO: C = (0.537, 0.863, 0.922);
const TURQUESA: C = (0.580, 0.886, 0.835);
const VERDE: C = (0.651, 0.890, 0.631);
const AMARILLO: C = (0.976, 0.886, 0.686);
const MELOCOTON: C = (0.980, 0.702, 0.529);
const ROJO: C = (0.953, 0.545, 0.659);
const LAVANDA: C = (0.706, 0.745, 0.996);
const ROSA: C = (0.961, 0.761, 0.906);
const TEXTO: C = (0.902, 0.890, 0.961);
const GRIS: C = (0.66, 0.64, 0.76);

/// Tonos de los cuadros, en el orden en que se reparten (la clase CSS `esp-tN` es el
/// mismo color para las barras de las listas; `esp-t10` es el gris).
const PALETA: [C; 10] = [MALVA, AZUL, TURQUESA, MELOCOTON, VERDE, AMARILLO, CIELO, ROJO, LAVANDA, ROSA];
const T_GRIS: usize = 10;

fn tono(i: usize) -> C {
    if i >= PALETA.len() { GRIS } else { PALETA[i] }
}

const FUENTE: &str = "JetBrains Mono";
const FUENTE_ICONOS: &str = "MesloLGS NF";

// Glifos (Font Awesome dentro de MesloLGS NF)
const G_TARTA: &str = "\u{f200}";
const G_CASA: &str = "\u{f015}";
const G_DISCO: &str = "\u{f0a0}";
const G_USB: &str = "\u{f287}";
const G_NUBE: &str = "\u{f0c2}";
const G_CARPETA: &str = "\u{f07b}";
const G_CARPETA_ABIERTA: &str = "\u{f07c}";
const G_ARCHIVO: &str = "\u{f15b}";
const G_MAS: &str = "\u{f067}";
const G_PLAY: &str = "\u{f04b}";
const G_STOP: &str = "\u{f04d}";
const G_SUBIR: &str = "\u{f062}";
const G_REPETIR: &str = "\u{f021}";
const G_CERRAR: &str = "\u{f00d}";
const G_FLECHA: &str = "\u{f105}";
const G_AVISO: &str = "\u{f071}";
const G_RELOJ: &str = "\u{f017}";
const G_CAPAS: &str = "\u{f5fd}";
const G_ETIQUETA: &str = "\u{f02b}";

/// Cuadros como mucho en el mapa (el resto se junta en uno) y en el segundo nivel.
const MAX_CUADROS: usize = 60;
const MAX_SUB: usize = 30;
/// Filas como mucho en las listas.
const MAX_FILAS: usize = 400;
const MAX_GRANDES: usize = 300;
const MAX_TIPOS: usize = 200;
/// Segmentos con color propio en el anillo de tipos (el resto va junto, en gris).
const SEGMENTOS: usize = 9;

const DUR_ZOOM: f64 = 0.48;
const DUR_APARECE: f64 = 0.60;
const DUR_ANILLO: f64 = 0.95;

fn ahora() -> f64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f64()
}
fn ease_out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}
fn ease_in_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}
fn ease_out_back(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let (c1, c3) = (1.40158, 2.40158);
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}
fn dec(v: f64, n: usize) -> String {
    format!("{v:.n$}").replace('.', ",")
}
/// Número con separador de miles: 12.345.
fn miles(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}
fn plural(n: u64, uno: &str, varios: &str) -> String {
    if n == 1 { format!("1 {uno}") } else { format!("{} {varios}", miles(n)) }
}
fn fmt_dur(s: f64) -> String {
    if s < 1.0 {
        format!("{} ms", (s * 1000.0).round() as u64)
    } else if s < 60.0 {
        format!("{} s", dec(s, 1))
    } else {
        let t = s as u64;
        format!("{} min {:02} s", t / 60, t % 60)
    }
}
fn tam(b: u64) -> String {
    archivos::tam_humano(b)
}
fn pct(parte: u64, total: u64) -> f64 {
    if total == 0 { 0.0 } else { parte as f64 * 100.0 / total as f64 }
}
fn fmt_pct(p: f64) -> String {
    if p >= 10.0 {
        format!("{} %", dec(p, 0))
    } else if p >= 0.1 {
        format!("{} %", dec(p, 1))
    } else if p > 0.0 {
        "<0,1 %".into()
    } else {
        "0 %".into()
    }
}
fn bonita(p: &Path) -> String {
    archivos::bonita(&p.to_string_lossy())
}
fn esc(s: &str) -> String {
    glib::markup_escape_text(s).to_string()
}

// ── Rectángulos ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct R {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl R {
    fn new(x: f64, y: f64, w: f64, h: f64) -> R {
        R { x, y, w, h }
    }
    fn de(r: RectF) -> R {
        R::new(r.x as f64, r.y as f64, r.w as f64, r.h as f64)
    }
    fn f(&self) -> RectF {
        RectF::new(self.x as f32, self.y as f32, self.w as f32, self.h as f32)
    }
    fn contiene(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    fn encoger(&self, d: f64) -> R {
        R::new(self.x + d, self.y + d, (self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0))
    }
    fn escalar(&self, k: f64) -> R {
        let (cx, cy) = (self.x + self.w / 2.0, self.y + self.h / 2.0);
        R::new(cx - self.w * k / 2.0, cy - self.h * k / 2.0, self.w * k, self.h * k)
    }
    fn mezcla(a: R, b: R, t: f64) -> R {
        R::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t, a.w + (b.w - a.w) * t, a.h + (b.h - a.h) * t)
    }
    /// Lleva `self` del sistema en el que `de` ocupa su sitio a otro en el que ocupa `a`.
    fn mapear(&self, de: R, a: R) -> R {
        let (kx, ky) = (a.w / de.w.max(1e-6), a.h / de.h.max(1e-6));
        R::new(a.x + (self.x - de.x) * kx, a.y + (self.y - de.y) * ky, self.w * kx, self.h * ky)
    }
}

// ── Cairo ────────────────────────────────────────────────────────────────────

fn rgba(cr: &cairo::Context, c: C, a: f64) {
    cr.set_source_rgba(c.0, c.1, c.2, a.clamp(0.0, 1.0));
}

fn ruta_redondeada(cr: &cairo::Context, r: R, rad: f64) {
    let rad = rad.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    cr.new_sub_path();
    cr.arc(r.x + r.w - rad, r.y + rad, rad, -PI / 2.0, 0.0);
    cr.arc(r.x + r.w - rad, r.y + r.h - rad, rad, 0.0, PI / 2.0);
    cr.arc(r.x + rad, r.y + r.h - rad, rad, PI / 2.0, PI);
    cr.arc(r.x + rad, r.y + rad, rad, PI, 1.5 * PI);
    cr.close_path();
}

fn capa(cr: &cairo::Context, txt: &str, px: f64, negrita: bool, iconos: bool) -> pango::Layout {
    let l = pangocairo::functions::create_layout(cr);
    let mut f = pango::FontDescription::new();
    f.set_family(if iconos { FUENTE_ICONOS } else { FUENTE });
    f.set_weight(if negrita { pango::Weight::Bold } else { pango::Weight::Normal });
    f.set_absolute_size(px * pango::SCALE as f64);
    l.set_font_description(Some(&f));
    l.set_text(txt);
    l
}

/// Texto con su esquina superior izquierda en (x, y), recortado a `ancho` con «…».
/// Devuelve (ancho, alto).
#[allow(clippy::too_many_arguments)]
fn texto(cr: &cairo::Context, x: f64, y: f64, txt: &str, px: f64, negrita: bool, c: C, a: f64, ancho: Option<f64>) -> (f64, f64) {
    let l = capa(cr, txt, px, negrita, false);
    if let Some(w) = ancho {
        l.set_width((w.max(1.0) * pango::SCALE as f64) as i32);
        l.set_ellipsize(pango::EllipsizeMode::End);
    }
    let (w, h) = l.pixel_size();
    // Sombra suave para que se lea sobre cualquier color.
    cr.move_to(x.round(), y.round() + 1.0);
    cr.set_source_rgba(0.04, 0.03, 0.08, 0.45 * a);
    pangocairo::functions::show_layout(cr, &l);
    cr.move_to(x.round(), y.round());
    rgba(cr, c, a);
    pangocairo::functions::show_layout(cr, &l);
    (w as f64, h as f64)
}

/// Texto centrado en (cx, cy).
#[allow(clippy::too_many_arguments)]
fn texto_centrado(cr: &cairo::Context, cx: f64, cy: f64, txt: &str, px: f64, negrita: bool, iconos: bool, c: C, a: f64) {
    let l = capa(cr, txt, px, negrita, iconos);
    let (w, h) = l.pixel_size();
    cr.move_to((cx - w as f64 / 2.0).round(), (cy - h as f64 / 2.0).round());
    rgba(cr, c, a);
    pangocairo::functions::show_layout(cr, &l);
}

/// Panel de cristal pintado a mano (sombra difusa, reflejo superior y borde).
fn cristal(cr: &cairo::Context, r: R, rad: f64, acento: C, a: f64) {
    for i in 0..6 {
        let e = i as f64 * 2.0;
        ruta_redondeada(cr, R::new(r.x - e, r.y - e + 6.0, r.w + 2.0 * e, r.h + 2.0 * e), rad + e);
        cr.set_source_rgba(0.0, 0.0, 0.02, 0.05 * a);
        let _ = cr.fill();
    }
    ruta_redondeada(cr, r, rad);
    cr.set_source_rgba(0.105, 0.09, 0.16, 0.93 * a);
    let _ = cr.fill_preserve();
    let g = cairo::LinearGradient::new(0.0, r.y, 0.0, r.y + r.h);
    g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.12 * a);
    g.add_color_stop_rgba(0.45, 1.0, 1.0, 1.0, 0.02 * a);
    g.add_color_stop_rgba(1.0, acento.0, acento.1, acento.2, 0.06 * a);
    let _ = cr.set_source(&g);
    let _ = cr.fill_preserve();
    rgba(cr, acento, 0.45 * a);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

/// Un cuadro de cristal del mapa. `foco` (0–1) es el resalte al pasar el ratón.
fn baldosa(cr: &cairo::Context, r: R, c: C, foco: f64, a: f64, rayas: bool) {
    let rad = (r.w.min(r.h) * 0.2).clamp(2.0, 11.0);
    if foco > 0.0 {
        for k in 1..=5 {
            let e = k as f64 * 1.6;
            ruta_redondeada(cr, R::new(r.x - e, r.y - e, r.w + 2.0 * e, r.h + 2.0 * e), rad + e);
            rgba(cr, c, 0.075 * foco * a * (1.0 - k as f64 / 6.0));
            cr.set_line_width(1.6);
            let _ = cr.stroke();
        }
    }
    ruta_redondeada(cr, r, rad);
    let g = cairo::LinearGradient::new(r.x, r.y, r.x + r.w * 0.35, r.y + r.h);
    g.add_color_stop_rgba(0.0, c.0, c.1, c.2, (0.50 + 0.22 * foco) * a);
    g.add_color_stop_rgba(1.0, c.0 * 0.8, c.1 * 0.8, c.2 * 0.9, (0.22 + 0.20 * foco) * a);
    let _ = cr.set_source(&g);
    let _ = cr.fill();
    // Reflejo de la parte de arriba.
    cr.save().ok();
    ruta_redondeada(cr, r, rad);
    cr.clip();
    let alto = r.h.min(42.0);
    let s = cairo::LinearGradient::new(0.0, r.y, 0.0, r.y + alto);
    s.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.24 * a);
    s.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    let _ = cr.set_source(&s);
    cr.rectangle(r.x, r.y, r.w, alto);
    let _ = cr.fill();
    if rayas {
        cr.set_line_width(1.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.07 * a);
        let mut d = -r.h;
        while d < r.w {
            cr.move_to(r.x + d, r.y + r.h);
            cr.line_to(r.x + d + r.h, r.y);
            d += 7.0;
        }
        let _ = cr.stroke();
    }
    cr.restore().ok();
    // Borde: brillante arriba, más tenue abajo.
    ruta_redondeada(cr, r.encoger(0.5), rad);
    let b = cairo::LinearGradient::new(0.0, r.y, 0.0, r.y + r.h);
    b.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, (0.38 + 0.4 * foco) * a);
    b.add_color_stop_rgba(0.35, c.0, c.1, c.2, (0.55 + 0.4 * foco) * a);
    b.add_color_stop_rgba(1.0, c.0, c.1, c.2, (0.30 + 0.4 * foco) * a);
    let _ = cr.set_source(&b);
    cr.set_line_width(1.0 + foco * 0.6);
    let _ = cr.stroke();
}

/// Cuadro del segundo nivel, dentro de otro.
fn sub_baldosa(cr: &cairo::Context, r: R, c: C, foco: f64, a: f64) {
    let rad = (r.w.min(r.h) * 0.2).clamp(1.5, 6.0);
    ruta_redondeada(cr, r, rad);
    cr.set_source_rgba(0.08, 0.06, 0.14, (0.20 - 0.10 * foco) * a);
    let _ = cr.fill_preserve();
    rgba(cr, c, (0.14 + 0.30 * foco) * a);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, (0.10 + 0.45 * foco) * a);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

// ══ Volúmenes ════════════════════════════════════════════════════════════════

#[derive(Clone, Debug, PartialEq)]
struct Volumen {
    nombre: String,
    ruta: PathBuf,
    glifo: &'static str,
    color: &'static str,
    /// Unidad de red: puede bloquearse si el servidor no responde, así que no se consulta.
    red: bool,
}

/// El núcleo escribe espacios y otros caracteres de las rutas en octal («\040»).
fn desescapar(campo: &str) -> String {
    let b = campo.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            let v = b[i + 1..i + 4].iter().fold(0u32, |acc, c| acc * 8 + u32::from(c - b'0'));
            if let Ok(byte) = u8::try_from(v) {
                out.push(byte);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const RED: [&str; 9] = ["nfs", "nfs4", "cifs", "smb3", "smbfs", "fuse.sshfs", "sshfs", "9p", "virtiofs"];

/// Volúmenes montados que tiene sentido analizar, leídos de `/proc/self/mountinfo`:
/// discos de verdad y unidades de red, sin sistemas virtuales, imágenes de snap ni
/// montajes internos del sistema.
fn volumenes_de(datos: &str) -> Vec<Volumen> {
    let mut out: Vec<Volumen> = Vec::new();
    for linea in datos.lines() {
        let campos: Vec<&str> = linea.split(' ').collect();
        let Some(guion) = campos.iter().position(|c| *c == "-") else { continue };
        if campos.len() < 5 || campos.len() < guion + 3 {
            continue;
        }
        let punto = desescapar(campos[4]);
        let (tipo, origen) = (campos[guion + 1], campos[guion + 2]);
        let red = RED.contains(&tipo) || tipo.starts_with("fuse.rclone");
        let disco = origen.starts_with("/dev/") && !origen.starts_with("/dev/loop") && !origen.starts_with("/dev/zram");
        if !(red || disco) || tipo == "squashfs" || tipo == "swap" {
            continue;
        }
        let ocultos = ["/proc", "/sys", "/dev", "/run/user", "/snap", "/var/snap", "/var/lib/docker", "/var/lib/containers", "/var/lib/snapd", "/tmp"];
        if ocultos.iter().any(|o| punto == *o || punto.starts_with(&format!("{o}/"))) {
            continue;
        }
        let ruta = PathBuf::from(&punto);
        let extraible = punto.starts_with("/media/") || punto.starts_with("/run/media/");
        let nombre = if punto == "/" { "Sistema".to_string() } else { ruta.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(punto.clone()) };
        let (glifo, color) = if red {
            (G_NUBE, "#89dceb")
        } else if extraible {
            (G_USB, "#a6e3a1")
        } else if punto == "/" {
            (G_DISCO, "#fab387")
        } else {
            (G_DISCO, "#f9e2af")
        };
        // Un mismo punto puede aparecer varias veces: vale el último (el visible).
        out.retain(|v| v.ruta != ruta);
        out.push(Volumen { nombre, ruta, glifo, color, red });
    }
    out.sort_by(|a, b| (a.ruta != Path::new("/")).cmp(&(b.ruta != Path::new("/"))).then_with(|| a.ruta.cmp(&b.ruta)));
    out
}

/// Volúmenes con su espacio (libre, total). Hace llamadas al sistema de archivos que
/// pueden tardar, así que se ejecuta fuera del hilo de la interfaz; las unidades de red
/// no se tocan (un servidor caído dejaría la llamada colgada para siempre).
fn volumenes_con_uso(casa: &Path) -> (Vec<(Volumen, Option<(u64, u64)>)>, Option<(u64, u64)>) {
    let vols = std::fs::read_to_string("/proc/self/mountinfo").map(|d| volumenes_de(&d)).unwrap_or_default();
    // La carpeta personal está en el volumen cuyo punto de montaje es el prefijo más largo.
    let casa_en_red = vols.iter().filter(|v| casa.starts_with(&v.ruta)).max_by_key(|v| v.ruta.as_os_str().len()).is_some_and(|v| v.red);
    let uso_casa = if casa_en_red { None } else { archivos::espacio(casa) };
    let lista = vols
        .into_iter()
        .filter_map(|v| {
            if v.red {
                return Some((v, None));
            }
            if !v.ruta.is_dir() {
                return None;
            }
            let uso = archivos::espacio(&v.ruta);
            Some((v, uso))
        })
        .collect();
    (lista, uso_casa)
}

// ══ Modelo del mapa ══════════════════════════════════════════════════════════

/// Qué representa un cuadro.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cosa {
    /// Una carpeta (índice en el árbol).
    Carpeta(u32),
    /// Los archivos sueltos de una carpeta.
    Propios(u32),
    /// Las carpetas pequeñas que no caben, juntas.
    Resto(u32),
}

#[derive(Clone, Debug)]
struct Pieza {
    cosa: Cosa,
    r: R,
    nombre: String,
    tam: u64,
    archivos: u64,
    carpetas: u64,
    /// Porcentaje sobre la carpeta que la contiene.
    pct: f64,
    color: C,
}

#[derive(Clone, Debug)]
struct Celda {
    p: Pieza,
    subs: Vec<Pieza>,
}

#[derive(Clone, Debug)]
struct Disposicion {
    cur: u32,
    area: R,
    celdas: Vec<Celda>,
}

const PROPIOS: usize = usize::MAX;
const RESTO: usize = usize::MAX - 1;

/// Reparte las subcarpetas (y los archivos sueltos) de `idx` dentro de `area`.
fn piezas(res: &ScanResult, idx: u32, area: R, max: usize, base: usize) -> Vec<Pieza> {
    let nodo = &res.nodes[idx as usize];
    let hijos: Vec<u32> = nodo.children.iter().copied().take(max).collect();
    let mut items: Vec<(usize, f64)> = hijos.iter().enumerate().map(|(i, c)| (i, res.nodes[*c as usize].size as f64)).filter(|x| x.1 > 0.0).collect();
    let resto: Vec<u32> = nodo.children.iter().copied().skip(max).collect();
    let tam_resto: u64 = resto.iter().map(|c| res.nodes[*c as usize].size).sum();
    if nodo.own_size > 0 {
        items.push((PROPIOS, nodo.own_size as f64));
    }
    if tam_resto > 0 {
        items.push((RESTO, tam_resto as f64));
    }
    uso::squarify(&items, area.f())
        .into_iter()
        .map(|(id, rf)| {
            let r = R::de(rf);
            match id {
                PROPIOS => Pieza {
                    cosa: Cosa::Propios(idx),
                    r,
                    nombre: "Archivos sueltos".into(),
                    tam: nodo.own_size,
                    archivos: nodo.own_files,
                    carpetas: 0,
                    pct: pct(nodo.own_size, nodo.size),
                    color: GRIS,
                },
                RESTO => Pieza {
                    cosa: Cosa::Resto(idx),
                    r,
                    nombre: format!("{} carpetas más", miles(resto.len() as u64)),
                    tam: tam_resto,
                    archivos: resto.iter().map(|c| res.nodes[*c as usize].files).sum(),
                    carpetas: resto.len() as u64,
                    pct: pct(tam_resto, nodo.size),
                    color: GRIS,
                },
                i => {
                    let c = hijos[i];
                    let n = &res.nodes[c as usize];
                    Pieza {
                        cosa: Cosa::Carpeta(c),
                        r,
                        nombre: n.display_name(),
                        tam: n.size,
                        archivos: n.files,
                        carpetas: n.dirs,
                        pct: pct(n.size, nodo.size),
                        color: tono((base + i) % PALETA.len()),
                    }
                }
            }
        })
        .collect()
}

fn disponer(res: &ScanResult, cur: u32, area: R) -> Disposicion {
    let celdas = piezas(res, cur, area, MAX_CUADROS, 0)
        .into_iter()
        .map(|p| {
            let mut subs = Vec::new();
            if let Cosa::Carpeta(c) = p.cosa
                && p.r.w > 84.0
                && p.r.h > 76.0
            {
                let dentro = R::new(p.r.x + 6.0, p.r.y + 46.0, p.r.w - 12.0, p.r.h - 52.0);
                let n = &res.nodes[c as usize];
                if dentro.w > 24.0 && dentro.h > 18.0 && !n.children.is_empty() {
                    subs = piezas(res, c, dentro, MAX_SUB, 0);
                    for s in subs.iter_mut() {
                        s.color = p.color;
                    }
                }
            }
            Celda { p, subs }
        })
        .collect();
    Disposicion { cur, area, celdas }
}

impl Disposicion {
    /// Cuadro (y subcuadro) bajo el punto.
    fn en(&self, x: f64, y: f64) -> Option<(usize, Option<usize>)> {
        let i = self.celdas.iter().position(|c| c.p.r.contiene(x, y))?;
        let s = self.celdas[i].subs.iter().position(|s| s.r.contiene(x, y));
        Some((i, s))
    }
    fn pieza(&self, h: (usize, Option<usize>)) -> Option<&Pieza> {
        let c = self.celdas.get(h.0)?;
        match h.1 {
            Some(s) => c.subs.get(s),
            None => Some(&c.p),
        }
    }
    /// Rectángulo de la carpeta `idx`, si tiene cuadro propio (primer o segundo nivel).
    fn rect_de(&self, idx: u32) -> Option<R> {
        for c in &self.celdas {
            if c.p.cosa == Cosa::Carpeta(idx) {
                return Some(c.p.r);
            }
            if let Some(s) = c.subs.iter().find(|s| s.cosa == Cosa::Carpeta(idx)) {
                return Some(s.r);
            }
        }
        None
    }
}

struct Zoom {
    t0: f64,
    /// Entrando (la carpeta hija crece desde su cuadro) o saliendo.
    entrar: bool,
    /// Cuadro de la hija dentro de la disposición de la madre.
    foco: R,
    madre: Disposicion,
    hija: Disposicion,
}

#[derive(Default)]
struct EstadoMapa {
    disp: Option<Disposicion>,
    zoom: Option<Zoom>,
    raton: Option<(f64, f64)>,
    hover: Option<(usize, Option<usize>)>,
    /// Momento en que los cuadros empezaron a aparecer.
    t_aparece: f64,
    animando: bool,
}

// ══ Vista ════════════════════════════════════════════════════════════════════

#[derive(Default)]
struct Estado {
    objetivo: Option<PathBuf>,
    progreso: Option<Arc<uso::Progress>>,
    parar: Arc<AtomicBool>,
    t_inicio: f64,
    res: Option<Arc<ScanResult>>,
    cur: u32,
    /// Contador para descartar listas de archivos que llegan tarde.
    gen_archivos: u64,
    /// Ruta sobre la que se abrió el menú contextual (y si es una carpeta).
    menu_ruta: Option<(PathBuf, bool)>,
    /// Últimas cifras del análisis (bytes, carpetas), para que el pulso no vuelva a
    /// cero mientras se desvanece.
    ultimo: (u64, u64),
    /// Contador para descartar listas de volúmenes que llegan tarde.
    gen_chips: u64,
    tipo_hover: Option<usize>,
    t_anillo: f64,
    personalizada: Option<PathBuf>,
}

struct Chip {
    boton: gtk::Button,
    ruta: PathBuf,
}

struct Vista {
    raiz: gtk::Box,
    chips: gtk::Box,
    sw_chips: gtk::ScrolledWindow,
    lista_chips: RefCell<Vec<Chip>>,
    /// Volúmenes y espacio de la carpeta personal, leídos en segundo plano.
    vols: RefCell<Vec<(Volumen, Option<(u64, u64)>)>>,
    uso_casa: Cell<Option<(u64, u64)>>,
    b_accion: gtk::Button,
    b_accion_ico: gtk::Label,
    b_accion_txt: gtk::Label,
    pila: gtk::Stack,
    inicio_error: gtk::Revealer,
    inicio_error_txt: gtk::Label,
    // Análisis en marcha
    pulso: gtk::DrawingArea,
    barra: gtk::DrawingArea,
    an_titulo: gtk::Label,
    an_tam: gtk::Label,
    an_archivos: gtk::Label,
    an_carpetas: gtk::Label,
    an_ruta: gtk::Label,
    // Resultado
    migas: gtk::Box,
    sw_migas: gtk::ScrolledWindow,
    nota: gtk::Label,
    b_subir: gtk::Button,
    mapa: gtk::DrawingArea,
    cif_total: gtk::Label,
    cif_archivos: gtk::Label,
    cif_carpetas: gtk::Label,
    cif_tiempo: gtk::Label,
    notas: gtk::Label,
    pestanas: gtk::Stack,
    segs: Vec<(String, gtk::ToggleButton)>,
    lista_carpetas: gtk::ListBox,
    lista_grandes: gtk::ListBox,
    lista_tipos: gtk::ListBox,
    anillo: gtk::DrawingArea,
    e: RefCell<Estado>,
    m: RefCell<EstadoMapa>,
    abrir: RefCell<Option<Rc<dyn Fn(PathBuf)>>>,
    actual: RefCell<Option<Rc<dyn Fn() -> Option<PathBuf>>>>,
    anillo_vivo: Cell<bool>,
    pulso_vivo: Cell<bool>,
}

thread_local! {
    /// Vistas abiertas (una por ventana), para encontrarlas desde su widget. Es la única
    /// referencia fuerte a cada vista: [`cerrar`] la suelta al cerrarse su ventana.
    static VISTAS: RefCell<Vec<Rc<Vista>>> = const { RefCell::new(Vec::new()) };
}

fn buscar(w: &gtk::Widget) -> Option<Rc<Vista>> {
    VISTAS.with_borrow(|vs| vs.iter().find(|v| v.raiz.upcast_ref::<gtk::Widget>() == w).cloned())
}

// ── Ayudantes de widgets ─────────────────────────────────────────────────────

fn etiqueta(t: &str, clases: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(t));
    for c in clases {
        l.add_css_class(c);
    }
    l
}
fn icono(g: &str, clases: &[&str]) -> gtk::Label {
    let l = etiqueta(g, clases);
    l.add_css_class("esp-icono");
    l
}
fn caja(o: gtk::Orientation, sp: i32, clases: &[&str]) -> gtk::Box {
    let b = gtk::Box::new(o, sp);
    for c in clases {
        b.add_css_class(c);
    }
    b
}
fn hcaja(sp: i32, clases: &[&str]) -> gtk::Box {
    caja(gtk::Orientation::Horizontal, sp, clases)
}
fn vcaja(sp: i32, clases: &[&str]) -> gtk::Box {
    caja(gtk::Orientation::Vertical, sp, clases)
}
fn hueco() -> gtk::Box {
    let b = hcaja(0, &[]);
    b.set_hexpand(true);
    b
}
fn boton_icono(g: &str, ayuda: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.set_child(Some(&icono(g, &[])));
    b.add_css_class("esp-boton");
    b.add_css_class("esp-boton-icono");
    b.set_tooltip_text(Some(ayuda));
    b.set_valign(gtk::Align::Center);
    b.set_focus_on_click(false);
    b
}
fn limpiar_lista(l: &gtk::ListBox) {
    while let Some(c) = l.first_child() {
        l.remove(&c);
    }
}
fn limpiar_caja(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

/// Tarjeta pequeña con una cifra.
fn cifra(g: &str, titulo: &str, clase: &str) -> (gtk::Box, gtk::Label) {
    let c = vcaja(2, &["esp-cifra", clase]);
    let t = hcaja(6, &[]);
    t.append(&icono(g, &["esp-cifra-icono"]));
    t.append(&etiqueta(titulo, &["esp-cifra-titulo"]));
    c.append(&t);
    let n = etiqueta("—", &["esp-cifra-num"]);
    n.set_xalign(0.0);
    n.set_ellipsize(pango::EllipsizeMode::End);
    c.append(&n);
    c.set_hexpand(true);
    (c, n)
}

/// Fila de las listas: icono, nombre, tamaño, detalle y barra proporcional.
fn fila(g: &str, t: usize, nombre: &str, detalle: &str, bytes: u64, frac: f64) -> gtk::ListBoxRow {
    let r = gtk::ListBoxRow::new();
    let h = hcaja(10, &["esp-fila"]);
    let ico = icono(g, &["esp-fila-ico", &format!("esp-c{t}")]);
    ico.set_valign(gtk::Align::Center);
    h.append(&ico);
    let v = vcaja(3, &[]);
    v.set_hexpand(true);
    let arriba = hcaja(8, &[]);
    let n = etiqueta(nombre, &["esp-fila-nombre"]);
    n.set_xalign(0.0);
    n.set_hexpand(true);
    n.set_ellipsize(pango::EllipsizeMode::End);
    arriba.append(&n);
    let s = etiqueta(&tam(bytes), &["esp-fila-tam"]);
    arriba.append(&s);
    v.append(&arriba);
    if !detalle.is_empty() {
        let d = etiqueta(detalle, &["esp-fila-dim"]);
        d.set_xalign(0.0);
        d.set_ellipsize(pango::EllipsizeMode::Middle);
        v.append(&d);
    }
    let b = gtk::ProgressBar::new();
    b.add_css_class("esp-barra");
    b.add_css_class(&format!("esp-t{t}"));
    b.set_fraction(frac.clamp(0.0, 1.0));
    v.append(&b);
    h.append(&v);
    r.set_child(Some(&h));
    r
}

fn fila_aviso(t: &str) -> gtk::ListBoxRow {
    let r = gtk::ListBoxRow::new();
    r.set_activatable(false);
    r.set_selectable(false);
    let l = etiqueta(t, &["esp-fila-dim", "esp-fila-nota"]);
    l.set_xalign(0.0);
    l.set_wrap(true);
    r.set_child(Some(&l));
    r
}

/// Tarjeta para elegir qué analizar.
fn chip(g: &str, color: &str, nombre: &str, ruta: Option<&Path>, uso: Option<(u64, u64)>) -> (gtk::Button, gtk::Label) {
    let b = gtk::Button::new();
    b.add_css_class("esp-chip");
    b.set_focus_on_click(false);
    let h = hcaja(10, &[]);
    let i = etiqueta("", &["esp-chip-icono", "esp-icono"]);
    i.set_markup(&format!("<span foreground='{color}'>{g}</span>"));
    i.set_valign(gtk::Align::Center);
    h.append(&i);
    let v = vcaja(1, &[]);
    v.set_valign(gtk::Align::Center);
    let n = etiqueta(nombre, &["esp-chip-nombre"]);
    n.set_xalign(0.0);
    n.set_ellipsize(pango::EllipsizeMode::End);
    n.set_width_chars(nombre.chars().count().min(16) as i32);
    n.set_max_width_chars(16);
    v.append(&n);
    let d = etiqueta("", &["esp-chip-dim"]);
    d.set_xalign(0.0);
    d.set_ellipsize(pango::EllipsizeMode::Middle);
    d.set_width_chars(14);
    d.set_max_width_chars(22);
    v.append(&d);
    if let Some((libre, total)) = uso
        && total > 0
    {
        let usado = 1.0 - libre as f64 / total as f64;
        d.set_text(&format!("{} libres de {}", tam(libre), tam(total)));
        let barra = gtk::ProgressBar::new();
        barra.add_css_class("esp-chip-uso");
        if usado > 0.9 {
            barra.add_css_class("lleno");
        }
        barra.set_fraction(usado);
        v.append(&barra);
    }
    h.append(&v);
    b.set_child(Some(&h));
    b.set_tooltip_text(ruta.map(|p| p.to_string_lossy().into_owned()).as_deref());
    (b, d)
}

// ══ Construcción ═════════════════════════════════════════════════════════════

/// Construye la vista «Uso del disco».
pub fn vista() -> gtk::Widget {
    let v = construir();
    VISTAS.with_borrow_mut(|vs| vs.push(v.clone()));
    v.raiz.clone().upcast()
}

/// Detiene el análisis en marcha y suelta la vista (con su resultado). Se llama al
/// cerrar la ventana; los manejadores solo guardan referencias débiles, así que con
/// esto la vista se libera.
pub fn cerrar(vista: &gtk::Widget) {
    let quitada = VISTAS.with_borrow_mut(|vs| {
        let i = vs.iter().position(|v| v.raiz.upcast_ref::<gtk::Widget>() == vista)?;
        Some(vs.remove(i))
    });
    if let Some(v) = quitada {
        let mut e = v.e.borrow_mut();
        e.parar.store(true, Ordering::SeqCst);
        e.progreso = None;
        e.res = None;
    }
}
/// Da a la vista las funciones de su ventana: `abrir` muestra una ruta (carpeta o
/// archivo) en el panel de archivos activo y `carpeta_actual` dice cuál es su carpeta.
pub fn conectar(vista: &gtk::Widget, abrir: impl Fn(PathBuf) + 'static, carpeta_actual: impl Fn() -> Option<PathBuf> + 'static) {
    if let Some(v) = buscar(vista) {
        *v.abrir.borrow_mut() = Some(Rc::new(abrir));
        *v.actual.borrow_mut() = Some(Rc::new(carpeta_actual));
        rehacer_chips(&v);
    }
}

/// Analiza `ruta` en la vista indicada.
pub fn analizar(vista: &gtk::Widget, ruta: PathBuf) {
    if let Some(v) = buscar(vista) {
        elegir(&v, ruta.clone());
        empezar(&v, ruta);
    }
}

/// Pasos del guion de prueba: `entrar:<nombre>`, `ir:<ruta>`, `subir`, `raiz`, `pestana:<carpetas|grandes|tipos>`,
/// `raton:<fx>,<fy>` (ratón sobre el mapa, en fracciones de su tamaño), `tipo:<n>`,
/// `menu` (menú del cuadro bajo el ratón), `detener`, `chip:<n>` (pulsa la tarjeta n) y
/// `pulsar` (pulsa el botón Analizar/Detener).
pub fn prueba(vista: &gtk::Widget, orden: &str) {
    let Some(v) = buscar(vista) else { return };
    // Pulsaciones reales: pasan por los mismos manejadores que el ratón.
    if orden == "pulsar" {
        v.b_accion.emit_clicked();
        return;
    }
    if let Some(n) = orden.strip_prefix("chip:") {
        let b = n.parse::<usize>().ok().and_then(|i| v.lista_chips.borrow().get(i).map(|c| c.boton.clone()));
        if let Some(b) = b {
            b.emit_clicked();
        }
        return;
    }
    if let Some(n) = orden.strip_prefix("entrar:") {
        let destino = {
            let e = v.e.borrow();
            e.res.as_ref().and_then(|res| res.nodes[e.cur as usize].children.iter().copied().find(|c| res.nodes[*c as usize].display_name() == n))
        };
        if let Some(c) = destino {
            ir_a(&v, c, true);
        }
    } else if let Some(r) = orden.strip_prefix("ir:") {
        let idx = v.e.borrow().res.as_ref().and_then(|res| res.find(Path::new(r)));
        if let Some(i) = idx {
            ir_a(&v, i, true);
        }
    } else if orden == "subir" {
        subir(&v);
    } else if orden == "raiz" {
        ir_a(&v, 0, true);
    } else if let Some(p) = orden.strip_prefix("pestana:") {
        if let Some((_, b)) = v.segs.iter().find(|(n, _)| n == p) {
            b.set_active(true);
        }
    } else if let Some(xy) = orden.strip_prefix("raton:") {
        if let Some((x, y)) = xy.split_once(',')
            && let (Ok(fx), Ok(fy)) = (x.trim().parse::<f64>(), y.trim().parse::<f64>())
        {
            raton(&v, Some((fx * v.mapa.width() as f64, fy * v.mapa.height() as f64)));
        }
    } else if let Some(n) = orden.strip_prefix("tipo:") {
        v.e.borrow_mut().tipo_hover = n.parse().ok();
        v.anillo.queue_draw();
    } else if orden == "menu" {
        let p = v.m.borrow().raton;
        if let Some((x, y)) = p {
            menu_mapa(&v, x, y);
        }
    } else if orden == "detener" {
        detener(&v);
    }
}

fn construir() -> Rc<Vista> {
    let raiz = vcaja(12, &["esp-vista"]);
    raiz.set_hexpand(true);
    raiz.set_vexpand(true);

    // ── Cabecera ──
    let cab = hcaja(14, &["esp-cabecera"]);
    let logo = icono(G_TARTA, &["esp-logo"]);
    logo.set_valign(gtk::Align::Center);
    cab.append(&logo);
    let tit = vcaja(2, &[]);
    let t1 = etiqueta("Uso del disco", &["esp-titulo"]);
    t1.set_xalign(0.0);
    let t2 = etiqueta("Qué ocupa espacio, carpeta a carpeta", &["esp-sub"]);
    t2.set_xalign(0.0);
    tit.append(&t1);
    tit.append(&t2);
    tit.set_valign(gtk::Align::Center);
    cab.append(&tit);
    cab.append(&hueco());
    let b_accion = gtk::Button::new();
    b_accion.add_css_class("esp-primario");
    let ba = hcaja(9, &[]);
    let b_accion_ico = icono(G_PLAY, &[]);
    let b_accion_txt = etiqueta("Analizar", &[]);
    ba.append(&b_accion_ico);
    ba.append(&b_accion_txt);
    b_accion.set_child(Some(&ba));
    b_accion.set_valign(gtk::Align::Center);
    cab.append(&b_accion);
    raiz.append(&cab);

    // ── Objetivos ──
    let chips = hcaja(10, &["esp-chips"]);
    let sw_chips = gtk::ScrolledWindow::new();
    sw_chips.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
    sw_chips.set_propagate_natural_height(true);
    sw_chips.set_child(Some(&chips));
    sw_chips.add_css_class("esp-chips-marco");
    raiz.append(&sw_chips);

    let pila = gtk::Stack::new();
    pila.set_hhomogeneous(false);
    pila.set_vhomogeneous(false);
    pila.set_transition_type(gtk::StackTransitionType::Crossfade);
    pila.set_transition_duration(320);
    pila.set_vexpand(true);
    raiz.append(&pila);

    // ══ Inicio ══
    let inicio = vcaja(10, &["esp-inicio"]);
    inicio.set_valign(gtk::Align::Center);
    inicio.set_halign(gtk::Align::Center);
    let globo = icono(G_TARTA, &["esp-globo"]);
    globo.set_halign(gtk::Align::Center);
    inicio.append(&globo);
    let i1 = etiqueta("¿Qué ocupa el espacio?", &["esp-inicio-titulo"]);
    inicio.append(&i1);
    let i2 = etiqueta(
        "Elige tu carpeta personal, un disco o cualquier carpeta y pulsa Analizar. Verás un mapa en el que cada carpeta ocupa un área proporcional a su tamaño.",
        &["esp-inicio-sub"],
    );
    i2.set_wrap(true);
    i2.set_max_width_chars(64);
    i2.set_justify(gtk::Justification::Center);
    inicio.append(&i2);
    let inicio_error = gtk::Revealer::new();
    inicio_error.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    let ie = hcaja(10, &["esp-aviso"]);
    ie.append(&icono(G_AVISO, &["esp-aviso-icono"]));
    let inicio_error_txt = etiqueta("", &[]);
    inicio_error_txt.set_wrap(true);
    inicio_error_txt.set_max_width_chars(60);
    inicio_error_txt.set_xalign(0.0);
    ie.append(&inicio_error_txt);
    inicio_error.set_child(Some(&ie));
    inicio.append(&inicio_error);
    let consejos = hcaja(18, &["esp-consejos"]);
    consejos.set_halign(gtk::Align::Center);
    for (g, t) in [(G_CAPAS, "No cruza a otros discos"), (G_ARCHIVO, "Cuenta lo que ocupa de verdad"), ("\u{f0c1}", "Enlaces duros una sola vez")] {
        let c = hcaja(7, &[]);
        c.append(&icono(g, &["esp-consejo-ico"]));
        c.append(&etiqueta(t, &["esp-consejo"]));
        consejos.append(&c);
    }
    inicio.append(&consejos);
    pila.add_named(&inicio, Some("inicio"));

    // ══ Analizando ══
    let an = vcaja(12, &["esp-analizando"]);
    an.set_valign(gtk::Align::Center);
    an.set_halign(gtk::Align::Center);
    let pulso = gtk::DrawingArea::new();
    pulso.set_content_width(300);
    pulso.set_content_height(260);
    pulso.set_halign(gtk::Align::Center);
    an.append(&pulso);
    let an_titulo = etiqueta("Analizando…", &["esp-an-titulo"]);
    an_titulo.set_ellipsize(pango::EllipsizeMode::Middle);
    an_titulo.set_max_width_chars(60);
    an.append(&an_titulo);
    let barra = gtk::DrawingArea::new();
    barra.set_content_width(440);
    barra.set_content_height(8);
    barra.set_halign(gtk::Align::Center);
    an.append(&barra);
    let cifras_an = hcaja(12, &[]);
    cifras_an.set_halign(gtk::Align::Center);
    cifras_an.set_margin_top(6);
    let (c1, an_tam) = cifra(G_TARTA, "Tamaño", "esp-k-malva");
    let (c2, an_archivos) = cifra(G_ARCHIVO, "Archivos", "esp-k-azul");
    let (c3, an_carpetas) = cifra(G_CARPETA, "Carpetas", "esp-k-turquesa");
    for c in [&c1, &c2, &c3] {
        c.set_width_request(170);
        cifras_an.append(c);
    }
    an.append(&cifras_an);
    let an_ruta = etiqueta("", &["esp-an-ruta"]);
    an_ruta.set_ellipsize(pango::EllipsizeMode::Middle);
    an_ruta.set_max_width_chars(70);
    an_ruta.set_width_chars(70);
    an.append(&an_ruta);
    pila.add_named(&an, Some("analizando"));

    // ══ Resultado ══
    let resul = hcaja(14, &[]);
    // Columna del mapa
    let col_mapa = vcaja(10, &[]);
    col_mapa.set_hexpand(true);
    let barra_migas = hcaja(8, &["esp-barra-migas"]);
    let migas = hcaja(2, &["esp-migas"]);
    migas.set_hexpand(true);
    let sw_migas = gtk::ScrolledWindow::new();
    // Si las migas no caben se desplazan (y se muestra el final: la carpeta actual).
    sw_migas.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
    sw_migas.set_propagate_natural_width(true);
    sw_migas.set_child(Some(&migas));
    sw_migas.set_hexpand(true);
    barra_migas.append(&sw_migas);
    let nota = etiqueta("", &["esp-nota"]);
    nota.set_ellipsize(pango::EllipsizeMode::End);
    nota.set_width_chars(8);
    nota.set_max_width_chars(34);
    barra_migas.append(&nota);
    let b_subir = boton_icono(G_SUBIR, "Subir un nivel (Retroceso)");
    let b_abrir = boton_icono(G_CARPETA_ABIERTA, "Abrir esta carpeta en Teseo");
    let b_repetir = boton_icono(G_REPETIR, "Analizar de nuevo");
    let b_cerrar = boton_icono(G_CERRAR, "Cerrar el análisis");
    for b in [&b_subir, &b_abrir, &b_repetir, &b_cerrar] {
        barra_migas.append(b);
    }
    col_mapa.append(&barra_migas);
    let marco_mapa = gtk::Overlay::new();
    marco_mapa.add_css_class("esp-marco-mapa");
    marco_mapa.set_vexpand(true);
    let mapa = gtk::DrawingArea::new();
    mapa.set_hexpand(true);
    mapa.set_vexpand(true);
    mapa.set_focusable(true);
    mapa.add_css_class("esp-mapa");
    marco_mapa.set_child(Some(&mapa));
    col_mapa.append(&marco_mapa);
    let leyenda = etiqueta("Clic: entrar · Botón derecho: abrir, analizar o copiar la ruta · Retroceso: subir", &["esp-leyenda"]);
    leyenda.set_xalign(0.0);
    leyenda.set_ellipsize(pango::EllipsizeMode::End);
    col_mapa.append(&leyenda);
    resul.append(&col_mapa);

    // Columna lateral
    let col = vcaja(10, &["esp-columna"]);
    col.set_width_request(370);
    col.set_hexpand(false);
    let rejilla = gtk::Grid::new();
    rejilla.set_column_spacing(8);
    rejilla.set_row_spacing(8);
    rejilla.set_column_homogeneous(true);
    let (k1, cif_total) = cifra(G_TARTA, "Total", "esp-k-malva");
    let (k2, cif_archivos) = cifra(G_ARCHIVO, "Archivos", "esp-k-azul");
    let (k3, cif_carpetas) = cifra(G_CARPETA, "Carpetas", "esp-k-turquesa");
    let (k4, cif_tiempo) = cifra(G_RELOJ, "Tiempo", "esp-k-melocoton");
    rejilla.attach(&k1, 0, 0, 1, 1);
    rejilla.attach(&k2, 1, 0, 1, 1);
    rejilla.attach(&k3, 0, 1, 1, 1);
    rejilla.attach(&k4, 1, 1, 1, 1);
    col.append(&rejilla);
    let notas = etiqueta("", &["esp-notas"]);
    notas.set_xalign(0.0);
    notas.set_wrap(true);
    notas.set_visible(false);
    col.append(&notas);
    let seg = hcaja(0, &["esp-segmento"]);
    let mut segs: Vec<(String, gtk::ToggleButton)> = Vec::new();
    for (n, g, t) in [("carpetas", G_CARPETA, "Carpetas"), ("grandes", G_ARCHIVO, "Grandes"), ("tipos", G_ETIQUETA, "Tipos")] {
        let b = gtk::ToggleButton::new();
        let h = hcaja(7, &[]);
        h.set_halign(gtk::Align::Center);
        h.append(&icono(g, &[]));
        h.append(&etiqueta(t, &[]));
        b.set_child(Some(&h));
        b.add_css_class("esp-seg");
        b.set_hexpand(true);
        if let Some((_, primero)) = segs.first() {
            b.set_group(Some(primero));
        }
        seg.append(&b);
        segs.push((n.to_string(), b));
    }
    col.append(&seg);
    let pestanas = gtk::Stack::new();
    pestanas.set_transition_type(gtk::StackTransitionType::SlideLeftRight);
    pestanas.set_transition_duration(260);
    pestanas.set_vexpand(true);
    pestanas.add_css_class("esp-tarjeta");
    let nueva_lista = || {
        let l = gtk::ListBox::new();
        l.add_css_class("esp-lista");
        l.set_selection_mode(gtk::SelectionMode::None);
        l.set_activate_on_single_click(true);
        l
    };
    let envolver = |w: &gtk::Widget| {
        let sw = gtk::ScrolledWindow::new();
        sw.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        sw.set_child(Some(w));
        sw.set_vexpand(true);
        sw
    };
    let lista_carpetas = nueva_lista();
    let lista_grandes = nueva_lista();
    let lista_tipos = nueva_lista();
    pestanas.add_named(&envolver(lista_carpetas.upcast_ref()), Some("carpetas"));
    pestanas.add_named(&envolver(lista_grandes.upcast_ref()), Some("grandes"));
    let tipos = vcaja(0, &[]);
    let anillo = gtk::DrawingArea::new();
    anillo.set_content_height(210);
    anillo.set_hexpand(true);
    tipos.append(&anillo);
    tipos.append(&lista_tipos);
    pestanas.add_named(&envolver(tipos.upcast_ref()), Some("tipos"));
    col.append(&pestanas);
    resul.append(&col);
    pila.add_named(&resul, Some("resultado"));
    pila.set_visible_child_name("inicio");

    let v = Rc::new(Vista {
        raiz,
        chips,
        sw_chips,
        lista_chips: RefCell::new(Vec::new()),
        vols: RefCell::new(Vec::new()),
        uso_casa: Cell::new(None),
        b_accion,
        b_accion_ico,
        b_accion_txt,
        pila,
        inicio_error,
        inicio_error_txt,
        pulso,
        barra,
        an_titulo,
        an_tam,
        an_archivos,
        an_carpetas,
        an_ruta,
        migas,
        sw_migas,
        nota,
        b_subir: b_subir.clone(),
        mapa,
        cif_total,
        cif_archivos,
        cif_carpetas,
        cif_tiempo,
        notas,
        pestanas,
        segs,
        lista_carpetas,
        lista_grandes,
        lista_tipos,
        anillo,
        e: RefCell::new(Estado { objetivo: Some(archivos::casa()), ..Default::default() }),
        m: RefCell::new(EstadoMapa::default()),
        abrir: RefCell::new(None),
        actual: RefCell::new(None),
        anillo_vivo: Cell::new(false),
        pulso_vivo: Cell::new(false),
    });

    // ── Señales ──
    let w = Rc::downgrade(&v);
    v.b_accion.connect_clicked(move |_| {
        let Some(v) = w.upgrade() else { return };
        // Sin préstamos vivos al llamar: `empezar` y `detener` modifican el estado.
        let (corriendo, objetivo) = {
            let e = v.e.borrow();
            (e.progreso.is_some(), e.objetivo.clone())
        };
        if corriendo {
            detener(&v);
        } else if let Some(r) = objetivo {
            empezar(&v, r);
        }
    });
    let w = Rc::downgrade(&v);
    b_subir.connect_clicked(move |_| {
        if let Some(v) = w.upgrade() {
            subir(&v);
        }
    });
    let w = Rc::downgrade(&v);
    b_abrir.connect_clicked(move |_| {
        if let Some(v) = w.upgrade() {
            let ruta = {
                let e = v.e.borrow();
                e.res.as_ref().map(|r| r.path_of(e.cur))
            };
            if let Some(r) = ruta {
                abrir_en_teseo(&v, r);
            }
        }
    });
    let w = Rc::downgrade(&v);
    b_repetir.connect_clicked(move |_| {
        if let Some(v) = w.upgrade() {
            let raiz = v.e.borrow().res.as_ref().map(|r| r.path_of(0));
            if let Some(r) = raiz {
                empezar(&v, r);
            }
        }
    });
    let w = Rc::downgrade(&v);
    b_cerrar.connect_clicked(move |_| {
        if let Some(v) = w.upgrade() {
            {
                let mut e = v.e.borrow_mut();
                e.res = None;
                e.cur = 0;
            }
            v.m.borrow_mut().disp = None;
            v.inicio_error.set_reveal_child(false);
            v.pila.set_visible_child_name("inicio");
        }
    });
    for (n, b) in &v.segs {
        let (w, n) = (Rc::downgrade(&v), n.clone());
        b.connect_toggled(move |b| {
            let Some(v) = w.upgrade() else { return };
            if !b.is_active() {
                return;
            }
            v.pestanas.set_visible_child_name(&n);
            if n == "tipos" {
                v.e.borrow_mut().t_anillo = ahora();
                animar_anillo(&v);
            }
        });
    }
    if let Some((_, b)) = v.segs.first() {
        b.set_active(true);
    }
    let w = Rc::downgrade(&v);
    v.raiz.connect_map(move |_| {
        if let Some(v) = w.upgrade() {
            rehacer_chips(&v);
            refrescar_volumenes(&v);
        }
    });

    conectar_listas(&v);
    conectar_mapa(&v);
    conectar_anillo(&v);
    conectar_pulso(&v);
    acciones_menu(&v);
    rehacer_chips(&v);
    v
}

// ── Objetivos ────────────────────────────────────────────────────────────────

fn rehacer_chips(v: &Rc<Vista>) {
    limpiar_caja(&v.chips);
    let mut lista = Vec::new();
    let mut meter = |b: gtk::Button, ruta: PathBuf| {
        v.chips.append(&b);
        let w = Rc::downgrade(v);
        let r2 = ruta.clone();
        b.connect_clicked(move |_| {
            if let Some(v) = w.upgrade() {
                elegir(&v, r2.clone());
            }
        });
        lista.push(Chip { boton: b, ruta });
    };
    let casa = archivos::casa();
    let (b, d) = chip(G_CASA, "#cba6f7", "Carpeta personal", Some(&casa), v.uso_casa.get());
    if v.uso_casa.get().is_none() {
        d.set_text(&bonita(&casa));
    }
    meter(b, casa.clone());
    let f = v.actual.borrow().clone();
    let actual = f.and_then(|f| f());
    if let Some(a) = actual {
        let (b, d) = chip(G_CARPETA_ABIERTA, "#89b4fa", "Carpeta actual", None, None);
        d.set_text(&bonita(&a));
        b.set_tooltip_text(Some(&a.to_string_lossy()));
        meter(b, a);
    }
    let propia = v.e.borrow().personalizada.clone();
    if let Some(p) = propia {
        let nombre = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned());
        let (b, d) = chip(G_CARPETA, "#94e2d5", &nombre, None, None);
        d.set_text(&bonita(&p));
        b.set_tooltip_text(Some(&p.to_string_lossy()));
        meter(b, p);
    }
    let (elegir_b, d) = chip(G_MAS, "#b4befe", "Elegir carpeta…", None, None);
    d.set_text("cualquier carpeta");
    elegir_b.add_css_class("esp-chip-elegir");
    let w = Rc::downgrade(v);
    elegir_b.connect_clicked(move |b| {
        let Some(v) = w.upgrade() else { return };
        let dlg = gtk::FileDialog::builder().title("Carpeta que analizar").modal(true).build();
        let inicial = v.e.borrow().objetivo.clone();
        if let Some(r) = inicial.filter(|r| r.is_dir()) {
            dlg.set_initial_folder(Some(&gio::File::for_path(r)));
        }
        let ventana = b.root().and_downcast::<gtk::Window>();
        let w2 = Rc::downgrade(&v);
        dlg.select_folder(ventana.as_ref(), gio::Cancellable::NONE, move |r| {
            let (Some(v), Ok(f)) = (w2.upgrade(), r) else { return };
            if let Some(p) = f.path() {
                elegir(&v, p.clone());
                empezar(&v, p);
            }
        });
    });
    v.chips.append(&elegir_b);
    // Los volúmenes, detrás (de la última lectura en segundo plano).
    let vols = v.vols.borrow().clone();
    for (vol, uso) in vols {
        let (b, d) = chip(vol.glifo, vol.color, &vol.nombre, Some(&vol.ruta), uso);
        if uso.is_none() {
            d.set_text(if vol.red { "unidad de red" } else { "sin datos de espacio" });
        }
        meter(b, vol.ruta);
    }
    *v.lista_chips.borrow_mut() = lista;
    marcar_chips(v);
}

/// Vuelve a leer los volúmenes montados y su espacio en segundo plano y, si algo ha
/// cambiado, rehace las tarjetas.
fn refrescar_volumenes(v: &Rc<Vista>) {
    let vez = {
        let mut e = v.e.borrow_mut();
        e.gen_chips += 1;
        e.gen_chips
    };
    let w = Rc::downgrade(v);
    glib::spawn_future_local(async move {
        let Ok((vols, uso_casa)) = gio::spawn_blocking(|| volumenes_con_uso(&archivos::casa())).await else { return };
        let Some(v) = w.upgrade() else { return };
        if v.e.borrow().gen_chips != vez {
            return;
        }
        let igual = *v.vols.borrow() == vols && v.uso_casa.get() == uso_casa;
        if igual {
            return;
        }
        // Una carpeta elegida a mano que resulta ser un volumen ya tiene su tarjeta.
        {
            let mut e = v.e.borrow_mut();
            if e.personalizada.as_ref().is_some_and(|p| vols.iter().any(|(vol, _)| &vol.ruta == p)) {
                e.personalizada = None;
            }
        }
        *v.vols.borrow_mut() = vols;
        v.uso_casa.set(uso_casa);
        rehacer_chips(&v);
    });
}

fn marcar_chips(v: &Vista) {
    let obj = v.e.borrow().objetivo.clone();
    // Si dos tarjetas llevan a la misma carpeta, solo se marca la primera.
    let primera = v.lista_chips.borrow().iter().position(|c| Some(&c.ruta) == obj.as_ref());
    for (i, c) in v.lista_chips.borrow().iter().enumerate() {
        if Some(i) == primera {
            c.boton.add_css_class("esp-activo");
        } else {
            c.boton.remove_css_class("esp-activo");
        }
    }
    // Que la tarjeta marcada se vea aunque la fila tenga que desplazarse (cuando ya
    // está colocada).
    if let Some(b) = primera.and_then(|i| v.lista_chips.borrow().get(i).map(|c| c.boton.clone())) {
        let (sw, chips) = (v.sw_chips.clone(), v.chips.clone());
        glib::timeout_add_local_once(Duration::from_millis(60), move || {
            let Some(r) = b.compute_bounds(&chips) else { return };
            let adj = sw.hadjustment();
            let (x0, x1) = (r.x() as f64 - 12.0, (r.x() + r.width()) as f64 + 12.0);
            let (val, pag) = (adj.value(), adj.page_size());
            if x0 < val {
                adj.set_value(x0.max(0.0));
            } else if x1 > val + pag {
                adj.set_value(x1 - pag);
            }
        });
    }
    if v.e.borrow().progreso.is_none() {
        let n = obj.as_ref().map(|p| if p == &archivos::casa() { "Analizar ~".to_string() } else { format!("Analizar {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into())) });
        v.b_accion_txt.set_text(n.as_deref().unwrap_or("Analizar"));
        v.b_accion.set_sensitive(obj.is_some());
    }
}

/// Elige qué analizar (sin empezar todavía).
fn elegir(v: &Rc<Vista>, ruta: PathBuf) {
    let conocida = v.lista_chips.borrow().iter().any(|c| c.ruta == ruta);
    v.e.borrow_mut().objetivo = Some(ruta.clone());
    if !conocida {
        v.e.borrow_mut().personalizada = Some(ruta);
        rehacer_chips(v);
    } else {
        marcar_chips(v);
    }
}

// ── Análisis ─────────────────────────────────────────────────────────────────

fn empezar(v: &Rc<Vista>, ruta: PathBuf) {
    let progreso = Arc::new(uso::Progress::default());
    let parar = Arc::new(AtomicBool::new(false));
    {
        let mut e = v.e.borrow_mut();
        e.parar.store(true, Ordering::SeqCst);
        e.parar = parar.clone();
        e.progreso = Some(progreso.clone());
        e.t_inicio = ahora();
        e.objetivo = Some(ruta.clone());
        e.ultimo = (0, 0);
    }
    uso::scan(ruta.clone(), progreso.clone(), parar);
    v.inicio_error.set_reveal_child(false);
    v.an_titulo.set_text(&format!("Analizando {}…", bonita(&ruta)));
    v.an_tam.set_text("0 B");
    v.an_archivos.set_text("0");
    v.an_carpetas.set_text("0");
    v.an_ruta.set_text("");
    v.b_accion_ico.set_text(G_STOP);
    v.b_accion_txt.set_text("Detener");
    v.b_accion.add_css_class("esp-detener");
    v.b_accion.set_sensitive(true);
    marcar_chips(v);
    // La página del avance solo aparece si el análisis tarda: con la caché caliente
    // termina en unas decenas de milisegundos y se pasa directamente al resultado.
    let (w, p2) = (Rc::downgrade(v), progreso.clone());
    glib::timeout_add_local_once(Duration::from_millis(250), move || {
        let Some(v) = w.upgrade() else { return };
        let vigente = v.e.borrow().progreso.as_ref().is_some_and(|p| Arc::ptr_eq(p, &p2));
        if vigente {
            v.pila.set_visible_child_name("analizando");
            animar_pulso(&v);
        }
    });
    let w = Rc::downgrade(v);
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(v) = w.upgrade() else { return glib::ControlFlow::Break };
        // Otro análisis ha sustituido a este.
        let vigente = v.e.borrow().progreso.as_ref().is_some_and(|p| Arc::ptr_eq(p, &progreso));
        if !vigente {
            return glib::ControlFlow::Break;
        }
        let (bytes, dirs) = (progreso.bytes.load(Ordering::Relaxed), progreso.dirs.load(Ordering::Relaxed));
        v.e.borrow_mut().ultimo = (bytes, dirs);
        v.an_tam.set_text(&tam(bytes));
        v.an_archivos.set_text(&miles(progreso.files.load(Ordering::Relaxed)));
        v.an_carpetas.set_text(&miles(dirs));
        let actual = progreso.current.lock().map(|c| c.clone()).unwrap_or_default();
        v.an_ruta.set_text(&archivos::bonita(&actual));
        if !progreso.done.load(Ordering::Acquire) {
            return glib::ControlFlow::Continue;
        }
        let res = progreso.result.lock().ok().and_then(|r| r.clone());
        let error = progreso.error.lock().ok().and_then(|r| r.clone());
        terminar(&v, res, error);
        glib::ControlFlow::Break
    });
}

fn detener(v: &Rc<Vista>) {
    v.e.borrow().parar.store(true, Ordering::SeqCst);
    v.b_accion.set_sensitive(false);
    v.b_accion_txt.set_text("Deteniendo…");
}

fn terminar(v: &Rc<Vista>, res: Option<Arc<ScanResult>>, error: Option<String>) {
    v.e.borrow_mut().progreso = None;
    v.b_accion_ico.set_text(G_PLAY);
    v.b_accion.remove_css_class("esp-detener");
    marcar_chips(v);
    match res.filter(|r| !r.nodes.is_empty()) {
        Some(res) => mostrar_resultado(v, res),
        None => {
            v.inicio_error_txt.set_text(error.as_deref().unwrap_or("No se pudo analizar la carpeta."));
            v.inicio_error.set_reveal_child(true);
            v.pila.set_visible_child_name("inicio");
            // Una carpeta que no se pudo leer no se queda como tarjeta ni como objetivo.
            let rehacer = {
                let mut e = v.e.borrow_mut();
                let fallida = e.objetivo.clone();
                let quitar = fallida.is_some() && e.personalizada == fallida;
                if quitar {
                    e.personalizada = None;
                    let anterior = e.res.as_ref().map(|r| r.path_of(0)).filter(|r| v.lista_chips.borrow().iter().any(|c| &c.ruta == r));
                    e.objetivo = Some(anterior.unwrap_or_else(archivos::casa));
                }
                quitar
            };
            if rehacer {
                rehacer_chips(v);
            } else {
                marcar_chips(v);
            }
        }
    }
}

fn mostrar_resultado(v: &Rc<Vista>, res: Arc<ScanResult>) {
    {
        let mut e = v.e.borrow_mut();
        e.res = Some(res.clone());
        e.cur = 0;
        e.tipo_hover = None;
        e.t_anillo = ahora();
    }
    {
        let mut m = v.m.borrow_mut();
        m.disp = None;
        m.zoom = None;
        m.hover = None;
        m.raton = None;
    }
    let raiz = &res.nodes[0];
    v.cif_total.set_text(&tam(raiz.size));
    v.cif_archivos.set_text(&miles(raiz.files));
    v.cif_carpetas.set_text(&miles(raiz.dirs));
    v.cif_tiempo.set_text(&fmt_dur(res.secs));
    let mut notas = Vec::new();
    if res.cancelled {
        notas.push("Análisis detenido: las cifras son parciales.".to_string());
    }
    if res.errors > 0 {
        notas.push(format!("{} sin permiso de lectura.", plural(res.errors, "carpeta o archivo", "carpetas o archivos")));
    }
    if res.other_fs > 0 {
        notas.push(format!("{} de otros discos o montajes sin incluir.", plural(res.other_fs, "punto de montaje", "puntos de montaje")));
    }
    if res.nested_volumes > 0 {
        notas.push(format!("{} sin recorrer.", plural(res.nested_volumes, "subvolumen", "subvolúmenes")));
    }
    v.notas.set_visible(!notas.is_empty());
    v.notas.set_markup(&notas.iter().map(|n| format!("<span foreground='#f9e2af'>{G_AVISO}</span>  {}", esc(n))).collect::<Vec<_>>().join("\n"));
    llenar_grandes(v, &res);
    llenar_tipos(v, &res);
    v.pila.set_visible_child_name("resultado");
    ir_a(v, 0, false);
    if v.pestanas.visible_child_name().as_deref() == Some("tipos") {
        animar_anillo(v);
    }
}

// ── Navegación ───────────────────────────────────────────────────────────────

fn area_mapa(w: f64, h: f64) -> R {
    R::new(8.0, 8.0, (w - 16.0).max(1.0), (h - 16.0).max(1.0))
}

fn es_ancestro(res: &ScanResult, a: u32, mut b: u32) -> bool {
    while b != 0 {
        b = res.nodes[b as usize].parent;
        if b == a {
            return true;
        }
    }
    false
}

/// Hija de `a` en el camino hacia `b` (que cuelga de `a`).
fn hija_hacia(res: &ScanResult, a: u32, mut b: u32) -> u32 {
    while b != 0 && res.nodes[b as usize].parent != a {
        b = res.nodes[b as usize].parent;
    }
    b
}

fn ir_a(v: &Rc<Vista>, nuevo: u32, animar: bool) {
    let Some(res) = v.e.borrow().res.clone() else { return };
    if nuevo as usize >= res.nodes.len() {
        return;
    }
    let viejo = v.e.borrow().cur;
    let (w, h) = (v.mapa.width() as f64, v.mapa.height() as f64);
    let area = area_mapa(w, h);
    let t = ahora();
    {
        let mut m = v.m.borrow_mut();
        m.zoom = None;
        m.hover = None;
        let mut zoom = None;
        if animar && w > 40.0 && h > 40.0 && nuevo != viejo {
            let disp_viejo = match m.disp.take() {
                Some(d) if d.cur == viejo && d.area == area => d,
                _ => disponer(&res, viejo, area),
            };
            let disp_nuevo = disponer(&res, nuevo, area);
            if es_ancestro(&res, viejo, nuevo) {
                // Entrar: el cuadro de la carpeta (o del camino hacia ella) crece.
                let foco = disp_viejo.rect_de(nuevo).or_else(|| disp_viejo.rect_de(hija_hacia(&res, viejo, nuevo)));
                zoom = Some(Zoom { t0: t, entrar: true, foco: foco.unwrap_or(area.escalar(0.2)), madre: disp_viejo, hija: disp_nuevo });
            } else if es_ancestro(&res, nuevo, viejo) {
                let foco = disp_nuevo.rect_de(viejo).or_else(|| disp_nuevo.rect_de(hija_hacia(&res, nuevo, viejo)));
                zoom = Some(Zoom { t0: t, entrar: false, foco: foco.unwrap_or(area.escalar(0.2)), madre: disp_nuevo, hija: disp_viejo });
            }
            m.disp = None;
        }
        match zoom {
            Some(z) => {
                m.disp = Some(if z.entrar { z.hija.clone() } else { z.madre.clone() });
                m.zoom = Some(z);
            }
            None => {
                m.disp = None;
                m.t_aparece = t;
            }
        }
    }
    v.e.borrow_mut().cur = nuevo;
    pintar_migas(v, &res);
    llenar_carpetas(v, &res);
    v.b_subir.set_sensitive(nuevo != 0);
    animar_mapa(v);
}

fn subir(v: &Rc<Vista>) {
    let padre = {
        let e = v.e.borrow();
        let Some(res) = e.res.as_ref() else { return };
        if e.cur == 0 {
            return;
        }
        res.nodes[e.cur as usize].parent
    };
    ir_a(v, padre, true);
}

fn abrir_en_teseo(v: &Rc<Vista>, ruta: PathBuf) {
    let f = v.abrir.borrow().clone();
    match f {
        Some(f) => f(ruta),
        None => archivos::abrir(&ruta.to_string_lossy()),
    }
}

fn pintar_migas(v: &Rc<Vista>, res: &ScanResult) {
    limpiar_caja(&v.migas);
    let cur = v.e.borrow().cur;
    let mut cadena = vec![cur];
    let mut i = cur;
    while i != 0 {
        i = res.nodes[i as usize].parent;
        cadena.push(i);
    }
    cadena.reverse();
    let n = cadena.len();
    // Con muchos niveles, los intermedios se resumen en «…» (quedan la raíz y los tres últimos).
    let saltar = if n > 4 { n - 3 } else { 0 };
    for (k, idx) in cadena.iter().enumerate() {
        if k >= 1 && k < saltar {
            if k == saltar - 1 {
                let ocultos: Vec<String> = cadena[1..saltar].iter().map(|i| res.nodes[*i as usize].display_name()).collect();
                let b = gtk::Button::with_label("…");
                b.add_css_class("esp-miga");
                b.set_tooltip_text(Some(&ocultos.join(" › ")));
                let (w, destino) = (Rc::downgrade(v), *idx);
                b.connect_clicked(move |_| {
                    if let Some(v) = w.upgrade() {
                        ir_a(&v, destino, true);
                    }
                });
                v.migas.append(&b);
                v.migas.append(&icono(G_FLECHA, &["esp-miga-sep"]));
            }
            continue;
        }
        let nombre = if *idx == 0 { bonita(&res.path_of(0)) } else { res.nodes[*idx as usize].display_name() };
        let ultima = k + 1 == n;
        let b = gtk::Button::new();
        let h = hcaja(6, &[]);
        if *idx == 0 {
            h.append(&icono(G_TARTA, &["esp-miga-ico"]));
        }
        let l = etiqueta(&nombre, &[]);
        l.set_ellipsize(pango::EllipsizeMode::Middle);
        // Un mínimo legible: la carpeta actual casi entera y las demás reconocibles.
        let largo = nombre.chars().count() as i32;
        l.set_width_chars(largo.min(if ultima { 16 } else { 7 }));
        l.set_max_width_chars(if ultima { 30 } else { 18 });
        if largo > 7 {
            b.set_tooltip_text(Some(&nombre));
        }
        h.append(&l);
        b.set_child(Some(&h));
        b.add_css_class("esp-miga");
        if ultima {
            b.add_css_class("esp-miga-actual");
        }
        let (w, destino) = (Rc::downgrade(v), *idx);
        b.connect_clicked(move |_| {
            if let Some(v) = w.upgrade() {
                ir_a(&v, destino, true);
            }
        });
        v.migas.append(&b);
        if !ultima {
            v.migas.append(&icono(G_FLECHA, &["esp-miga-sep"]));
        }
    }
    let nodo = &res.nodes[cur as usize];
    let mut nota = format!("{} · {}", tam(nodo.size), plural(nodo.files, "archivo", "archivos"));
    if cur != 0 {
        nota.push_str(&format!(" · {} del total", fmt_pct(pct(nodo.size, res.nodes[0].size))));
    }
    v.nota.set_text(&nota);
    v.nota.set_tooltip_text(Some(&nota));
    // Al final de las migas está la carpeta actual: que se vea siempre.
    let sw = v.sw_migas.clone();
    glib::timeout_add_local_once(Duration::from_millis(60), move || {
        let adj = sw.hadjustment();
        adj.set_value(adj.upper() - adj.page_size());
    });
}

// ── Listas ───────────────────────────────────────────────────────────────────

/// Datos de cada fila de una lista, guardados en la propia fila.
#[derive(Clone)]
enum Destino {
    Carpeta(u32),
    Archivo(PathBuf),
}

fn poner_destino(r: &gtk::ListBoxRow, d: Destino) {
    unsafe {
        r.set_data("destino", d);
    }
}
fn destino(r: &gtk::ListBoxRow) -> Option<Destino> {
    unsafe { r.data::<Destino>("destino").map(|p| p.as_ref().clone()) }
}

fn conectar_listas(v: &Rc<Vista>) {
    let w = Rc::downgrade(v);
    v.lista_carpetas.connect_row_activated(move |_, r| {
        let Some(v) = w.upgrade() else { return };
        match destino(r) {
            Some(Destino::Carpeta(c)) => ir_a(&v, c, true),
            Some(Destino::Archivo(p)) => abrir_en_teseo(&v, p),
            _ => {}
        }
    });
    let w = Rc::downgrade(v);
    v.lista_grandes.connect_row_activated(move |_, r| {
        let Some(v) = w.upgrade() else { return };
        if let Some(Destino::Archivo(p)) = destino(r) {
            abrir_en_teseo(&v, p);
        }
    });
    // Menú contextual en las listas de carpetas y archivos.
    for l in [&v.lista_carpetas, &v.lista_grandes] {
        let gc = gtk::GestureClick::builder().button(3).build();
        let (w, l2) = (Rc::downgrade(v), l.clone());
        gc.connect_pressed(move |_, _, x, y| {
            let Some(v) = w.upgrade() else { return };
            let Some(r) = l2.row_at_y(y as i32) else { return };
            let ruta = match destino(&r) {
                Some(Destino::Carpeta(c)) => v.e.borrow().res.as_ref().map(|res| (res.path_of(c), true)),
                Some(Destino::Archivo(p)) => Some((p, false)),
                _ => None,
            };
            if let Some((ruta, carpeta)) = ruta {
                abrir_menu(&v, l2.upcast_ref(), x, y, ruta, carpeta);
            }
        });
        l.add_controller(gc);
    }
}

fn llenar_carpetas(v: &Rc<Vista>, res: &Arc<ScanResult>) {
    let l = &v.lista_carpetas;
    limpiar_lista(l);
    // Cualquier lista de archivos que esté en camino queda descartada desde ya.
    let (cur, vez) = {
        let mut e = v.e.borrow_mut();
        e.gen_archivos += 1;
        (e.cur, e.gen_archivos)
    };
    let Some(nodo) = res.nodes.get(cur as usize) else { return };
    let total = nodo.size.max(1);
    for (i, c) in nodo.children.iter().take(MAX_FILAS).enumerate() {
        let n = &res.nodes[*c as usize];
        let t = if i < MAX_CUADROS { i % PALETA.len() } else { T_GRIS };
        let detalle = format!("{} · {} · {}", fmt_pct(pct(n.size, nodo.size)), plural(n.files, "archivo", "archivos"), plural(n.dirs, "carpeta", "carpetas"));
        let r = fila(G_CARPETA, t, &n.display_name(), &detalle, n.size, n.size as f64 / total as f64);
        poner_destino(&r, Destino::Carpeta(*c));
        l.append(&r);
    }
    if nodo.children.len() > MAX_FILAS {
        l.append(&fila_aviso(&format!("… y {} más pequeñas", plural((nodo.children.len() - MAX_FILAS) as u64, "carpeta", "carpetas"))));
    }
    if nodo.children.is_empty() && nodo.own_files == 0 {
        l.append(&fila_aviso("Carpeta vacía"));
        return;
    }
    if nodo.own_files == 0 {
        return;
    }
    // Los archivos sueltos se leen en segundo plano.
    let espera = fila_aviso(&format!("Leyendo {}…", plural(nodo.own_files, "archivo", "archivos")));
    l.append(&espera);
    let (res2, origen, w) = (res.clone(), res.clone(), Rc::downgrade(v));
    glib::spawn_future_local(async move {
        let lista = gio::spawn_blocking(move || res2.list_files(cur, 300)).await.unwrap_or_default();
        let Some(v) = w.upgrade() else { return };
        // Solo si sigue siendo el mismo análisis, la misma carpeta y la misma petición.
        let Some(res) = v.e.borrow().res.clone() else { return };
        {
            let e = v.e.borrow();
            if e.gen_archivos != vez || e.cur != cur || !Arc::ptr_eq(&res, &origen) {
                return;
            }
        }
        let Some(nodo) = res.nodes.get(cur as usize) else { return };
        let carpeta = res.path_of(cur);
        if espera.parent().as_ref() == Some(v.lista_carpetas.upcast_ref()) {
            v.lista_carpetas.remove(&espera);
        }
        let total = nodo.size.max(1);
        for f in &lista.files {
            let detalle = if f.links > 1 { format!("{} · {} enlaces duros", fmt_pct(pct(f.size, nodo.size)), f.links) } else { fmt_pct(pct(f.size, nodo.size)) };
            let r = fila(G_ARCHIVO, T_GRIS, &f.display_name(), &detalle, f.size, f.size as f64 / total as f64);
            poner_destino(&r, Destino::Archivo(carpeta.join(&f.name)));
            v.lista_carpetas.append(&r);
        }
        if lista.unreadable {
            v.lista_carpetas.append(&fila_aviso("No se pudo leer la lista completa de archivos de esta carpeta."));
        } else if lista.truncated() {
            let resto = lista.total.saturating_sub(lista.files.len() as u64);
            v.lista_carpetas.append(&fila_aviso(&format!("… y {} más pequeños", plural(resto, "archivo", "archivos"))));
        }
    });
}

fn llenar_grandes(v: &Rc<Vista>, res: &ScanResult) {
    let l = &v.lista_grandes;
    limpiar_lista(l);
    let total = res.nodes[0].size.max(1);
    let mut colores: Vec<(String, usize)> = Vec::new();
    for (i, (ext, _, _)) in res.exts.iter().take(SEGMENTOS).enumerate() {
        colores.push((ext.clone(), i));
    }
    for f in res.top.iter().take(MAX_GRANDES) {
        let carpeta = res.path_of(f.dir);
        let nombre = f.display_name();
        let ext = extension(&nombre);
        let t = colores.iter().find(|(e, _)| *e == ext).map(|x| x.1).unwrap_or(T_GRIS);
        let r = fila(G_ARCHIVO, t, &nombre, &bonita(&carpeta), f.size, f.size as f64 / total as f64);
        let ruta = res.file_path(f);
        r.set_tooltip_text(Some(&format!("{}\nPulsa para verlo en su carpeta", ruta.display())));
        poner_destino(&r, Destino::Archivo(ruta));
        l.append(&r);
    }
    if res.top.is_empty() {
        l.append(&fila_aviso("No hay archivos"));
    }
}

/// Extensión como la agrupa el análisis (minúsculas; si no es sencilla, «sin extensión»).
fn extension(nombre: &str) -> String {
    match nombre.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() && !ext.is_empty() && ext.len() <= 12 && ext.chars().all(|c| c.is_ascii_alphanumeric() || "_-+~".contains(c)) => ext.to_ascii_lowercase(),
        _ => uso::NO_EXTENSION.to_string(),
    }
}

fn nombre_tipo(ext: &str) -> String {
    if ext == uso::NO_EXTENSION { "Sin extensión".into() } else { format!(".{ext}") }
}

fn llenar_tipos(v: &Rc<Vista>, res: &ScanResult) {
    let l = &v.lista_tipos;
    limpiar_lista(l);
    let total = res.nodes[0].size.max(1);
    for (i, (ext, bytes, n)) in res.exts.iter().take(MAX_TIPOS).enumerate() {
        let t = if i < SEGMENTOS { i } else { T_GRIS };
        let r = fila(G_ETIQUETA, t, &nombre_tipo(ext), &format!("{} · {}", fmt_pct(pct(*bytes, total)), plural(*n, "archivo", "archivos")), *bytes, *bytes as f64 / total as f64);
        r.set_activatable(false);
        // Al pasar por la fila se resalta su parte del anillo.
        let mov = gtk::EventControllerMotion::new();
        let w = Rc::downgrade(v);
        let k = i.min(SEGMENTOS);
        mov.connect_enter(move |_, _, _| {
            if let Some(v) = w.upgrade() {
                v.e.borrow_mut().tipo_hover = Some(k);
                v.anillo.queue_draw();
            }
        });
        let w = Rc::downgrade(v);
        mov.connect_leave(move |_| {
            if let Some(v) = w.upgrade() {
                v.e.borrow_mut().tipo_hover = None;
                v.anillo.queue_draw();
            }
        });
        r.add_controller(mov);
        l.append(&r);
    }
    if res.exts.is_empty() {
        l.append(&fila_aviso("No hay archivos"));
    }
}

// ── Menú contextual ──────────────────────────────────────────────────────────

fn acciones_menu(v: &Rc<Vista>) {
    let grupo = gio::SimpleActionGroup::new();
    let accion = |nombre: &str, f: fn(&Rc<Vista>, PathBuf, bool)| {
        let a = gio::SimpleAction::new(nombre, None);
        let w = Rc::downgrade(v);
        a.connect_activate(move |_, _| {
            let Some(v) = w.upgrade() else { return };
            let ruta = v.e.borrow().menu_ruta.clone();
            if let Some((r, carpeta)) = ruta {
                f(&v, r, carpeta);
            }
        });
        grupo.add_action(&a);
    };
    accion("abrir", |v, r, _| abrir_en_teseo(v, r));
    accion("analizar", |v, r, carpeta| {
        let r = if carpeta { r } else { r.parent().map(Path::to_path_buf).unwrap_or(r) };
        elegir(v, r.clone());
        empezar(v, r);
    });
    accion("copiar", |v, r, _| {
        v.raiz.clipboard().set_text(&r.to_string_lossy());
        crate::ui::aviso("Ruta copiada");
    });
    v.raiz.insert_action_group("esp", Some(&grupo));
}

/// Menú de una ruta del análisis; `carpeta` lo dice el propio análisis (sin preguntar
/// al disco, que podría tardar).
fn abrir_menu(v: &Rc<Vista>, w: &gtk::Widget, x: f64, y: f64, ruta: PathBuf, carpeta: bool) {
    v.e.borrow_mut().menu_ruta = Some((ruta, carpeta));
    let menu = gio::Menu::new();
    let s1 = gio::Menu::new();
    s1.append(Some(if carpeta { "Abrir en Teseo" } else { "Mostrar en Teseo" }), Some("esp.abrir"));
    s1.append(Some(if carpeta { "Analizar desde aquí" } else { "Analizar su carpeta" }), Some("esp.analizar"));
    menu.append_section(None, &s1);
    let s2 = gio::Menu::new();
    s2.append(Some("Copiar ruta"), Some("esp.copiar"));
    menu.append_section(None, &s2);
    let pm = gtk::PopoverMenu::from_model(Some(&menu));
    pm.set_has_arrow(false);
    pm.set_parent(w);
    pm.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    pm.set_halign(gtk::Align::Start);
    pm.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    pm.popup();
}

fn menu_mapa(v: &Rc<Vista>, x: f64, y: f64) {
    let ruta = {
        let e = v.e.borrow();
        let Some(res) = e.res.as_ref() else { return };
        let m = v.m.borrow();
        let cosa = m.disp.as_ref().and_then(|d| d.en(x, y).and_then(|h| d.pieza(h)).map(|p| p.cosa));
        match cosa {
            Some(Cosa::Carpeta(c)) => res.path_of(c),
            Some(Cosa::Propios(c)) | Some(Cosa::Resto(c)) => res.path_of(c),
            None => res.path_of(e.cur),
        }
    };
    abrir_menu(v, v.mapa.upcast_ref(), x, y, ruta, true);
}

// ══ Mapa de cuadros ══════════════════════════════════════════════════════════

fn raton(v: &Rc<Vista>, p: Option<(f64, f64)>) {
    let mut m = v.m.borrow_mut();
    m.raton = p;
    let h = match (p, &m.disp, &m.zoom) {
        (Some((x, y)), Some(d), None) => d.en(x, y),
        _ => None,
    };
    let sobre_carpeta = h.and_then(|h| m.disp.as_ref().and_then(|d| d.pieza(h))).is_some_and(|p| matches!(p.cosa, Cosa::Carpeta(_)));
    m.hover = h;
    drop(m);
    v.mapa.set_cursor_from_name(Some(if sobre_carpeta { "pointer" } else { "default" }));
    v.mapa.queue_draw();
}

fn conectar_mapa(v: &Rc<Vista>) {
    let w = Rc::downgrade(v);
    v.mapa.set_draw_func(move |_, cr, ww, hh| {
        if let Some(v) = w.upgrade() {
            dibujar_mapa(&v, cr, ww as f64, hh as f64);
        }
    });
    let mov = gtk::EventControllerMotion::new();
    let w = Rc::downgrade(v);
    mov.connect_motion(move |_, x, y| {
        if let Some(v) = w.upgrade() {
            raton(&v, Some((x, y)));
        }
    });
    let w = Rc::downgrade(v);
    mov.connect_enter(move |_, x, y| {
        if let Some(v) = w.upgrade() {
            raton(&v, Some((x, y)));
        }
    });
    let w = Rc::downgrade(v);
    mov.connect_leave(move |_| {
        if let Some(v) = w.upgrade() {
            raton(&v, None);
        }
    });
    v.mapa.add_controller(mov);
    let clic = gtk::GestureClick::new();
    clic.set_button(0);
    let w = Rc::downgrade(v);
    clic.connect_pressed(move |g, _, x, y| {
        let Some(v) = w.upgrade() else { return };
        match g.current_button() {
            3 => menu_mapa(&v, x, y),
            8 => subir(&v),
            _ => {}
        }
    });
    let w = Rc::downgrade(v);
    clic.connect_released(move |g, _, x, y| {
        let Some(v) = w.upgrade() else { return };
        if g.current_button() != 1 {
            return;
        }
        v.mapa.grab_focus();
        let destino = {
            let m = v.m.borrow();
            if m.zoom.is_some() {
                return;
            }
            m.disp.as_ref().and_then(|d| d.en(x, y).and_then(|h| d.pieza(h)).map(|p| p.cosa))
        };
        match destino {
            Some(Cosa::Carpeta(c)) => ir_a(&v, c, true),
            Some(Cosa::Propios(c)) => {
                // Los archivos sueltos están en la lista de carpetas.
                if c != v.e.borrow().cur {
                    ir_a(&v, c, true);
                }
                if let Some((_, b)) = v.segs.iter().find(|(n, _)| n == "carpetas") {
                    b.set_active(true);
                }
            }
            _ => {}
        }
    });
    v.mapa.add_controller(clic);
    let teclas = gtk::EventControllerKey::new();
    let w = Rc::downgrade(v);
    teclas.connect_key_pressed(move |_, k, _, _| {
        let Some(v) = w.upgrade() else { return glib::Propagation::Proceed };
        if k == gdk::Key::BackSpace {
            subir(&v);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    v.raiz.add_controller(teclas);
    // Al cambiar de tamaño se recoloca sin animación.
    let w = Rc::downgrade(v);
    v.mapa.connect_resize(move |_, _, _| {
        if let Some(v) = w.upgrade() {
            let mut m = v.m.borrow_mut();
            m.hover = None;
        }
    });
}

fn animar_mapa(v: &Rc<Vista>) {
    v.mapa.queue_draw();
    if v.m.borrow().animando {
        return;
    }
    v.m.borrow_mut().animando = true;
    let w = Rc::downgrade(v);
    v.mapa.add_tick_callback(move |da, _| {
        let Some(v) = w.upgrade() else { return glib::ControlFlow::Break };
        da.queue_draw();
        let mut m = v.m.borrow_mut();
        let t = ahora();
        let n = m.disp.as_ref().map(|d| d.celdas.len()).unwrap_or(0) as f64;
        let vivo = m.zoom.is_some() || t - m.t_aparece < DUR_APARECE + n.min(40.0) * 0.018 + 0.05;
        if !vivo {
            m.animando = false;
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

fn dibujar_mapa(v: &Vista, cr: &cairo::Context, w: f64, h: f64) {
    let Some(res) = v.e.borrow().res.clone() else { return };
    let cur = v.e.borrow().cur;
    let area = area_mapa(w, h);
    let t = ahora();
    let mut m = v.m.borrow_mut();
    if m.disp.as_ref().is_none_or(|d| d.cur != cur || d.area != area) {
        let recolocado = m.disp.as_ref().is_some_and(|d| d.cur == cur);
        m.disp = Some(disponer(&res, cur, area));
        if recolocado {
            m.hover = None;
        }
    }

    // Fondo: un halo suave que da profundidad.
    let halo = cairo::RadialGradient::new(w * 0.3, h * 0.2, 0.0, w * 0.5, h * 0.5, w.max(h) * 0.8);
    halo.add_color_stop_rgba(0.0, MALVA.0, MALVA.1, MALVA.2, 0.06);
    halo.add_color_stop_rgba(1.0, AZUL.0, AZUL.1, AZUL.2, 0.0);
    let _ = cr.set_source(&halo);
    cr.paint().ok();

    cr.save().ok();
    ruta_redondeada(cr, area.encoger(-2.0), 14.0);
    cr.clip();
    let mut fin_zoom = false;
    if let Some(z) = &m.zoom {
        let p = ((t - z.t0) / DUR_ZOOM).clamp(0.0, 1.0);
        let e = ease_in_out_cubic(p);
        let q = if z.entrar { e } else { 1.0 - e };
        let foco = R::mezcla(z.foco, area, q);
        let (madre, hija) = (&z.madre, &z.hija);
        let (fz, a0) = (z.foco, area);
        capa_alfa(cr, 1.0 - q * 0.85, |cr| pintar_disp(cr, madre, &|r: R| r.mapear(fz, foco), None, None, t));
        capa_alfa(cr, q.powf(0.7), |cr| pintar_disp(cr, hija, &|r: R| r.mapear(a0, foco), None, None, t));
        // Marco del cuadro que crece.
        ruta_redondeada(cr, foco.encoger(1.0), 10.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.35 * (1.0 - (2.0 * q - 1.0).abs()));
        cr.set_line_width(1.5);
        let _ = cr.stroke();
        fin_zoom = p >= 1.0;
    } else if let Some(d) = &m.disp {
        if d.celdas.is_empty() {
            texto_centrado(cr, area.x + area.w / 2.0, area.y + area.h / 2.0 - 16.0, G_CARPETA_ABIERTA, 34.0, false, true, GRIS, 0.5);
            texto_centrado(cr, area.x + area.w / 2.0, area.y + area.h / 2.0 + 22.0, "Carpeta vacía", 14.0, true, false, GRIS, 0.8);
        } else {
            pintar_disp(cr, d, &|r: R| r, m.hover, Some(m.t_aparece), t);
        }
    }
    cr.restore().ok();
    if fin_zoom {
        m.zoom = None;
        m.t_aparece = t - 10.0;
    }

    // Ficha flotante del cuadro bajo el ratón.
    if m.zoom.is_none()
        && let (Some(hv), Some((mx, my)), Some(d)) = (m.hover, m.raton, &m.disp)
        && let Some(p) = d.pieza(hv)
    {
        ficha(cr, &res, p, mx, my, w, h);
    }
}

/// Pinta en una capa aparte y la compone con transparencia.
fn capa_alfa(cr: &cairo::Context, a: f64, f: impl FnOnce(&cairo::Context)) {
    if a <= 0.002 {
        return;
    }
    cr.push_group();
    f(cr);
    if cr.pop_group_to_source().is_ok() {
        let _ = cr.paint_with_alpha(a.min(1.0));
    }
}

/// Rótulo de un cuadro: «N carpetas más» se queda en «+N» si no cabe entero.
fn rotulo<'a>(cr: &cairo::Context, p: &'a Pieza, px: f64, negrita: bool, ancho: f64) -> std::borrow::Cow<'a, str> {
    if let Cosa::Resto(_) = p.cosa {
        let (w, _) = capa(cr, &p.nombre, px, negrita, false).pixel_size();
        if w as f64 > ancho {
            return format!("+{}", miles(p.carpetas)).into();
        }
    }
    p.nombre.as_str().into()
}

fn pintar_disp(cr: &cairo::Context, d: &Disposicion, mapa: &dyn Fn(R) -> R, hover: Option<(usize, Option<usize>)>, aparece: Option<f64>, t: f64) {
    for (i, c) in d.celdas.iter().enumerate() {
        let mut r = mapa(c.p.r);
        let mut a = 1.0;
        let mut k = 1.0;
        if let Some(t0) = aparece {
            let x = (t - t0 - (i.min(40) as f64) * 0.018) / DUR_APARECE;
            a = ease_out_cubic(x * 1.6);
            k = 0.55 + 0.45 * ease_out_back(x);
            r = r.escalar(k);
        }
        if a <= 0.0 {
            continue;
        }
        let r = r.encoger(1.5);
        if r.w < 1.5 || r.h < 1.5 {
            continue;
        }
        let foco_celda = match hover {
            Some((hi, None)) if hi == i => 1.0,
            Some((hi, Some(_))) if hi == i => 0.45,
            _ => 0.0,
        };
        let rayas = !matches!(c.p.cosa, Cosa::Carpeta(_));
        baldosa(cr, r, c.p.color, foco_celda, a, rayas);
        // Segundo nivel.
        if k > 0.98 {
            for (j, s) in c.subs.iter().enumerate() {
                let sr = mapa(s.r).encoger(1.0);
                if sr.w < 3.0 || sr.h < 3.0 {
                    continue;
                }
                let f = if hover == Some((i, Some(j))) { 1.0 } else { 0.0 };
                sub_baldosa(cr, sr, s.color, f, a);
                if sr.w > 64.0 && sr.h > 22.0 {
                    cr.save().ok();
                    cr.rectangle(sr.x, sr.y, sr.w, sr.h);
                    cr.clip();
                    texto(cr, sr.x + 6.0, sr.y + 4.0, &rotulo(cr, s, 11.0, false, sr.w - 12.0), 11.0, false, TEXTO, 0.9 * a, Some(sr.w - 12.0));
                    if sr.h > 38.0 {
                        texto(cr, sr.x + 6.0, sr.y + 19.0, &tam(s.tam), 10.0, false, TEXTO, 0.6 * a, Some(sr.w - 12.0));
                    }
                    cr.restore().ok();
                }
            }
        }
        // Rótulos.
        if r.w > 46.0 && r.h > 22.0 {
            cr.save().ok();
            cr.rectangle(r.x, r.y, r.w, r.h);
            cr.clip();
            let grande = r.w > 150.0 && r.h > 90.0;
            let px = if grande { 13.5 } else { 12.0 };
            let (_, th) = texto(cr, r.x + 9.0, r.y + 7.0, &rotulo(cr, &c.p, px, true, r.w - 18.0), px, true, TEXTO, a, Some(r.w - 18.0));
            if r.h > 40.0 {
                let linea = if r.w > 130.0 { format!("{}  ·  {}", tam(c.p.tam), fmt_pct(c.p.pct)) } else { tam(c.p.tam) };
                texto(cr, r.x + 9.0, r.y + 8.0 + th, &linea, 10.5, false, TEXTO, 0.72 * a, Some(r.w - 18.0));
            }
            cr.restore().ok();
        }
    }
}

/// Ficha de cristal que sigue al ratón con los datos del cuadro.
#[allow(clippy::too_many_arguments)]
fn ficha(cr: &cairo::Context, res: &ScanResult, p: &Pieza, mx: f64, my: f64, w: f64, h: f64) {
    let ancho = 270.0;
    let mut lineas: Vec<(String, f64, bool, C, f64)> = Vec::new();
    lineas.push((p.nombre.clone(), 13.5, true, TEXTO, 1.0));
    let padre = match p.cosa {
        Cosa::Carpeta(c) => res.nodes[c as usize].parent,
        Cosa::Propios(c) | Cosa::Resto(c) => c,
    };
    let nombre_padre = if padre == 0 { bonita(&res.path_of(0)) } else { res.nodes[padre as usize].display_name() };
    lineas.push((tam(p.tam), 20.0, true, p.color, 1.0));
    lineas.push((format!("{} de «{}»", fmt_pct(p.pct), nombre_padre), 11.0, false, TEXTO, 0.7));
    let mut cuenta = plural(p.archivos, "archivo", "archivos");
    if p.carpetas > 0 {
        cuenta.push_str(&format!(" · {}", plural(p.carpetas, "carpeta", "carpetas")));
    }
    lineas.push((cuenta, 11.0, false, TEXTO, 0.7));
    let pista = match p.cosa {
        Cosa::Carpeta(_) => "Clic para entrar · botón derecho: más",
        Cosa::Propios(_) => "Archivos que están en la propia carpeta",
        Cosa::Resto(_) => "Carpetas pequeñas, juntas en un cuadro",
    };
    lineas.push((pista.into(), 10.0, false, LAVANDA, 0.75));
    // Medir.
    let mut alto = 14.0;
    let mut medidas = Vec::new();
    for (t, px, n, _, _) in &lineas {
        let l = capa(cr, t, *px, *n, false);
        l.set_width(((ancho - 28.0) * pango::SCALE as f64) as i32);
        l.set_ellipsize(pango::EllipsizeMode::Middle);
        let (_, lh) = l.pixel_size();
        medidas.push(lh as f64);
        alto += lh as f64 + 3.0;
    }
    alto += 10.0;
    let mut x = mx + 18.0;
    let mut y = my + 18.0;
    if x + ancho > w - 6.0 {
        x = mx - ancho - 14.0;
    }
    if y + alto > h - 6.0 {
        y = (my - alto - 14.0).max(6.0);
    }
    x = x.max(6.0);
    cristal(cr, R::new(x, y, ancho, alto), 14.0, p.color, 1.0);
    // Barra de color a la izquierda.
    ruta_redondeada(cr, R::new(x + 8.0, y + 12.0, 3.0, alto - 24.0), 1.5);
    rgba(cr, p.color, 0.9);
    let _ = cr.fill();
    let mut yy = y + 12.0;
    for ((t, px, n, c, a), lh) in lineas.iter().zip(medidas) {
        let l = capa(cr, t, *px, *n, false);
        l.set_width(((ancho - 30.0) * pango::SCALE as f64) as i32);
        l.set_ellipsize(pango::EllipsizeMode::Middle);
        cr.move_to(x + 20.0, yy.round());
        rgba(cr, *c, *a);
        pangocairo::functions::show_layout(cr, &l);
        yy += lh + 3.0;
    }
}

// ══ Anillo de tipos ══════════════════════════════════════════════════════════

/// Partes del anillo: (nombre, bytes, archivos, color).
fn partes_anillo(res: &ScanResult) -> Vec<(String, u64, u64, C)> {
    let mut v: Vec<(String, u64, u64, C)> = res.exts.iter().take(SEGMENTOS).enumerate().map(|(i, (e, b, n))| (nombre_tipo(e), *b, *n, tono(i))).collect();
    let (rb, rn) = res.exts.iter().skip(SEGMENTOS).fold((0u64, 0u64), |a, x| (a.0 + x.1, a.1 + x.2));
    if rb > 0 {
        v.push(("Otros tipos".into(), rb, rn, GRIS));
    }
    v
}

fn geometria_anillo(w: f64, h: f64) -> (f64, f64, f64, f64) {
    let r = (w.min(h) / 2.0 - 16.0).max(20.0);
    (w / 2.0, h / 2.0, r, (r * 0.24).clamp(12.0, 26.0))
}

fn parte_en(res: &ScanResult, w: f64, h: f64, x: f64, y: f64) -> Option<usize> {
    let (cx, cy, r, g) = geometria_anillo(w, h);
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    if d < r - g / 2.0 - 6.0 || d > r + g / 2.0 + 8.0 {
        return None;
    }
    let mut ang = (y - cy).atan2(x - cx) + PI / 2.0;
    if ang < 0.0 {
        ang += TAU;
    }
    let partes = partes_anillo(res);
    let total: u64 = partes.iter().map(|p| p.1).sum();
    if total == 0 {
        return None;
    }
    let mut acum = 0.0;
    for (i, p) in partes.iter().enumerate() {
        let a = p.1 as f64 / total as f64 * TAU;
        if ang >= acum && ang < acum + a {
            return Some(i);
        }
        acum += a;
    }
    None
}

fn conectar_anillo(v: &Rc<Vista>) {
    let w = Rc::downgrade(v);
    v.anillo.set_draw_func(move |_, cr, ww, hh| {
        if let Some(v) = w.upgrade() {
            dibujar_anillo(&v, cr, ww as f64, hh as f64);
        }
    });
    let mov = gtk::EventControllerMotion::new();
    let w = Rc::downgrade(v);
    mov.connect_motion(move |c, x, y| {
        let Some(v) = w.upgrade() else { return };
        let Some(da) = c.widget() else { return };
        let res = v.e.borrow().res.clone();
        let h = res.and_then(|r| parte_en(&r, da.width() as f64, da.height() as f64, x, y));
        if h != v.e.borrow().tipo_hover {
            v.e.borrow_mut().tipo_hover = h;
            da.queue_draw();
        }
    });
    let w = Rc::downgrade(v);
    mov.connect_leave(move |c| {
        if let Some(v) = w.upgrade() {
            v.e.borrow_mut().tipo_hover = None;
            if let Some(da) = c.widget() {
                da.queue_draw();
            }
        }
    });
    v.anillo.add_controller(mov);
}

fn animar_anillo(v: &Rc<Vista>) {
    v.anillo.queue_draw();
    if v.anillo_vivo.replace(true) {
        return;
    }
    let w = Rc::downgrade(v);
    v.anillo.add_tick_callback(move |da, _| {
        let Some(v) = w.upgrade() else { return glib::ControlFlow::Break };
        da.queue_draw();
        if ahora() - v.e.borrow().t_anillo > DUR_ANILLO + 0.1 {
            v.anillo_vivo.set(false);
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

fn dibujar_anillo(v: &Vista, cr: &cairo::Context, w: f64, h: f64) {
    let e = v.e.borrow();
    let Some(res) = e.res.as_ref() else { return };
    let partes = partes_anillo(res);
    let total: u64 = partes.iter().map(|p| p.1).sum();
    let (cx, cy, r, g) = geometria_anillo(w, h);
    let avance = ease_out_cubic((ahora() - e.t_anillo) / DUR_ANILLO);
    // Halo y pista.
    let halo = cairo::RadialGradient::new(cx, cy, r * 0.3, cx, cy, r * 1.3);
    halo.add_color_stop_rgba(0.0, MALVA.0, MALVA.1, MALVA.2, 0.10);
    halo.add_color_stop_rgba(1.0, MALVA.0, MALVA.1, MALVA.2, 0.0);
    let _ = cr.set_source(&halo);
    cr.arc(cx, cy, r * 1.3, 0.0, TAU);
    let _ = cr.fill();
    cr.set_line_width(g);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.06);
    cr.arc(cx, cy, r, 0.0, TAU);
    let _ = cr.stroke();
    if total == 0 {
        texto_centrado(cr, cx, cy, "Sin archivos", 12.0, false, false, GRIS, 0.8);
        return;
    }
    let hover = e.tipo_hover;
    let mut acum = -PI / 2.0;
    let fin_total = -PI / 2.0 + TAU * avance;
    for (i, p) in partes.iter().enumerate() {
        let a = p.1 as f64 / total as f64 * TAU;
        let (a0, a1) = (acum, (acum + a).min(fin_total));
        acum += a;
        if a1 <= a0 {
            continue;
        }
        let hueco = if a > 0.06 { 0.018 } else { 0.0 };
        let sobre = hover == Some(i);
        let otro = hover.is_some() && !sobre;
        let grosor = if sobre { g + 8.0 } else { g };
        let rr = if sobre { r + 3.0 } else { r };
        // Brillo exterior del segmento resaltado.
        if sobre {
            cr.set_line_width(grosor + 10.0);
            rgba(cr, p.3, 0.16);
            cr.arc(cx, cy, rr, a0 + hueco, (a1 - hueco).max(a0 + hueco));
            let _ = cr.stroke();
        }
        cr.set_line_width(grosor);
        let gr = cairo::LinearGradient::new(cx - rr, cy - rr, cx + rr, cy + rr);
        gr.add_color_stop_rgba(0.0, p.3.0, p.3.1, p.3.2, if otro { 0.35 } else { 0.95 });
        gr.add_color_stop_rgba(1.0, p.3.0 * 0.82, p.3.1 * 0.82, p.3.2 * 0.9, if otro { 0.28 } else { 0.80 });
        let _ = cr.set_source(&gr);
        cr.arc(cx, cy, rr, a0 + hueco, (a1 - hueco).max(a0 + hueco));
        let _ = cr.stroke();
        // Reflejo interior.
        cr.set_line_width(1.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, if otro { 0.06 } else { 0.22 });
        cr.arc(cx, cy, rr - grosor / 2.0 + 1.0, a0 + hueco, (a1 - hueco).max(a0 + hueco));
        let _ = cr.stroke();
    }
    // Centro.
    match hover.and_then(|i| partes.get(i)) {
        Some(p) => {
            texto_centrado(cr, cx, cy - 18.0, &p.0, 13.0, true, false, p.3, 1.0);
            texto_centrado(cr, cx, cy + 2.0, &fmt_pct(pct(p.1, total)), 18.0, true, false, TEXTO, 1.0);
            texto_centrado(cr, cx, cy + 22.0, &tam(p.1), 11.0, false, false, TEXTO, 0.65);
        }
        None => {
            texto_centrado(cr, cx, cy - 10.0, &tam(total), 17.0, true, false, TEXTO, 1.0);
            texto_centrado(cr, cx, cy + 12.0, &plural(res.exts.len() as u64, "tipo", "tipos"), 11.0, false, false, TEXTO, 0.6);
        }
    }
}

// ══ Pulso del análisis ═══════════════════════════════════════════════════════

fn conectar_pulso(v: &Rc<Vista>) {
    let w = Rc::downgrade(v);
    v.pulso.set_draw_func(move |_, cr, ww, hh| {
        if let Some(v) = w.upgrade() {
            dibujar_pulso(&v, cr, ww as f64, hh as f64);
        }
    });
    let w = Rc::downgrade(v);
    v.barra.set_draw_func(move |_, cr, ww, hh| {
        if let Some(v) = w.upgrade() {
            dibujar_barra(&v, cr, ww as f64, hh as f64);
        }
    });
}

fn animar_pulso(v: &Rc<Vista>) {
    if v.pulso_vivo.replace(true) {
        return;
    }
    let w = Rc::downgrade(v);
    v.pulso.add_tick_callback(move |da, _| {
        let Some(v) = w.upgrade() else { return glib::ControlFlow::Break };
        da.queue_draw();
        v.barra.queue_draw();
        if v.e.borrow().progreso.is_none() {
            v.pulso_vivo.set(false);
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

fn dibujar_pulso(v: &Vista, cr: &cairo::Context, w: f64, h: f64) {
    let e = v.e.borrow();
    let t = ahora() - e.t_inicio;
    let (bytes, dirs) = e.progreso.as_ref().map(|p| (p.bytes.load(Ordering::Relaxed), p.dirs.load(Ordering::Relaxed))).unwrap_or(e.ultimo);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let r = (w.min(h) / 2.0 - 10.0).max(30.0);
    // Halo que late.
    let lat = 0.5 + 0.5 * (t * 2.4).sin();
    let halo = cairo::RadialGradient::new(cx, cy, 0.0, cx, cy, r * 1.05);
    halo.add_color_stop_rgba(0.0, MALVA.0, MALVA.1, MALVA.2, 0.16 + 0.08 * lat);
    halo.add_color_stop_rgba(0.55, AZUL.0, AZUL.1, AZUL.2, 0.06);
    halo.add_color_stop_rgba(1.0, AZUL.0, AZUL.1, AZUL.2, 0.0);
    let _ = cr.set_source(&halo);
    cr.arc(cx, cy, r * 1.05, 0.0, TAU);
    let _ = cr.fill();
    // Pistas del «plato», girando en sentidos alternos.
    for k in 0..4 {
        let rk = r * (0.42 + 0.17 * k as f64);
        let giro = t * (0.35 + 0.12 * k as f64) * if k % 2 == 0 { 1.0 } else { -1.0 };
        cr.set_line_width(if k == 3 { 1.4 } else { 1.0 });
        let segs = 3 + k * 2;
        for s in 0..segs {
            let a0 = giro + s as f64 / segs as f64 * TAU;
            let a1 = a0 + TAU / segs as f64 * 0.62;
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.07 + 0.03 * k as f64);
            cr.arc(cx, cy, rk, a0, a1);
            let _ = cr.stroke();
        }
    }
    // Barrido con estela.
    let barrido = t * 1.9;
    let pasos = 48;
    for k in 0..pasos {
        let a1 = barrido - k as f64 * 0.028;
        let a0 = a1 - 0.032;
        let alfa = 0.30 * (1.0 - k as f64 / pasos as f64).powi(2);
        let c = if k < pasos / 3 { TURQUESA } else { MALVA };
        cr.move_to(cx, cy);
        cr.arc(cx, cy, r * 0.93, a0, a1);
        cr.close_path();
        rgba(cr, c, alfa);
        let _ = cr.fill();
    }
    cr.set_line_width(2.0);
    rgba(cr, TURQUESA, 0.85);
    cr.move_to(cx, cy);
    cr.line_to(cx + barrido.cos() * r * 0.93, cy + barrido.sin() * r * 0.93);
    let _ = cr.stroke();
    // Ondas que salen del centro.
    for k in 0..3 {
        let f = ((t * 0.55 + k as f64 / 3.0) % 1.0).clamp(0.0, 1.0);
        cr.set_line_width(1.5);
        rgba(cr, LAVANDA, 0.35 * (1.0 - f));
        cr.arc(cx, cy, r * (0.25 + 0.75 * f), 0.0, TAU);
        let _ = cr.stroke();
    }
    // Destellos: carpetas que van apareciendo (posiciones pseudoaleatorias estables).
    let n = (dirs as usize).min(36);
    for i in 0..n {
        let semilla = (i as u64).wrapping_mul(2654435761) ^ 0x9e37;
        let ang = (semilla % 6283) as f64 / 1000.0;
        let dist = r * (0.3 + ((semilla >> 13) % 600) as f64 / 1000.0);
        let mut dif = (barrido - ang).rem_euclid(TAU);
        if dif > PI {
            dif = TAU - dif;
        }
        let brillo = (1.0 - dif / 1.4).clamp(0.0, 1.0);
        let c = tono(i % PALETA.len());
        let (px, py) = (cx + ang.cos() * dist, cy + ang.sin() * dist);
        rgba(cr, c, 0.18 + 0.7 * brillo);
        cr.arc(px, py, 2.0 + 2.5 * brillo, 0.0, TAU);
        let _ = cr.fill();
    }
    // Centro de cristal con la cifra.
    let rc = r * 0.36;
    cr.arc(cx, cy, rc, 0.0, TAU);
    cr.set_source_rgba(0.10, 0.08, 0.16, 0.92);
    let _ = cr.fill_preserve();
    let g = cairo::LinearGradient::new(0.0, cy - rc, 0.0, cy + rc);
    g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.16);
    g.add_color_stop_rgba(0.5, 1.0, 1.0, 1.0, 0.02);
    let _ = cr.set_source(&g);
    let _ = cr.fill_preserve();
    rgba(cr, MALVA, 0.55 + 0.3 * lat);
    cr.set_line_width(1.5);
    let _ = cr.stroke();
    texto_centrado(cr, cx, cy - 14.0, G_TARTA, 20.0, false, true, MALVA, 0.95);
    texto_centrado(cr, cx, cy + 12.0, &tam(bytes), 15.0, true, false, TEXTO, 1.0);
}

fn dibujar_barra(v: &Vista, cr: &cairo::Context, w: f64, h: f64) {
    let t = ahora() - v.e.borrow().t_inicio;
    let pista = R::new(0.0, 0.0, w, h);
    ruta_redondeada(cr, pista, h / 2.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
    let _ = cr.fill();
    // Bloque que va y viene, con aceleración suave.
    let f = ease_in_out_cubic(((t * 0.62) % 2.0 - 1.0).abs());
    let largo = w * 0.32;
    let x = f * (w - largo);
    let g = cairo::LinearGradient::new(x, 0.0, x + largo, 0.0);
    g.add_color_stop_rgba(0.0, TURQUESA.0, TURQUESA.1, TURQUESA.2, 0.0);
    g.add_color_stop_rgba(0.3, TURQUESA.0, TURQUESA.1, TURQUESA.2, 0.95);
    g.add_color_stop_rgba(0.65, AZUL.0, AZUL.1, AZUL.2, 0.95);
    g.add_color_stop_rgba(1.0, MALVA.0, MALVA.1, MALVA.2, 0.0);
    ruta_redondeada(cr, R::new(x, 0.0, largo, h), h / 2.0);
    let _ = cr.set_source(&g);
    let _ = cr.fill();
}

// ══ Estilo ═══════════════════════════════════════════════════════════════════

pub const CSS: &str = r#"
/* ── Uso del disco ── */
.esp-vista { padding: 18px 22px 16px 22px; }
.esp-vista stack, .esp-vista scrolledwindow, .esp-vista viewport { background: none; }
.esp-icono { font-family: "MesloLGS NF", "FontAwesome"; font-weight: 400; }

/* Cabecera */
.esp-logo {
  font-size: 22px; min-width: 46px; min-height: 46px; border-radius: 15px; color: #1e1b2e;
  background-image: linear-gradient(135deg, @peach, @mauve 55%, @blue);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.55), 0 4px 18px rgba(203,166,247,0.45);
}
.esp-titulo { font-size: 20px; font-weight: 800; }
.esp-sub { color: @dim; font-size: 12px; font-weight: 500; }

button.esp-primario, button.esp-boton, button.esp-chip, button.esp-seg, button.esp-miga {
  background: none; border: 1px solid transparent; box-shadow: none; min-height: 0; text-shadow: none; outline: none;
}
button.esp-primario {
  padding: 10px 24px; border-radius: 15px;
  border-color: rgba(255,255,255,0.40);
  background-image: linear-gradient(135deg, @mauve, @blue 55%, @sky);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.65), inset 0 -2px 0 rgba(0,0,0,0.12), 0 6px 22px rgba(137,180,250,0.45);
  transition: transform 240ms cubic-bezier(0.34,1.56,0.64,1), box-shadow 220ms ease;
}
button.esp-primario label { color: #1e1b2e; font-size: 14px; font-weight: 800; }
button.esp-primario:hover { transform: scale(1.04); box-shadow: inset 0 1px 0 rgba(255,255,255,0.7), 0 8px 30px rgba(180,160,255,0.6); }
button.esp-primario:active { transform: scale(0.96); }
button.esp-primario:disabled { opacity: 0.5; }
button.esp-primario.esp-detener {
  background-image: linear-gradient(135deg, @red, @peach);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.6), 0 6px 22px rgba(243,139,168,0.45);
}

button.esp-boton {
  padding: 6px 10px; border-radius: 11px;
  border-color: rgba(255,255,255,0.12);
  background-color: rgba(255,255,255,0.06);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.14);
  transition: background-color 160ms ease, border-color 160ms ease, transform 200ms cubic-bezier(0.34,1.56,0.64,1);
}
button.esp-boton:hover { background-color: rgba(255,255,255,0.12); border-color: rgba(180,190,254,0.40); }
button.esp-boton:active { transform: scale(0.94); }
button.esp-boton:disabled { opacity: 0.35; }
button.esp-boton .esp-icono { color: @lavender; font-size: 13px; }

/* Tarjetas de objetivo */
.esp-chips { padding: 4px 2px 8px 2px; }
button.esp-chip {
  padding: 9px 16px 9px 14px; border-radius: 16px;
  border-color: rgba(255,255,255,0.14);
  background-color: rgba(255,255,255,0.05);
  background-image: linear-gradient(180deg, rgba(255,255,255,0.10), rgba(255,255,255,0.0) 60%);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.18), 0 3px 10px rgba(0,0,0,0.20);
  transition: all 220ms cubic-bezier(0.34,1.56,0.64,1);
}
button.esp-chip:hover { transform: translateY(-2px); border-color: rgba(180,190,254,0.45); background-color: rgba(255,255,255,0.10); box-shadow: inset 0 1px 0 rgba(255,255,255,0.22), 0 6px 16px rgba(137,180,250,0.22); }
button.esp-chip:active { transform: scale(0.96); }
button.esp-chip.esp-activo {
  border-color: rgba(203,166,247,0.80);
  background-color: rgba(203,166,247,0.18);
  background-image: linear-gradient(135deg, rgba(203,166,247,0.30), rgba(137,180,250,0.16));
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.35), 0 0 18px rgba(203,166,247,0.38);
}
button.esp-chip-elegir { border-style: dashed; border-color: rgba(180,190,254,0.35); }
.esp-chip-icono { font-size: 19px; min-width: 26px; }
.esp-chip-nombre { font-size: 12.5px; font-weight: 800; }
.esp-chip-dim { font-size: 10.5px; color: @dim; font-weight: 500; }
progressbar.esp-chip-uso { margin-top: 4px; min-width: 128px; }
progressbar.esp-chip-uso trough { min-height: 4px; border-radius: 99px; background-color: rgba(255,255,255,0.10); border: none; box-shadow: none; }
progressbar.esp-chip-uso progress { min-height: 4px; min-width: 0; margin: 0; border-radius: 99px; border: none; background-image: linear-gradient(90deg, @teal, @blue); }
progressbar.esp-chip-uso.lleno progress { background-image: linear-gradient(90deg, @peach, @red); }

/* Inicio */
.esp-globo {
  font-size: 44px; min-width: 104px; min-height: 104px; border-radius: 99px; color: #1e1b2e; margin-bottom: 8px;
  background-image: radial-gradient(circle at 35% 28%, #ffffff, @mauve 42%, @blue 80%);
  box-shadow: inset 0 2px 0 rgba(255,255,255,0.6), 0 0 0 10px rgba(203,166,247,0.08), 0 0 0 22px rgba(203,166,247,0.04), 0 10px 40px rgba(180,160,255,0.45);
}
.esp-inicio-titulo { font-size: 22px; font-weight: 800; }
.esp-inicio-sub { color: @dim; font-size: 13px; font-weight: 500; }
.esp-consejos { margin-top: 14px; }
.esp-consejo { font-size: 11px; color: @dim; font-weight: 600; }
.esp-consejo-ico { color: @teal; font-size: 12px; }
.esp-aviso {
  padding: 10px 14px; border-radius: 14px; margin-top: 8px;
  border: 1px solid rgba(243,139,168,0.40);
  background-color: rgba(243,139,168,0.10);
}
.esp-aviso label { font-size: 12px; font-weight: 500; }
.esp-aviso-icono { color: @red; font-size: 15px; }

/* Análisis en marcha */
.esp-an-titulo { font-size: 17px; font-weight: 800; }
.esp-an-ruta { font-size: 11px; color: @dim; margin-top: 4px; }

/* Cifras */
.esp-cifra {
  padding: 9px 14px; border-radius: 15px;
  border: 1px solid @glass_edge;
  background-color: @glass_bg;
  background-image: linear-gradient(180deg, @glass_hi 0%, @glass_lo 45%, rgba(255,255,255,0.0) 60%, rgba(255,255,255,0.03) 100%);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.24), inset 0 -1px 0 rgba(0,0,0,0.20), 0 6px 18px rgba(0,0,0,0.26);
}
.esp-cifra-titulo { font-size: 10.5px; color: @dim; font-weight: 600; }
.esp-cifra-icono { font-size: 11px; }
.esp-cifra-num { font-size: 21px; font-weight: 800; }
.esp-k-malva .esp-cifra-num, .esp-k-malva .esp-cifra-icono { color: @mauve; text-shadow: 0 0 14px rgba(203,166,247,0.45); }
.esp-k-azul .esp-cifra-num, .esp-k-azul .esp-cifra-icono { color: @blue; text-shadow: 0 0 14px rgba(137,180,250,0.45); }
.esp-k-turquesa .esp-cifra-num, .esp-k-turquesa .esp-cifra-icono { color: @teal; text-shadow: 0 0 14px rgba(148,226,213,0.45); }
.esp-k-melocoton .esp-cifra-num, .esp-k-melocoton .esp-cifra-icono { color: @peach; text-shadow: 0 0 14px rgba(250,179,135,0.45); }
.esp-notas { font-size: 11px; color: @dim; font-weight: 500; padding: 2px 4px; }

/* Migas y mapa */
.esp-barra-migas { min-height: 34px; }
button.esp-miga { padding: 4px 9px; border-radius: 10px; color: @dim; transition: background-color 160ms ease, color 160ms ease; }
button.esp-miga label { color: inherit; font-weight: 600; }
button.esp-miga:hover { background-color: rgba(255,255,255,0.08); color: @text; }
button.esp-miga.esp-miga-actual { color: @text; background-color: rgba(203,166,247,0.16); box-shadow: inset 0 0 0 1px rgba(203,166,247,0.35); }
button.esp-miga.esp-miga-actual label { font-weight: 800; }
.esp-miga-ico { color: @mauve; font-size: 12px; }
.esp-miga-sep { color: rgba(230,227,245,0.30); font-size: 11px; }
.esp-nota { font-size: 11.5px; color: @dim; font-weight: 600; margin: 0 6px; }
.esp-marco-mapa, .esp-tarjeta {
  border-radius: 20px;
  border: 1px solid @glass_edge;
  background-color: @glass_bg;
  background-image: linear-gradient(180deg, @glass_hi 0%, @glass_lo 30%, rgba(255,255,255,0.0) 50%, rgba(255,255,255,0.03) 100%);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.26), inset 0 -1px 0 rgba(0,0,0,0.20), 0 8px 24px rgba(0,0,0,0.32);
}
.esp-mapa { border-radius: 20px; }
.esp-mapa:focus-visible { outline: none; }
.esp-leyenda { font-size: 10.5px; color: rgba(230,227,245,0.38); margin-left: 6px; }

/* Columna lateral */
.esp-segmento {
  padding: 3px; border-radius: 13px;
  background-color: rgba(0,0,0,0.20);
  border: 1px solid rgba(255,255,255,0.10);
  box-shadow: inset 0 1px 3px rgba(0,0,0,0.35);
}
button.esp-seg { padding: 6px 10px; border-radius: 10px; color: @dim; transition: all 220ms cubic-bezier(0.34,1.56,0.64,1); }
button.esp-seg label { color: inherit; font-weight: 700; }
button.esp-seg:hover { background-color: rgba(255,255,255,0.07); color: @text; }
button.esp-seg:checked {
  color: #1e1b2e;
  background-image: linear-gradient(135deg, rgba(203,166,247,0.95), rgba(180,190,254,0.88));
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.55), 0 2px 10px rgba(180,160,255,0.45);
}
list.esp-lista { background: none; padding: 6px; }
list.esp-lista > row { background: none; border-radius: 12px; padding: 0; margin: 1px 0; outline: none; transition: background-color 160ms ease; }
list.esp-lista > row:hover { background-color: rgba(255,255,255,0.06); }
list.esp-lista > row:focus-visible { box-shadow: inset 0 0 0 1px rgba(180,190,254,0.35); }
.esp-fila { padding: 7px 10px; }
.esp-fila-ico { font-size: 14px; min-width: 22px; }
.esp-fila-nombre { font-weight: 700; font-size: 12px; }
.esp-fila-tam { font-weight: 800; font-size: 12px; color: @text; }
.esp-fila-dim { color: @dim; font-size: 10.5px; font-weight: 500; }
.esp-fila-nota { padding: 8px 12px; }
progressbar.esp-barra trough { min-height: 3px; border-radius: 99px; background-color: rgba(255,255,255,0.06); border: none; box-shadow: none; }
progressbar.esp-barra progress { min-height: 3px; min-width: 0; margin: 0; border-radius: 99px; border: none; }

.esp-c0 { color: #cba6f7; } .esp-c1 { color: #89b4fa; } .esp-c2 { color: #94e2d5; } .esp-c3 { color: #fab387; }
.esp-c4 { color: #a6e3a1; } .esp-c5 { color: #f9e2af; } .esp-c6 { color: #89dceb; } .esp-c7 { color: #f38ba8; }
.esp-c8 { color: #b4befe; } .esp-c9 { color: #f5c2e7; } .esp-c10 { color: #a8a3c2; }
progressbar.esp-t0 progress { background-color: #cba6f7; box-shadow: 0 0 6px rgba(203,166,247,0.6); }
progressbar.esp-t1 progress { background-color: #89b4fa; box-shadow: 0 0 6px rgba(137,180,250,0.6); }
progressbar.esp-t2 progress { background-color: #94e2d5; box-shadow: 0 0 6px rgba(148,226,213,0.6); }
progressbar.esp-t3 progress { background-color: #fab387; box-shadow: 0 0 6px rgba(250,179,135,0.6); }
progressbar.esp-t4 progress { background-color: #a6e3a1; box-shadow: 0 0 6px rgba(166,227,161,0.6); }
progressbar.esp-t5 progress { background-color: #f9e2af; box-shadow: 0 0 6px rgba(249,226,175,0.6); }
progressbar.esp-t6 progress { background-color: #89dceb; box-shadow: 0 0 6px rgba(137,220,235,0.6); }
progressbar.esp-t7 progress { background-color: #f38ba8; box-shadow: 0 0 6px rgba(243,139,168,0.6); }
progressbar.esp-t8 progress { background-color: #b4befe; box-shadow: 0 0 6px rgba(180,190,254,0.6); }
progressbar.esp-t9 progress { background-color: #f5c2e7; box-shadow: 0 0 6px rgba(245,194,231,0.6); }
progressbar.esp-t10 progress { background-color: rgba(168,163,194,0.75); }
"#;

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn miles_con_puntos() {
        assert_eq!(miles(0), "0");
        assert_eq!(miles(999), "999");
        assert_eq!(miles(1000), "1.000");
        assert_eq!(miles(1234567), "1.234.567");
    }

    #[test]
    fn volumenes_sin_sistemas_virtuales() {
        let datos = "\
22 1 0:21 / /proc rw,nosuid - proc proc rw
26 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
27 26 0:5 / /dev rw - devtmpfs udev rw
30 26 259:1 / /boot/efi rw - vfat /dev/nvme0n1p1 rw
31 26 7:0 / /snap/core/1 ro - squashfs /dev/loop0 ro
32 26 0:30 / /run/user/1000 rw - tmpfs tmpfs rw
33 26 8:17 / /media/yo/Mi\\040Disco rw - exfat /dev/sdb1 rw
34 26 0:50 / /mnt/nas rw - cifs //nas/datos rw
";
        let v = volumenes_de(datos);
        let rutas: Vec<&str> = v.iter().map(|x| x.ruta.to_str().unwrap()).collect();
        assert_eq!(rutas, vec!["/", "/boot/efi", "/media/yo/Mi Disco", "/mnt/nas"]);
        assert_eq!(v[0].nombre, "Sistema");
        assert_eq!(v[2].nombre, "Mi Disco");
        assert_eq!(v[3].glifo, G_NUBE);
    }

    #[test]
    fn rectangulos_mapeados() {
        let de = R::new(10.0, 10.0, 20.0, 10.0);
        let a = R::new(0.0, 0.0, 200.0, 100.0);
        assert_eq!(de.mapear(de, a), a);
        let dentro = R::new(20.0, 15.0, 5.0, 5.0).mapear(de, a);
        assert_eq!(dentro, R::new(100.0, 50.0, 50.0, 50.0));
    }

    #[test]
    fn extensiones_como_el_analisis() {
        assert_eq!(extension("foto.JPG"), "jpg");
        assert_eq!(extension(".bashrc"), uso::NO_EXTENSION);
        assert_eq!(extension("LEEME"), uso::NO_EXTENSION);
    }
}
