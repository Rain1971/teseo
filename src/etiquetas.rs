//! Etiquetas de colores para carpetas y archivos.
//!
//! Se guardan en `~/.config/teseo/etiquetas.toml`: la lista de etiquetas
//! (nombre y color propio) y, por cada ruta, las etiquetas que lleva.

use std::cell::RefCell;
use std::collections::BTreeMap;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Etiqueta {
    pub nombre: String,
    /// "#rrggbb"
    pub color: String,
}

#[derive(Serialize, Deserialize, Default)]
struct Archivo {
    #[serde(default, rename = "etiqueta")]
    etiquetas: Vec<Etiqueta>,
    #[serde(default)]
    asignadas: BTreeMap<String, Vec<String>>,
}

thread_local! {
    static DATOS: RefCell<Archivo> = RefCell::new(cargar());
    static OYENTES: RefCell<Vec<Box<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

fn ruta() -> std::path::PathBuf {
    crate::config::dir().join("etiquetas.toml")
}

fn cargar() -> Archivo {
    let a: Option<Archivo> = std::fs::read_to_string(ruta()).ok().and_then(|t| toml::from_str(&t).ok());
    a.unwrap_or_else(|| Archivo {
        etiquetas: vec![
            Etiqueta { nombre: "Importante".into(), color: "#f38ba8".into() },
            Etiqueta { nombre: "Trabajo".into(), color: "#89b4fa".into() },
            Etiqueta { nombre: "Personal".into(), color: "#a6e3a1".into() },
            Etiqueta { nombre: "Proyecto".into(), color: "#cba6f7".into() },
            Etiqueta { nombre: "Pendiente".into(), color: "#f9e2af".into() },
        ],
        asignadas: BTreeMap::new(),
    })
}

fn guardar() {
    DATOS.with_borrow(|d| {
        if let Ok(t) = toml::to_string_pretty(d) {
            crate::config::escribir_privado(&ruta(), &t);
        }
    });
    OYENTES.with_borrow(|o| o.iter().for_each(|f| f()));
}

/// Avisa cuando cambian las etiquetas (para repintar).
pub fn al_cambiar(f: impl Fn() + 'static) {
    OYENTES.with_borrow_mut(|o| o.push(Box::new(f)));
}

pub fn todas() -> Vec<Etiqueta> {
    DATOS.with_borrow(|d| d.etiquetas.clone())
}

/// Etiquetas (con color) de una ruta.
pub fn de(ruta: &str) -> Vec<Etiqueta> {
    DATOS.with_borrow(|d| {
        let Some(n) = d.asignadas.get(ruta) else { return Vec::new() };
        d.etiquetas.iter().filter(|e| n.contains(&e.nombre)).cloned().collect()
    })
}

pub fn tiene(ruta: &str, nombre: &str) -> bool {
    DATOS.with_borrow(|d| d.asignadas.get(ruta).is_some_and(|v| v.iter().any(|n| n == nombre)))
}

/// Pone o quita una etiqueta a varias rutas a la vez.
pub fn alternar(rutas: &[String], nombre: &str) {
    DATOS.with_borrow_mut(|d| {
        let todas_la_tienen = rutas.iter().all(|r| d.asignadas.get(r).is_some_and(|v| v.iter().any(|n| n == nombre)));
        for r in rutas {
            let v = d.asignadas.entry(r.clone()).or_default();
            if todas_la_tienen {
                v.retain(|n| n != nombre);
            } else if !v.iter().any(|n| n == nombre) {
                v.push(nombre.to_string());
            }
        }
        d.asignadas.retain(|_, v| !v.is_empty());
    });
    guardar();
}

pub fn quitar_todas(rutas: &[String]) {
    DATOS.with_borrow_mut(|d| {
        for r in rutas {
            d.asignadas.remove(r);
        }
    });
    guardar();
}

/// Rutas que llevan una etiqueta.
pub fn rutas_con(nombre: &str) -> Vec<String> {
    DATOS.with_borrow(|d| d.asignadas.iter().filter(|(_, v)| v.iter().any(|n| n == nombre)).map(|(r, _)| r.clone()).collect())
}

pub fn crear(nombre: &str, color: &str) {
    let nombre = nombre.trim();
    if nombre.is_empty() {
        return;
    }
    DATOS.with_borrow_mut(|d| {
        if let Some(e) = d.etiquetas.iter_mut().find(|e| e.nombre == nombre) {
            e.color = color.into();
        } else {
            d.etiquetas.push(Etiqueta { nombre: nombre.into(), color: color.into() });
        }
    });
    guardar();
}

pub fn cambiar_color(nombre: &str, color: &str) {
    DATOS.with_borrow_mut(|d| {
        if let Some(e) = d.etiquetas.iter_mut().find(|e| e.nombre == nombre) {
            e.color = color.into();
        }
    });
    guardar();
}

pub fn eliminar(nombre: &str) {
    DATOS.with_borrow_mut(|d| {
        d.etiquetas.retain(|e| e.nombre != nombre);
        for v in d.asignadas.values_mut() {
            v.retain(|n| n != nombre);
        }
        d.asignadas.retain(|_, v| !v.is_empty());
    });
    guardar();
}

/// Al renombrar o mover algo, sus etiquetas lo siguen.
pub fn mover_ruta(de: &str, a: &str) {
    let cambia = DATOS.with_borrow_mut(|d| {
        let mut cambios = Vec::new();
        for (r, v) in d.asignadas.iter() {
            if r == de {
                cambios.push((r.clone(), a.to_string(), v.clone()));
            } else if let Some(resto) = r.strip_prefix(&format!("{de}/")) {
                cambios.push((r.clone(), format!("{a}/{resto}"), v.clone()));
            }
        }
        let hay = !cambios.is_empty();
        for (viejo, nuevo, v) in cambios {
            d.asignadas.remove(&viejo);
            d.asignadas.insert(nuevo, v);
        }
        hay
    });
    if cambia {
        guardar();
    }
}

pub fn rgba(color: &str) -> gdk::RGBA {
    gdk::RGBA::parse(color).unwrap_or(gdk::RGBA::new(0.8, 0.65, 0.97, 1.0))
}

/// Círculo de color dibujado (no depende del CSS, así cada etiqueta lleva el suyo).
pub fn circulo(color: &str, tam: i32) -> gtk::DrawingArea {
    let d = gtk::DrawingArea::new();
    d.set_content_width(tam);
    d.set_content_height(tam);
    d.set_valign(gtk::Align::Center);
    let c = rgba(color);
    d.set_draw_func(move |_, cr, w, h| {
        let r = (w.min(h) as f64) / 2.0 - 0.5;
        let (x, y) = (w as f64 / 2.0, h as f64 / 2.0);
        cr.arc(x, y, r, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 0.95);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
        // brillo
        cr.arc(x - r * 0.3, y - r * 0.35, r * 0.35, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
        let _ = cr.fill();
    });
    d
}

/// Señal de etiqueta sobre el icono de un archivo: las carpetas toman la forma
/// elegida en Personalizar y el color de su primera etiqueta; el resto (o todas,
/// si no es una carpeta) se ven como un aura de color alrededor del icono.
pub fn pintar_icono(
    img: &gtk::Image,
    mini: Option<&gtk::Picture>,
    icono: &gio::Icon,
    tipo_carpeta: Option<&'static str>,
    etqs: &[Etiqueta],
) {
    for w in std::iter::once(img.upcast_ref::<gtk::Widget>()).chain(mini.map(|m| m.upcast_ref())) {
        if let Some(prev) = unsafe { w.steal_data::<String>("aura") } {
            w.remove_css_class(&prev);
        }
    }
    let mut resto = etqs;
    let forma = crate::config::cargar_ajustes().forma_carpeta;
    if let Some(tipo) = tipo_carpeta
        && forma != crate::config::FormaCarpeta::Tema
        && let Some(t) = crate::carpetas::textura(
            forma,
            tipo,
            img.pixel_size(),
            img.scale_factor(),
            etqs.first().map(|e| e.color.as_str()),
        )
    {
        img.set_paintable(Some(&t));
        if !etqs.is_empty() {
            resto = &etqs[1..];
        }
    } else {
        let teñida = match etqs.first() {
            Some(e) if tipo_carpeta.is_some() => carpeta_coloreada(icono, img.pixel_size(), img.scale_factor(), &e.color),
            _ => None,
        };
        match teñida {
            Some(t) => {
                img.set_paintable(Some(&t));
                resto = &etqs[1..];
            }
            None => img.set_from_gicon(icono),
        }
    }
    if !resto.is_empty() {
        let clase = clase_aura(resto);
        img.add_css_class(&clase);
        unsafe { img.set_data("aura", clase.clone()) };
        if let Some(m) = mini {
            m.add_css_class(&clase);
            unsafe { m.set_data("aura", clase) };
        }
    }
}

thread_local! {
    static AURAS: RefCell<(gtk::CssProvider, String, std::collections::HashSet<String>)> =
        RefCell::new((gtk::CssProvider::new(), String::new(), Default::default()));
    static TEÑIDAS: RefCell<std::collections::HashMap<String, Option<gdk::Texture>>> = Default::default();
}

/// Clase CSS con el aura de esos colores (se crea la primera vez que hace falta).
fn clase_aura(etqs: &[Etiqueta]) -> String {
    let cols: Vec<gdk::RGBA> = etqs.iter().map(|e| rgba(&e.color)).collect();
    let clave: String = cols
        .iter()
        .map(|c| format!("{:02x}{:02x}{:02x}", (c.red() * 255.0) as u8, (c.green() * 255.0) as u8, (c.blue() * 255.0) as u8))
        .collect::<Vec<_>>()
        .join("-");
    let clase = format!("aura-{clave}");
    AURAS.with_borrow_mut(|(prov, css, hechas)| {
        if hechas.is_empty() {
            if let Some(d) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(&d, prov, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
            }
        }
        if hechas.insert(clase.clone()) {
            css.push_str(&reglas_aura(&clase, &cols));
            prov.load_from_string(css);
        }
    });
    clase
}

/// Varias sombras sin desplazar hacen de halo; con varias etiquetas cada color
/// se corre un poco hacia su lado para que se vean todos.
fn reglas_aura(clase: &str, cols: &[gdk::RGBA]) -> String {
    let css = |c: &gdk::RGBA, a: f32| {
        format!("rgba({},{},{},{a:.2})", (c.red() * 255.0) as u8, (c.green() * 255.0) as u8, (c.blue() * 255.0) as u8)
    };
    let sombras = |grande: bool| -> String {
        let n = cols.len() as f64;
        let mut v = Vec::new();
        for (i, c) in cols.iter().enumerate() {
            let (dx, dy) = if cols.len() == 1 {
                (0.0, 0.0)
            } else {
                let ang = std::f64::consts::TAU * i as f64 / n - std::f64::consts::FRAC_PI_2;
                let r = if grande { 3.0 } else { 1.5 };
                (r * ang.cos(), r * ang.sin())
            };
            let blurs: &[f64] = if grande { &[1.5, 4.0, 8.0, 14.0] } else { &[1.0, 3.0, 5.0] };
            for b in blurs {
                v.push(format!("{dx:.1}px {dy:.1}px {b}px {}", css(c, 1.0)));
            }
        }
        v.join(", ")
    };
    let caja: Vec<String> = cols
        .iter()
        .enumerate()
        .map(|(i, c)| format!("0 0 {}px {}px {}", 8 + 4 * i, 2 + 3 * i, css(c, 0.85)))
        .collect();
    format!(
        ".{clase} {{ -gtk-icon-shadow: {}; }}\n.fila .{clase} {{ -gtk-icon-shadow: {}; }}\npicture.{clase} {{ box-shadow: {}; }}\n",
        sombras(true),
        sombras(false),
        caja.join(", ")
    )
}

/// Icono de carpeta del tema repintado con `color`: las partes de color del
/// dibujo toman su tono conservando las luces y sombras; lo gris o blanco
/// (papeles, brillos) se queda como está.
fn carpeta_coloreada(icono: &gio::Icon, tam: i32, escala: i32, color: &str) -> Option<gdk::Texture> {
    let d = gdk::Display::default()?;
    let p = gtk::IconTheme::for_display(&d).lookup_by_gicon(icono, tam, escala, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
    let ruta = p.file()?.path()?;
    let clave = format!("{}|{tam}|{escala}|{color}", ruta.display());
    if let Some(t) = TEÑIDAS.with_borrow(|m| m.get(&clave).cloned()) {
        return t;
    }
    let t = teñir(&ruta, tam * escala, &rgba(color));
    TEÑIDAS.with_borrow_mut(|m| {
        if m.len() > 300 {
            m.clear();
        }
        m.insert(clave, t.clone());
    });
    t
}

fn teñir(ruta: &std::path::Path, px: i32, color: &gdk::RGBA) -> Option<gdk::Texture> {
    let pb = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(ruta, px, px, true).ok()?;
    let pb = if pb.has_alpha() { pb } else { pb.add_alpha(false, 0, 0, 0).ok()? };
    let (w, h, stride) = (pb.width(), pb.height(), pb.rowstride() as usize);
    let mut datos = pb.read_pixel_bytes().to_vec();
    let (th, ts, tl) = a_hsl(color.red() as f64, color.green() as f64, color.blue() as f64);
    let pixel = |datos: &[u8], x: usize, y: usize| {
        let i = y * stride + x * 4;
        (datos[i] as f64 / 255.0, datos[i + 1] as f64 / 255.0, datos[i + 2] as f64 / 255.0, datos[i + 3] as f64 / 255.0)
    };
    // Tono de referencia del dibujo: media de sus partes de color.
    let (mut ss, mut sl, mut peso) = (0.0, 0.0, 0.0);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let (r, g, b, a) = pixel(&datos, x, y);
            let (_, s, l) = a_hsl(r, g, b);
            if a > 0.5 && s > 0.25 {
                let k = a * s;
                ss += s * k;
                sl += l * k;
                peso += k;
            }
        }
    }
    if peso == 0.0 {
        return None;
    }
    let (rs, rl) = (ss / peso, sl / peso);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let (r, g, b, a) = pixel(&datos, x, y);
            if a == 0.0 {
                continue;
            }
            let (_, s, l) = a_hsl(r, g, b);
            // Mezcla suave entre lo neutro (se queda) y lo de color (se tiñe).
            let k = ((s - 0.08) / 0.17).clamp(0.0, 1.0);
            if k == 0.0 {
                continue;
            }
            let (nr, ng, nb) = de_hsl(th, (ts * s / rs).min(1.0), (l * tl / rl).min(1.0));
            let i = y * stride + x * 4;
            for (j, (n, o)) in [(nr, r), (ng, g), (nb, b)].into_iter().enumerate() {
                datos[i + j] = ((o + (n - o) * k) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(datos), stride).upcast())
}

fn a_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let l = (mx + mn) / 2.0;
    if mx - mn < 1e-6 {
        return (0.0, 0.0, l);
    }
    let d = mx - mn;
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let h = if mx == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, s, l)
}

