//! Iconos de carpeta vectoriales renderizados con Cairo y cacheados en memoria.
//!
//! Permite elegir la forma de las carpetas en Personalizar: Sistema (Papirus),
//! Clásica, Cristal, Moderna, Angular o Redondeada, manteniendo emblemas para
//! las carpetas especiales (`Descargas`, `Documentos`, `Música`, etc.) y el
//! color de etiquetas o del tema adaptado al fondo.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use gtk::prelude::*;
use gtk::{cairo, gdk, glib};

use crate::config::FormaCarpeta;

pub const TODAS: &[FormaCarpeta] = &[
    FormaCarpeta::Tema,
    FormaCarpeta::Clasica,
    FormaCarpeta::Cristal,
    FormaCarpeta::Moderna,
    FormaCarpeta::Esquinas,
    FormaCarpeta::Bento,
];

impl FormaCarpeta {
    pub fn nombre(self) -> &'static str {
        match self {
            FormaCarpeta::Tema => "Sistema",
            FormaCarpeta::Clasica => "Clásica",
            FormaCarpeta::Cristal => "Cristal",
            FormaCarpeta::Moderna => "Moderna",
            FormaCarpeta::Esquinas => "Angular",
            FormaCarpeta::Bento => "Redondeada",
        }
    }

    pub fn desc(self) -> &'static str {
        match self {
            FormaCarpeta::Tema => "Iconos del sistema",
            FormaCarpeta::Clasica => "Pestaña y papel suave",
            FormaCarpeta::Cristal => "Vidrio esmerilado",
            FormaCarpeta::Moderna => "Limpia de doble tono",
            FormaCarpeta::Esquinas => "Bordes biselados",
            FormaCarpeta::Bento => "Silueta muy suave",
        }
    }
}

const MAX_CACHE: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ClaveCache {
    forma: FormaCarpeta,
    tipo: &'static str,
    px: i32,
    color: String,
}

struct CacheCarpetas {
    mapa: HashMap<ClaveCache, gdk::Texture>,
    orden: VecDeque<ClaveCache>,
}

impl CacheCarpetas {
    fn new() -> Self {
        Self { mapa: HashMap::new(), orden: VecDeque::new() }
    }

    fn obtener(&mut self, clave: &ClaveCache) -> Option<gdk::Texture> {
        self.mapa.get(clave).cloned()
    }

    fn insertar(&mut self, clave: ClaveCache, tex: gdk::Texture) {
        if self.mapa.contains_key(&clave) {
            self.mapa.insert(clave, tex);
            return;
        }
        while self.orden.len() >= MAX_CACHE {
            if let Some(vieja) = self.orden.pop_front() {
                self.mapa.remove(&vieja);
            }
        }
        self.orden.push_back(clave.clone());
        self.mapa.insert(clave, tex);
    }

    fn limpiar(&mut self) {
        self.mapa.clear();
        self.orden.clear();
    }
}

thread_local! {
    static CACHE: RefCell<CacheCarpetas> = RefCell::new(CacheCarpetas::new());
}

pub fn limpiar_cache() {
    CACHE.with_borrow_mut(|c| c.limpiar());
}

/// Textura vectorial de una carpeta según `forma`, `tipo` (`archivos::icono_carpeta`),
/// tamaño lógico `tam`, factor de `escala` y `color_hex` opcional (etiqueta).
/// Devuelve `None` si `forma == FormaCarpeta::Tema`.
pub fn textura(forma: FormaCarpeta, tipo: &'static str, tam: i32, escala: i32, color_hex: Option<&str>) -> Option<gdk::Texture> {
    if forma == FormaCarpeta::Tema {
        return None;
    }
    let px = (tam * escala).max(16);
    let color = color_hex
        .map(String::from)
        .or_else(crate::personalizar::color_acento_hex)
        .unwrap_or_else(|| "#89b4fa".to_string());
    let clave = ClaveCache { forma, tipo, px, color: color.clone() };
    if let Some(t) = CACHE.with_borrow_mut(|c| c.obtener(&clave)) {
        return Some(t);
    }
    let tex = renderizar(forma, tipo, px, &color)?;
    CACHE.with_borrow_mut(|c| c.insertar(clave, tex.clone()));
    Some(tex)
}

/// Widget de previsualización de la forma de carpeta para Ajustes → Personalizar.
pub fn previsualizar(forma: FormaCarpeta, tam: i32) -> gtk::Image {
    let img = gtk::Image::new();
    img.set_pixel_size(tam);
    if forma == FormaCarpeta::Tema {
        img.set_icon_name(Some("folder"));
    } else if let Some(t) = textura(forma, "folder", tam, 1, None) {
        img.set_paintable(Some(&t));
    }
    img
}

