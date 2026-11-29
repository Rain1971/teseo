//! Etiquetas de colores para carpetas y archivos.
//!
//! Se guardan en `~/.config/teseo/etiquetas.toml`: la lista de etiquetas
//! (nombre y color propio) y, por cada ruta, las etiquetas que lleva.

use std::cell::RefCell;
use std::collections::BTreeMap;

use gtk::prelude::*;
use gtk::gdk;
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

/// Puntos de colores apilados (para filas y celdas).
pub fn puntos(etqs: &[Etiqueta], tam: i32) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    for (i, e) in etqs.iter().enumerate() {
        let c = circulo(&e.color, tam);
        if i > 0 {
            c.set_margin_start(-(tam / 3));
        }
        b.append(&c);
    }
    b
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