fn de_hsl(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    if s <= 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let canal = |mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (canal(h + 1.0 / 3.0), canal(h), canal(h - 1.0 / 3.0))
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn hsl_ida_y_vuelta() {
        for (r, g, b) in [(0.32, 0.58, 0.89), (0.95, 0.55, 0.66), (0.98, 0.89, 0.69), (0.1, 0.1, 0.1), (1.0, 1.0, 1.0)] {
            let (h, s, l) = a_hsl(r, g, b);
            let (r2, g2, b2) = de_hsl(h, s, l);
            assert!((r - r2).abs() < 1e-9 && (g - g2).abs() < 1e-9 && (b - b2).abs() < 1e-9, "{r} {g} {b}");
        }
    }

    #[test]
    fn aura_con_un_color_y_con_varios() {
        let uno = reglas_aura("aura-x", &[rgba("#a6e3a1")]);
        assert!(uno.contains("-gtk-icon-shadow: 0.0px 0.0px 1.5px rgba(166,227,161,1.00)"));
        assert!(uno.contains("picture.aura-x { box-shadow: 0 0 8px 2px rgba(166,227,161,0.85)"));
        let dos = reglas_aura("aura-y", &[rgba("#f38ba8"), rgba("#89b4fa")]);
        assert!(dos.contains("0.0px -3.0px 4px rgba(243,139,168") && dos.contains("0.0px 3.0px 4px rgba(137,180,250"), "{dos}");
    }
}