// ── Color helpers ──────────────────────────────────────────────────

fn parsear_rgb(hex: &str) -> (f64, f64, f64) {
    let c = gdk::RGBA::parse(hex).unwrap_or(gdk::RGBA::new(0.537, 0.706, 0.980, 1.0));
    (c.red() as f64, c.green() as f64, c.blue() as f64)
}

fn mezclar(a: (f64, f64, f64), b: (f64, f64, f64), t: f64) -> (f64, f64, f64) {
    let t = t.clamp(0.0, 1.0);
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

fn aclarar(c: (f64, f64, f64), t: f64) -> (f64, f64, f64) {
    mezclar(c, (1.0, 1.0, 1.0), t)
}

fn oscurecer(c: (f64, f64, f64), t: f64) -> (f64, f64, f64) {
    mezclar(c, (0.04, 0.03, 0.08), t)
}

// ── Renderizado Cairo (coordenadas 64×64) ──────────────────────────

fn renderizar(forma: FormaCarpeta, tipo: &'static str, px: i32, color_hex: &str) -> Option<gdk::Texture> {
    let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, px, px).ok()?;
    {
        let cr = cairo::Context::new(&surf).ok()?;
        let s = px as f64 / 64.0;
        cr.scale(s, s);
        let base = parsear_rgb(color_hex);

        match forma {
            FormaCarpeta::Tema => return None,
            FormaCarpeta::Clasica => dibujar_clasica(&cr, base),
            FormaCarpeta::Cristal => dibujar_cristal(&cr, base),
            FormaCarpeta::Moderna => dibujar_moderna(&cr, base),
            FormaCarpeta::Esquinas => dibujar_angular(&cr, base),
            FormaCarpeta::Bento => dibujar_bento(&cr, base),
        }

        dibujar_emblema(&cr, tipo, forma, base);
    }
    surf.flush();
    let stride = surf.stride() as usize;
    let datos = surf.data().ok()?.to_vec();
    Some(
        gdk::MemoryTexture::new(
            px,
            px,
            gdk::MemoryFormat::B8g8r8a8Premultiplied,
            &glib::Bytes::from_owned(datos),
            stride,
        )
        .upcast(),
    )
}

fn path_rect_redondo(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    crate::vistarapida::rect_redondo(cr, x, y, w, h, r);
}