const PALETA: [&str; 12] = [
    "#f38ba8", "#fab387", "#f9e2af", "#a6e3a1", "#94e2d5", "#89dceb", "#89b4fa", "#b4befe", "#cba6f7", "#f5c2e7", "#eba0ac", "#9399b2",
];

/// Menú de etiquetas para las rutas seleccionadas.
pub fn popover(rutas: Vec<String>) -> gtk::Popover {
    let p = gtk::Popover::new();
    p.add_css_class("cristal");
    p.set_has_arrow(false);
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 4);
    caja.set_width_request(260);
    p.set_child(Some(&caja));
    let rutas = std::rc::Rc::new(rutas);
    rellenar(&caja, rutas, &p);
    p
}

fn rellenar(caja: &gtk::Box, rutas: std::rc::Rc<Vec<String>>, p: &gtk::Popover) {
    while let Some(h) = caja.first_child() {
        caja.remove(&h);
    }
    let t = gtk::Label::new(Some(if rutas.len() == 1 { "Etiquetas" } else { "Etiquetas de la selección" }));
    t.add_css_class("seccion");
    t.set_xalign(0.0);
    caja.append(&t);
    for e in todas() {
        let b = gtk::Button::new();
        b.add_css_class("etq");
        let fila = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let circ = circulo(&e.color, 14);
        circ.add_css_class("etq-circulo");
        fila.append(&circ);
        let l = gtk::Label::new(Some(&e.nombre));
        l.set_hexpand(true);
        l.set_xalign(0.0);
        fila.append(&l);
        let puesta = !rutas.is_empty() && rutas.iter().all(|r| tiene(r, &e.nombre));
        if puesta {
            b.add_css_class("puesta");
            let ok = gtk::Label::new(Some("\u{f00c}"));
            ok.add_css_class("nf");
            ok.add_css_class("check");
            fila.append(&ok);
        }
        b.set_child(Some(&fila));
        let (r2, n, c2, p2) = (rutas.clone(), e.nombre.clone(), caja.clone(), p.clone());
        b.connect_clicked(move |_| {
            alternar(&r2, &n);
            rellenar(&c2, r2.clone(), &p2);
        });
        // Clic derecho: cambiar el color o borrar la etiqueta.
        let gc = gtk::GestureClick::builder().button(3).build();
        let (n2, c3, r3, p3) = (e.nombre.clone(), caja.clone(), rutas.clone(), p.clone());
        gc.connect_pressed(move |_, _, _, _| {
            editar(&c3, &n2, r3.clone(), &p3);
        });
        b.add_controller(gc);
        caja.append(&b);
    }
    let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    sep.set_margin_top(4);
    sep.set_margin_bottom(4);
    caja.append(&sep);

    // Nueva etiqueta con su color.
    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let entrada = gtk::Entry::new();
    entrada.set_placeholder_text(Some("Nueva etiqueta…"));
    entrada.set_hexpand(true);
    fila.append(&entrada);
    caja.append(&fila);
    let colores = gtk::FlowBox::new();
    colores.set_max_children_per_line(12);
    colores.set_selection_mode(gtk::SelectionMode::None);
    colores.set_margin_top(4);
    let elegido = std::rc::Rc::new(RefCell::new(PALETA[todas().len() % PALETA.len()].to_string()));
    for c in PALETA {
        let b = gtk::Button::new();
        b.add_css_class("mini");
        b.set_child(Some(&circulo(c, 16)));
        let (el, e2, r2, c2, p2) = (elegido.clone(), entrada.clone(), rutas.clone(), caja.clone(), p.clone());
        let c = c.to_string();
        b.connect_clicked(move |_| {
            *el.borrow_mut() = c.clone();
            let n = e2.text().to_string();
            if !n.trim().is_empty() {
                crear(&n, &c);
                if !r2.is_empty() {
                    alternar(&r2, n.trim());
                }
                rellenar(&c2, r2.clone(), &p2);
            }
        });
        colores.insert(&b, -1);
    }
    let pista = gtk::Label::new(Some("Escribe un nombre y elige su color"));
    pista.add_css_class("vr-nav");
    pista.set_xalign(0.0);
    caja.append(&colores);
    caja.append(&pista);
    let (el, r2, c2, p2) = (elegido.clone(), rutas.clone(), caja.clone(), p.clone());
    entrada.connect_activate(move |e| {
        let n = e.text().to_string();
        if n.trim().is_empty() {
            return;
        }
        crear(&n, &el.borrow());
        if !r2.is_empty() {
            alternar(&r2, n.trim());
        }
        rellenar(&c2, r2.clone(), &p2);
    });
    if !rutas.is_empty() && rutas.iter().any(|r| !de(r).is_empty()) {
        let b = gtk::Button::with_label("Quitar todas");
        b.add_css_class("secundario");
        b.set_margin_top(6);
        let (r2, c2, p2) = (rutas.clone(), caja.clone(), p.clone());
        b.connect_clicked(move |_| {
            quitar_todas(&r2);
            rellenar(&c2, r2.clone(), &p2);
        });
        caja.append(&b);
    }
}