fn dibujar_clasica(cr: &cairo::Context, base: (f64, f64, f64)) {
    let atras = oscurecer(base, 0.28);
    let claro = aclarar(base, 0.16);
    let medio = oscurecer(base, 0.06);

    // Solapa trasera con pestaña
    cr.new_sub_path();
    cr.move_to(6.0, 16.0);
    cr.arc(10.0, 16.0, 4.0, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.line_to(25.0, 12.0);
    cr.curve_to(28.0, 12.0, 29.0, 16.0, 32.0, 16.0);
    cr.line_to(54.0, 16.0);
    cr.arc(54.0, 20.0, 4.0, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.line_to(58.0, 48.0);
    cr.arc(54.0, 48.0, 4.0, 0.0, std::f64::consts::FRAC_PI_2);
    cr.line_to(10.0, 52.0);
    cr.arc(10.0, 48.0, 4.0, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.close_path();
    cr.set_source_rgba(atras.0, atras.1, atras.2, 1.0);
    let _ = cr.fill();

    // Hoja blanca asomando
    path_rect_redondo(cr, 10.0, 18.0, 44.0, 10.0, 2.5);
    cr.set_source_rgba(0.95, 0.96, 0.99, 0.88);
    let _ = cr.fill();

    // Cuerpo principal
    path_rect_redondo(cr, 6.0, 21.0, 52.0, 32.0, 5.0);
    let grad = cairo::LinearGradient::new(0.0, 21.0, 0.0, 53.0);
    grad.add_color_stop_rgba(0.0, claro.0, claro.1, claro.2, 1.0);
    grad.add_color_stop_rgba(1.0, medio.0, medio.1, medio.2, 1.0);
    let _ = cr.set_source(&grad);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.25);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

fn dibujar_cristal(cr: &cairo::Context, base: (f64, f64, f64)) {
    let tras = oscurecer(base, 0.18);
    let brillante = aclarar(base, 0.42);

    // Solapa trasera translúcida
    cr.new_sub_path();
    cr.move_to(7.0, 16.0);
    cr.arc(12.0, 16.0, 5.0, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.line_to(25.0, 11.0);
    cr.curve_to(28.5, 11.0, 30.0, 15.5, 34.0, 15.5);
    cr.line_to(52.0, 15.5);
    cr.arc(52.0, 20.5, 5.0, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.line_to(57.0, 47.0);
    cr.arc(52.0, 47.0, 5.0, 0.0, std::f64::consts::FRAC_PI_2);
    cr.line_to(12.0, 52.0);
    cr.arc(12.0, 47.0, 5.0, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.close_path();
    cr.set_source_rgba(tras.0, tras.1, tras.2, 0.55);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.24);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Panel delantero de cristal con reflejo diagonal
    path_rect_redondo(cr, 6.0, 19.5, 52.0, 33.5, 7.0);
    let grad = cairo::LinearGradient::new(6.0, 19.5, 58.0, 53.0);
    grad.add_color_stop_rgba(0.0, brillante.0, brillante.1, brillante.2, 0.72);
    grad.add_color_stop_rgba(0.45, base.0, base.1, base.2, 0.48);
    grad.add_color_stop_rgba(1.0, tras.0, tras.1, tras.2, 0.62);
    let _ = cr.set_source(&grad);
    let _ = cr.fill_preserve();

    // Brillo especular superior
    let brillo = cairo::LinearGradient::new(0.0, 20.0, 0.0, 36.0);
    brillo.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.42);
    brillo.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    let _ = cr.set_source(&brillo);
    let _ = cr.fill_preserve();

    cr.set_source_rgba(1.0, 1.0, 1.0, 0.55);
    cr.set_line_width(1.2);
    let _ = cr.stroke();
}

fn dibujar_moderna(cr: &cairo::Context, base: (f64, f64, f64)) {
    let oscuro = oscurecer(base, 0.38);
    let cuerpo = oscurecer(base, 0.14);
    let banda = aclarar(base, 0.25);

    // Base completa uniforme con pestaña integrada
    cr.new_sub_path();
    cr.move_to(6.0, 18.0);
    cr.arc(11.0, 18.0, 5.0, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.line_to(26.0, 13.0);
    cr.line_to(31.0, 18.0);
    cr.line_to(53.0, 18.0);
    cr.arc(53.0, 23.0, 5.0, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.line_to(58.0, 48.0);
    cr.arc(53.0, 48.0, 5.0, 0.0, std::f64::consts::FRAC_PI_2);
    cr.line_to(11.0, 53.0);
    cr.arc(11.0, 48.0, 5.0, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.close_path();
    cr.set_source_rgba(oscuro.0, oscuro.1, oscuro.2, 1.0);
    let _ = cr.fill();

    // Tarjeta frontal limpia
    path_rect_redondo(cr, 6.0, 22.0, 52.0, 31.0, 5.5);
    let grad = cairo::LinearGradient::new(0.0, 22.0, 0.0, 53.0);
    grad.add_color_stop_rgba(0.0, base.0, base.1, base.2, 1.0);
    grad.add_color_stop_rgba(1.0, cuerpo.0, cuerpo.1, cuerpo.2, 1.0);
    let _ = cr.set_source(&grad);
    let _ = cr.fill();

    // Banda superior de acento
    path_rect_redondo(cr, 11.0, 25.0, 18.0, 2.8, 1.4);
    cr.set_source_rgba(banda.0, banda.1, banda.2, 0.90);
    let _ = cr.fill();
}

fn dibujar_angular(cr: &cairo::Context, base: (f64, f64, f64)) {
    let atras = oscurecer(base, 0.34);
    let frente = base;
    let borde = aclarar(base, 0.45);

    // Solapa trasera biselada
    cr.move_to(10.0, 12.0);
    cr.line_to(26.0, 12.0);
    cr.line_to(32.0, 18.0);
    cr.line_to(54.0, 18.0);
    cr.line_to(58.0, 22.0);
    cr.line_to(58.0, 49.0);
    cr.line_to(53.0, 54.0);
    cr.line_to(6.0, 54.0);
    cr.line_to(6.0, 16.0);
    cr.close_path();
    cr.set_source_rgba(atras.0, atras.1, atras.2, 1.0);
    let _ = cr.fill();

    // Cara frontal con esquinas cortadas a 45º
    cr.move_to(6.0, 24.0);
    cr.line_to(10.0, 20.0);
    cr.line_to(54.0, 20.0);
    cr.line_to(58.0, 24.0);
    cr.line_to(58.0, 49.0);
    cr.line_to(53.0, 54.0);
    cr.line_to(11.0, 54.0);
    cr.line_to(6.0, 49.0);
    cr.close_path();
    let grad = cairo::LinearGradient::new(6.0, 20.0, 58.0, 54.0);
    grad.add_color_stop_rgba(0.0, aclarar(frente, 0.14).0, aclarar(frente, 0.14).1, aclarar(frente, 0.14).2, 1.0);
    grad.add_color_stop_rgba(1.0, oscurecer(frente, 0.14).0, oscurecer(frente, 0.14).1, oscurecer(frente, 0.14).2, 1.0);
    let _ = cr.set_source(&grad);
    let _ = cr.fill_preserve();

    cr.set_source_rgba(borde.0, borde.1, borde.2, 0.60);
    cr.set_line_width(1.2);
    let _ = cr.stroke();
}

fn dibujar_bento(cr: &cairo::Context, base: (f64, f64, f64)) {
    let claro = aclarar(base, 0.20);
    let oscuro = oscurecer(base, 0.15);

    // Pestaña en píldora flotante detrás
    path_rect_redondo(cr, 10.0, 11.5, 22.0, 11.0, 5.5);
    let p = oscurecer(base, 0.25);
    cr.set_source_rgba(p.0, p.1, p.2, 0.95);
    let _ = cr.fill();

    // Cuerpo tipo squircle muy redondeado
    path_rect_redondo(cr, 6.0, 17.0, 52.0, 36.5, 13.0);
    let grad = cairo::LinearGradient::new(0.0, 17.0, 0.0, 53.5);
    grad.add_color_stop_rgba(0.0, claro.0, claro.1, claro.2, 1.0);
    grad.add_color_stop_rgba(1.0, oscuro.0, oscuro.1, oscuro.2, 1.0);
    let _ = cr.set_source(&grad);
    let _ = cr.fill_preserve();

    // Brillo interior suave
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.30);
    cr.set_line_width(1.1);
    let _ = cr.stroke();
}

// ── Emblemas para carpetas especiales ──────────────────────────────

fn dibujar_emblema(cr: &cairo::Context, tipo: &'static str, forma: FormaCarpeta, base: (f64, f64, f64)) {
    if tipo == "folder" {
        return;
    }
    let tinta = match forma {
        FormaCarpeta::Cristal => (1.0, 1.0, 1.0, 0.92),
        _ => {
            let lum = 0.299 * base.0 + 0.587 * base.1 + 0.114 * base.2;
            if lum > 0.62 { (0.09, 0.08, 0.15, 0.78) } else { (1.0, 1.0, 1.0, 0.88) }
        }
    };
    cr.save().ok();
    cr.translate(32.0, 37.0);
    cr.set_source_rgba(tinta.0, tinta.1, tinta.2, tinta.3);
    cr.set_line_width(2.2);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);

    match tipo {
        "user-home" => {
            cr.move_to(-8.5, -1.0);
            cr.line_to(0.0, -8.0);
            cr.line_to(8.5, -1.0);
            let _ = cr.stroke();
            cr.move_to(-6.0, -2.5);
            cr.line_to(-6.0, 7.0);
            cr.line_to(6.0, 7.0);
            cr.line_to(6.0, -2.5);
            let _ = cr.stroke();
        }
        "folder-download" => {
            cr.move_to(0.0, -7.5);
            cr.line_to(0.0, 4.0);
            let _ = cr.stroke();
            cr.move_to(-4.8, 0.0);
            cr.line_to(0.0, 5.0);
            cr.line_to(4.8, 0.0);
            let _ = cr.stroke();
            cr.move_to(-6.5, 7.5);
            cr.line_to(6.5, 7.5);
            let _ = cr.stroke();
        }
        "folder-documents" => {
            path_rect_redondo(cr, -6.5, -7.5, 13.0, 15.0, 2.0);
            let _ = cr.stroke();
            cr.move_to(-3.5, -3.0);
            cr.line_to(3.5, -3.0);
            cr.move_to(-3.5, 0.5);
            cr.line_to(3.5, 0.5);
            cr.move_to(-3.5, 4.0);
            cr.line_to(1.5, 4.0);
            let _ = cr.stroke();
        }
        "folder-pictures" => {
            path_rect_redondo(cr, -8.0, -6.5, 16.0, 13.0, 2.0);
            let _ = cr.stroke();
            cr.arc(-3.5, -2.2, 1.5, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.move_to(-6.0, 4.5);
            cr.line_to(-1.5, 0.0);
            cr.line_to(1.5, 3.0);
            cr.line_to(4.0, 0.8);
            cr.line_to(6.5, 4.5);
            let _ = cr.stroke();
        }
        "folder-music" => {
            cr.arc(-3.5, 4.5, 2.4, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.arc(4.5, 3.0, 2.4, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.move_to(-1.2, 4.5);
            cr.line_to(-1.2, -5.5);
            cr.line_to(6.8, -7.0);
            cr.line_to(6.8, 3.0);
            let _ = cr.stroke();
        }
        "folder-videos" => {
            path_rect_redondo(cr, -8.0, -6.5, 16.0, 13.0, 2.5);
            let _ = cr.stroke();
            cr.move_to(-2.0, -3.5);
            cr.line_to(4.5, 0.0);
            cr.line_to(-2.0, 3.5);
            cr.close_path();
            let _ = cr.fill();
        }
        "user-desktop" => {
            path_rect_redondo(cr, -8.5, -7.0, 17.0, 11.5, 2.0);
            let _ = cr.stroke();
            cr.move_to(0.0, 4.5);
            cr.line_to(0.0, 7.5);
            cr.move_to(-4.5, 7.5);
            cr.line_to(4.5, 7.5);
            let _ = cr.stroke();
        }
        "folder-publicshare" => {
            cr.arc(0.0, 0.0, 7.5, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
            cr.move_to(-7.5, 0.0);
            cr.line_to(7.5, 0.0);
            cr.move_to(0.0, -7.5);
            cr.curve_to(3.8, -3.5, 3.8, 3.5, 0.0, 7.5);
            cr.move_to(0.0, -7.5);
            cr.curve_to(-3.8, -3.5, -3.8, 3.5, 0.0, 7.5);
            let _ = cr.stroke();
        }
        "folder-templates" => {
            cr.move_to(-6.5, 6.5);
            cr.line_to(-6.5, -6.5);
            cr.line_to(6.5, 6.5);
            cr.close_path();
            let _ = cr.stroke();
        }
        "folder-development" => {
            cr.move_to(-4.0, -4.0);
            cr.line_to(-8.0, 0.0);
            cr.line_to(-4.0, 4.0);
            cr.move_to(4.0, -4.0);
            cr.line_to(8.0, 0.0);
            cr.line_to(4.0, 4.0);
            cr.move_to(1.5, -5.0);
            cr.line_to(-1.5, 5.0);
            let _ = cr.stroke();
        }
        "folder-locked" => {
            path_rect_redondo(cr, -6.0, -1.5, 12.0, 9.0, 2.0);
            let _ = cr.stroke();
            cr.arc(0.0, -3.0, 3.5, std::f64::consts::PI, std::f64::consts::TAU);
            let _ = cr.stroke();
        }
        "drive-harddisk" => {
            path_rect_redondo(cr, -7.5, -6.5, 15.0, 13.0, 2.5);
            let _ = cr.stroke();
            cr.move_to(-7.5, 2.0);
            cr.line_to(7.5, 2.0);
            let _ = cr.stroke();
            cr.arc(4.0, 4.3, 1.1, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
        _ => {}
    }
    cr.restore().ok();
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn serializa_forma_carpeta() {
        let mut a = crate::config::Ajustes::default();
        assert_eq!(a.forma_carpeta, FormaCarpeta::Tema);
        a.forma_carpeta = FormaCarpeta::Cristal;
        let toml_txt = toml::to_string(&a).unwrap();
        assert!(toml_txt.contains("cristal"), "{toml_txt}");
        let leido: crate::config::Ajustes = toml::from_str(&toml_txt).unwrap();
        assert_eq!(leido.forma_carpeta, FormaCarpeta::Cristal);

        // Retrocompatibilidad: ajustes antiguos sin forma_carpeta cargan Tema.
        let viejo: crate::config::Ajustes = toml::from_str("adaptar_fondo = true\n").unwrap();
        assert_eq!(viejo.forma_carpeta, FormaCarpeta::Tema);
    }

    #[test]
    fn renderiza_todas_las_formas() {
        assert!(textura(FormaCarpeta::Tema, "folder", 22, 1, None).is_none());
        for &forma in TODAS.iter().filter(|&&f| f != FormaCarpeta::Tema) {
            for tam in [22, 64] {
                let t = textura(forma, "folder", tam, 1, None).expect("textura base");
                assert_eq!(t.width(), tam);
                assert_eq!(t.height(), tam);
                let teq = textura(forma, "folder-download", tam, 1, Some("#f38ba8")).expect("textura etiqueta");
                assert_eq!(teq.width(), tam);
                assert_eq!(teq.height(), tam);
            }
        }
    }
}