fn editar(caja: &gtk::Box, nombre: &str, rutas: std::rc::Rc<Vec<String>>, p: &gtk::Popover) {
    while let Some(h) = caja.first_child() {
        caja.remove(&h);
    }
    let t = gtk::Label::new(Some(&format!("Editar «{nombre}»")));
    t.add_css_class("seccion");
    t.set_xalign(0.0);
    caja.append(&t);
    let colores = gtk::FlowBox::new();
    colores.set_max_children_per_line(6);
    colores.set_selection_mode(gtk::SelectionMode::None);
    for c in PALETA {
        let b = gtk::Button::new();
        b.add_css_class("mini");
        b.set_child(Some(&circulo(c, 20)));
        let (n, c2, r2, p2) = (nombre.to_string(), caja.clone(), rutas.clone(), p.clone());
        let c = c.to_string();
        b.connect_clicked(move |_| {
            cambiar_color(&n, &c);
            rellenar(&c2, r2.clone(), &p2);
        });
        colores.insert(&b, -1);
    }
    caja.append(&colores);
    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    fila.set_margin_top(6);
    let volver = gtk::Button::with_label("Volver");
    volver.add_css_class("secundario");
    let borrar = gtk::Button::with_label("Eliminar etiqueta");
    borrar.add_css_class("primario");
    borrar.add_css_class("peligro");
    borrar.set_hexpand(true);
    fila.append(&volver);
    fila.append(&borrar);
    caja.append(&fila);
    let (c2, r2, p2) = (caja.clone(), rutas.clone(), p.clone());
    volver.connect_clicked(move |_| rellenar(&c2, r2.clone(), &p2));
    let (n, c2, r2, p2) = (nombre.to_string(), caja.clone(), rutas.clone(), p.clone());
    borrar.connect_clicked(move |_| {
        eliminar(&n);
        rellenar(&c2, r2.clone(), &p2);
    });
}
