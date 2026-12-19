//! Personalización de la apariencia: tema que sigue al fondo de pantalla, transparencia
//! de la ventana y «modo respiro» de la barra lateral. Se guarda en `~/.config/teseo/ajustes.toml`
//! y se aplica al momento a todas las ventanas con una hoja de estilo dinámica por encima de la base.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::archivos::Orden;
use crate::{carpetas, config, panel, predeterminado, ui};

/// Opacidad por defecto de la ventana (la que tenía Teseo antes de esta opción).
pub const OPACIDAD_BASE: f64 = 0.76;
const ANCHO_RESPIRO_EXTRA: i32 = 64;

/// Paleta sacada del fondo de pantalla.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paleta {
    media: (f64, f64, f64),
    acento: (f64, f64, f64),
}

thread_local! {
    static PROVEEDOR: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    static PALETA: RefCell<Option<Paleta>> = const { RefCell::new(None) };
    static MONITOR: RefCell<Option<gio::FileMonitor>> = const { RefCell::new(None) };
    static GENERACION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

// ── Color ──────────────────────────────────────────────────────────

fn rgb_a_hsl((r, g, b): (f64, f64, f64)) -> (f64, f64, f64) {
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let l = (mx + mn) / 2.0;
    if (mx - mn).abs() < 1e-9 {
        return (0.0, 0.0, l);
    }
    let d = mx - mn;
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let h = if mx == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    (h, s, l)
}

fn hsl_a_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    (r + m, g + m, b + m)
}

fn css_rgb(c: (f64, f64, f64)) -> String {
    let f = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    format!("{}, {}, {}", f(c.0), f(c.1), f(c.2))
}

fn hex(c: (f64, f64, f64)) -> String {
    let f = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    format!("#{:02x}{:02x}{:02x}", f(c.0), f(c.1), f(c.2))
}

/// Color de acento del fondo de pantalla (si «Tema adaptado al fondo» está activo).
pub fn color_acento_hex() -> Option<String> {
    if !config::cargar_ajustes().adaptar_fondo {
        return None;
    }
    PALETA.with(|p| p.borrow().map(|pal| hex(pal.acento)))
}

/// Paleta de una imagen: color medio (para teñir el cristal) y acento (el tono más vistoso).
fn paleta_de(ruta: &std::path::Path) -> Option<Paleta> {
    let pb = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(ruta, 64, 64, true).ok()?;
    let (w, h, n, rs) = (pb.width() as usize, pb.height() as usize, pb.n_channels() as usize, pb.rowstride() as usize);
    let px = pb.read_pixel_bytes();
    let d: &[u8] = px.as_ref();
    let (mut sr, mut sg, mut sb, mut cnt) = (0.0, 0.0, 0.0, 0.0);
    // 24 cubos de tono: peso = saturación × luminosidad
    let mut cubo = [(0.0f64, 0.0f64, 0.0f64); 24];
    for y in 0..h {
        for x in 0..w {
            let o = y * rs + x * n;
            if o + 2 >= d.len() {
                continue;
            }
            let c = (d[o] as f64 / 255.0, d[o + 1] as f64 / 255.0, d[o + 2] as f64 / 255.0);
            sr += c.0;
            sg += c.1;
            sb += c.2;
            cnt += 1.0;
            let (hh, s, l) = rgb_a_hsl(c);
            if s > 0.22 && l > 0.18 && l < 0.88 {
                let peso = s * (1.0 - (l - 0.55).abs());
                let i = ((hh / 15.0) as usize).min(23);
                cubo[i].0 += peso;
                cubo[i].1 += hh * peso;
                cubo[i].2 += s * peso;
            }
        }
    }
    if cnt == 0.0 {
        return None;
    }
    let media = (sr / cnt, sg / cnt, sb / cnt);
    let mejor = cubo.iter().enumerate().max_by(|a, b| a.1.0.partial_cmp(&b.1.0).unwrap()).map(|(i, _)| i).unwrap_or(0);
    let (pt, ph, ps) = cubo[mejor];
    let acento = if pt > 0.5 {
        hsl_a_rgb(ph / pt, (ps / pt).clamp(0.45, 0.85), 0.76)
    } else {
        // fondo casi gris: se queda el lavanda de siempre
        (0.706, 0.745, 0.996)
    };
    Some(Paleta { media, acento })
}

// ── Fondo de pantalla actual ───────────────────────────────────────

fn fondo_actual() -> Option<PathBuf> {
    let home = glib::home_dir();
    let script = home.join(".config/hypr/scripts/wallpaper.py");
    if script.exists() {
        let o = std::process::Command::new(&script).arg("--current").stderr(std::process::Stdio::null()).output().ok()?;
        let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !t.is_empty() && std::path::Path::new(&t).is_file() {
            return Some(PathBuf::from(t));
        }
    }
    // GNOME y derivados
    for clave in ["picture-uri-dark", "picture-uri"] {
        if let Ok(o) = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.background", clave]).output() {
            let t = String::from_utf8_lossy(&o.stdout).trim().trim_matches('\'').to_string();
            if let Some(p) = t.strip_prefix("file://") {
                let p = PathBuf::from(p);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

// ── Hoja de estilo dinámica ────────────────────────────────────────

fn generar_css(a: &config::Ajustes, pal: Option<Paleta>) -> String {
    let op = a.opacidad.clamp(0.25, 1.0);
    let mut css = String::new();
    // Tinte del cristal: oscuro por defecto; con «tema del fondo», el color medio del fondo muy oscurecido.
    let (tint, glass) = match (a.adaptar_fondo, pal) {
        (true, Some(p)) => {
            let m = p.media;
            let t = (m.0 * 0.16 + 0.035, m.1 * 0.16 + 0.035, m.2 * 0.16 + 0.045);
            let g = (m.0 * 0.20 + 0.05, m.1 * 0.20 + 0.05, m.2 * 0.20 + 0.06);
            (t, g)
        }
        _ => ((20.0 / 255.0, 18.0 / 255.0, 30.0 / 255.0), (28.0 / 255.0, 24.0 / 255.0, 40.0 / 255.0)),
    };
    // El cristal interior sigue a la transparencia de la ventana (38 % de alfa a la opacidad base).
    let galfa = (0.38 * op / OPACIDAD_BASE).clamp(0.12, 0.95);
    css += &format!("@define-color window_bg rgba({}, {:.3});\n", css_rgb(tint), op);
    css += &format!("@define-color glass_bg rgba({}, {:.3});\n", css_rgb(glass), galfa);
    css += &format!("window.teseo-dialogo {{ background-color: rgba({}, {:.3}); }}\n", css_rgb(tint), (op + 0.06).min(1.0));

    if let (true, Some(p)) = (a.adaptar_fondo, pal) {
        let acc = p.acento;
        let (h, s, l) = rgb_a_hsl(acc);
        let sec = hsl_a_rgb(h - 38.0, (s * 0.9).clamp(0.4, 0.85), (l * 0.95).clamp(0.55, 0.8));
        let claro = hsl_a_rgb(h + 14.0, (s * 0.75).clamp(0.3, 0.8), (l + 0.08).min(0.9));
        let (a1, a2, a3) = (css_rgb(acc), css_rgb(sec), css_rgb(claro));
        css += &format!(
            "@define-color mauve {m};\n@define-color lavender {l};\n@define-color blue {b};\n\
             selection {{ background-color: rgba({a1}, 0.35); }}\n\
             switch:checked {{ background-image: linear-gradient(135deg, rgba({a1},0.85), rgba({a2},0.75)); }}\n\
             button.boton.activo, togglebutton.boton:checked {{ background-image: linear-gradient(135deg, rgba({a1},0.30), rgba({a2},0.22)); box-shadow: inset 0 1px 0 rgba(255,255,255,0.30), 0 0 12px rgba({a1},0.25); }}\n\
             button.primario {{ background-image: linear-gradient(135deg, rgba({a1},0.95), rgba({a3},0.85)); box-shadow: inset 0 1px 0 rgba(255,255,255,0.55), 0 3px 12px rgba({a1},0.35); }}\n\
             button.primario:hover {{ box-shadow: inset 0 1px 0 rgba(255,255,255,0.65), 0 4px 18px rgba({a1},0.55); }}\n\
             entry:focus-within {{ border-color: rgba({a1},0.65); box-shadow: inset 0 1px 2px rgba(0,0,0,0.25), 0 0 0 3px rgba({a1},0.16); }}\n\
             button.lugar.actual {{ background-image: linear-gradient(90deg, rgba({a1},0.26), rgba({a1},0.04)); box-shadow: inset 2px 0 0 {m}; }}\n\
             .panel.activo {{ border-color: rgba({a1},0.40); box-shadow: 0 0 0 1px rgba({a1},0.10), 0 8px 26px rgba(0,0,0,0.25), inset 0 1px 0 rgba(255,255,255,0.10); }}\n\
             listview.lista > row:selected {{ background-image: linear-gradient(90deg, rgba({a1},0.30), rgba({a2},0.16)); }}\n\
             .panel:not(.activo) listview.lista > row:selected {{ background-image: linear-gradient(90deg, rgba({a1},0.14), rgba({a2},0.06)); }}\n",
            m = hex(acc),
            l = hex(claro),
            b = hex(sec),
        );
    }

    // Tamaño de la vista de archivos (Ctrl+ / Ctrl-): letra y altura de fila.
    let z = crate::panel::escala();
    if (z - 1.0).abs() > 1e-6 {
        css += &format!(
            ".fila {{ padding: {:.1}px 8px; }}\n.fila .nombre {{ font-size: {:.1}px; }}\n.fila .meta {{ font-size: {:.1}px; }}\n\
             .columnas button label {{ font-size: {:.1}px; }}\n.celda .nombre {{ font-size: {:.1}px; }}\n",
            4.0 * z, 12.5 * z, 11.0 * z, 10.5 * z.sqrt(), 11.5 * z
        );
    }

    // Modo respiro: la barra lateral con letra más grande y más aire entre elementos.
    css += "\
window.teseo.respiro .lateral { padding: 14px 8px 14px 12px; }\n\
window.teseo.respiro .seccion { font-size: 12px; letter-spacing: 1.8px; margin: 24px 10px 8px 12px; }\n\
window.teseo.respiro button.lugar { padding: 11px 14px; margin: 3px 0; border-radius: 14px; }\n\
window.teseo.respiro button.lugar:hover { padding-left: 18px; }\n\
window.teseo.respiro button.lugar .nombre { font-size: 15px; }\n\
window.teseo.respiro button.lugar .extra { font-size: 12px; margin-top: 2px; }\n\
window.teseo.respiro button.lugar .icono { font-size: 17px; min-width: 28px; }\n\
window.teseo.respiro .uso { margin-top: 7px; }\n";
    css
}

fn buscar_clase(w: &gtk::Widget, clase: &str) -> Option<gtk::Widget> {
    if w.has_css_class(clase) {
        return Some(w.clone());
    }
    let mut hijo = w.first_child();
    while let Some(c) = hijo {
        if let Some(r) = buscar_clase(&c, clase) {
            return Some(r);
        }
        hijo = c.next_sibling();
    }
    None
}

/// Ancho extra de la barra lateral en modo respiro.
pub fn ancho_extra() -> i32 {
    if config::cargar_ajustes().respiro { ANCHO_RESPIRO_EXTRA } else { 0 }
}

/// Clase `respiro` y ancho de la barra lateral de una ventana de Teseo.
fn aplicar_a_ventana(w: &gtk::Window, a: &config::Ajustes) {
    if !w.has_css_class("teseo") {
        return;
    }
    if a.respiro {
        w.add_css_class("respiro");
    } else {
        w.remove_css_class("respiro");
    }
    if let Some(marco) = buscar_clase(w.upcast_ref(), "lateral") {
        if let Some(sw) = marco.first_child().and_downcast::<gtk::ScrolledWindow>() {
            let base = config::cargar_estado().ancho_lateral;
            sw.set_width_request(base + if a.respiro { ANCHO_RESPIRO_EXTRA } else { 0 });
        }
    }
}

/// Aplica los ajustes (y la paleta ya calculada) a todas las ventanas.
pub fn aplicar() {
    let a = config::cargar_ajustes();
    let pal = PALETA.with(|p| *p.borrow());
    let css = generar_css(&a, pal);
    PROVEEDOR.with(|p| {
        let mut p = p.borrow_mut();
        let prov = p.get_or_insert_with(|| {
            let prov = gtk::CssProvider::new();
            if let Some(d) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(&d, &prov, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10);
            }
            prov
        });
        prov.load_from_string(&css);
    });
    for w in gtk::Window::list_toplevels() {
        if let Some(w) = w.downcast_ref::<gtk::Window>() {
            aplicar_a_ventana(w, &a);
        }
    }
}

/// Aplica solo a una ventana recién creada (clase y ancho de la barra lateral).
pub fn preparar_ventana(w: &gtk::Window) {
    aplicar_a_ventana(w, &config::cargar_ajustes());
}

/// Recalcula la paleta del fondo en segundo plano y reaplica.
fn refrescar_paleta() {
    let a = config::cargar_ajustes();
    if !a.adaptar_fondo {
        PALETA.with(|p| *p.borrow_mut() = None);
        aplicar();
        if a.forma_carpeta != config::FormaCarpeta::Tema {
            carpetas::limpiar_cache();
            panel::repintar_todos();
        }
        return;
    }
    let gen_ = GENERACION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    glib::spawn_future_local(async move {
        let pal = gio::spawn_blocking(|| fondo_actual().and_then(|f| paleta_de(&f))).await.ok().flatten();
        if GENERACION.with(|g| g.get()) != gen_ {
            return; // llegó una petición más reciente
        }
        PALETA.with(|p| *p.borrow_mut() = pal);
        aplicar();
        if config::cargar_ajustes().forma_carpeta != config::FormaCarpeta::Tema {
            carpetas::limpiar_cache();
            panel::repintar_todos();
        }
    });
}

/// Vigila el cambio de fondo (hyprpaper.conf) mientras el tema siga al fondo.
fn vigilar_fondo() {
    let a = config::cargar_ajustes();
    MONITOR.with(|m| {
        let mut m = m.borrow_mut();
        if !a.adaptar_fondo {
            if let Some(mon) = m.take() {
                mon.cancel();
            }
            return;
        }
        if m.is_some() {
            return;
        }
        let f = gio::File::for_path(glib::home_dir().join(".config/hypr/hyprpaper.conf"));
        if let Ok(mon) = f.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
            let pendiente: Rc<std::cell::Cell<bool>> = Rc::new(std::cell::Cell::new(false));
            mon.connect_changed(move |_, _, _, _| {
                if pendiente.replace(true) {
                    return;
                }
                let p = pendiente.clone();
                glib::timeout_add_local_once(Duration::from_millis(700), move || {
                    p.set(false);
                    refrescar_paleta();
                });
            });
            *m = Some(mon);
        }
    });
}

/// Arranque de la aplicación: instala la hoja dinámica y calcula la paleta si hace falta.
pub fn iniciar() {
    aplicar();
    refrescar_paleta();
    vigilar_fondo();
}

// ── Diálogo ────────────────────────────────────────────────────────

fn fila_interruptor(titulo: &str, sub: &str, activo: bool, al_cambiar: impl Fn(bool) + 'static) -> gtk::Box {
    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    fila.add_css_class("vidrio-suave");
    fila.set_margin_top(2);
    let textos = gtk::Box::new(gtk::Orientation::Vertical, 2);
    textos.set_hexpand(true);
    textos.set_margin_start(12);
    textos.set_margin_top(10);
    textos.set_margin_bottom(10);
    let t = ui::etiqueta(titulo, "");
    t.set_xalign(0.0);
    t.add_css_class("ajuste-t");
    let s = ui::etiqueta(sub, "ajuste-sub");
    s.set_xalign(0.0);
    s.set_wrap(true);
    s.set_max_width_chars(46);
    textos.append(&t);
    textos.append(&s);
    let sw = gtk::Switch::new();
    sw.set_active(activo);
    sw.set_valign(gtk::Align::Center);
    sw.set_margin_end(12);
    sw.connect_active_notify(move |s| al_cambiar(s.is_active()));
    fila.append(&textos);
    fila.append(&sw);
    fila
}


/// Las ocho combinaciones de «Orden por defecto»: campo y si va en orden inverso.
const ORDENES: [(Orden, bool); 8] = [
    (Orden::Nombre, false),
    (Orden::Nombre, true),
    (Orden::Fecha, true),
    (Orden::Fecha, false),
    (Orden::Tam, true),
    (Orden::Tam, false),
    (Orden::Tipo, false),
    (Orden::Tipo, true),
];

fn texto_orden((o, desc): (Orden, bool)) -> String {
    match o {
        Orden::Nombre | Orden::Tipo => format!("{} ({})", o.nombre(), o.texto_direccion(desc)),
        _ => format!("{}: {}", o.nombre(), o.texto_direccion(desc).to_lowercase()),
    }
}

/// Fila «Orden por defecto»: cómo se ordenan carpetas y archivos al abrir el explorador.
fn fila_orden() -> gtk::Box {
    let a = config::cargar_ajustes();
    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    fila.add_css_class("vidrio-suave");
    fila.set_margin_top(2);
    let textos = gtk::Box::new(gtk::Orientation::Vertical, 2);
    textos.set_hexpand(true);
    textos.set_margin_start(12);
    textos.set_margin_top(10);
    textos.set_margin_bottom(10);
    let t = ui::etiqueta("Orden por defecto", "");
    t.set_xalign(0.0);
    t.add_css_class("ajuste-t");
    let s = ui::etiqueta("Cómo se ordenan carpetas y archivos al abrir una carpeta, en Teseo y en «Abrir» y «Guardar» de Firefox y otras apps.", "ajuste-sub");
    s.set_xalign(0.0);
    s.set_wrap(true);
    s.set_max_width_chars(36);
    textos.append(&t);
    textos.append(&s);
    let nombres: Vec<String> = ORDENES.iter().map(|&o| texto_orden(o)).collect();
    let refs: Vec<&str> = nombres.iter().map(String::as_str).collect();
    let dd = gtk::DropDown::from_strings(&refs);
    dd.set_valign(gtk::Align::Center);
    dd.set_margin_end(12);
    dd.set_selected(ORDENES.iter().position(|&o| o == (a.orden, a.orden_inverso)).unwrap_or(0) as u32);
    dd.connect_selected_notify(|dd| {
        let Some(&(orden, inverso)) = ORDENES.get(dd.selected() as usize) else { return };
        let mut a = config::cargar_ajustes();
        if (a.orden, a.orden_inverso) == (orden, inverso) {
            return;
        }
        a.orden = orden;
        a.orden_inverso = inverso;
        config::guardar_ajustes(&a);
        panel::aplicar_orden_defecto();
    });
    fila.append(&textos);
    fila.append(&dd);
    fila
}

/// Fila «Explorador de archivos por defecto»: muestra el estado real (lo que hay en disco) y
/// activa o desactiva el portal de Teseo en segundo plano.
fn fila_explorador() -> gtk::Box {
    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    fila.add_css_class("vidrio-suave");
    fila.set_margin_top(2);
    let textos = gtk::Box::new(gtk::Orientation::Vertical, 2);
    textos.set_hexpand(true);
    textos.set_margin_start(12);
    textos.set_margin_top(10);
    textos.set_margin_bottom(10);
    let t = ui::etiqueta("Explorador de archivos por defecto", "");
    t.set_xalign(0.0);
    t.add_css_class("ajuste-t");
    let s = ui::etiqueta("", "ajuste-sub");
    s.set_xalign(0.0);
    s.set_wrap(true);
    s.set_max_width_chars(46);
    textos.append(&t);
    textos.append(&s);
    let sw = gtk::Switch::new();
    sw.set_valign(gtk::Align::Center);
    sw.set_margin_end(12);
    fila.append(&textos);
    fila.append(&sw);

    let texto_estado = |on: bool| {
        if on {
            "Activado: «Abrir» y «Guardar» de Firefox y otras apps, y «Mostrar en la carpeta», usan Teseo."
        } else {
            "Que «Abrir» y «Guardar» de Firefox y otras apps, y «Mostrar en la carpeta», usen Teseo."
        }
    };
    let real = predeterminado::activo();
    s.set_text(texto_estado(real));
    sw.set_active(real);
    // El ajuste guardado sigue al estado real.
    let mut a = config::cargar_ajustes();
    if a.explorador_defecto != real {
        a.explorador_defecto = real;
        config::guardar_ajustes(&a);
    }

    let ignorar: Rc<std::cell::Cell<bool>> = Rc::new(std::cell::Cell::new(false));
    sw.connect_active_notify(move |sw| {
        if ignorar.get() {
            return;
        }
        let quiere = sw.is_active();
        sw.set_sensitive(false);
        s.set_text(if quiere { "Activando… (reiniciando el portal de escritorio)" } else { "Desactivando… (reiniciando el portal de escritorio)" });
        let (sw, s, ignorar) = (sw.clone(), s.clone(), ignorar.clone());
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || if quiere { predeterminado::activar() } else { predeterminado::desactivar() }).await.unwrap_or_else(|_| Err("error interno".into()));
            let real = predeterminado::activo();
            let mut a = config::cargar_ajustes();
            a.explorador_defecto = real;
            config::guardar_ajustes(&a);
            if let Err(e) = r {
                ui::aviso_error(&if quiere { format!("No he podido activarlo (queda como estaba): {e}") } else { format!("No he podido desactivarlo del todo: {e}") });
            } else {
                ui::aviso(if real { "Teseo es ahora el explorador de archivos por defecto" } else { "Todo vuelve a como estaba" });
            }
            ignorar.set(true);
            sw.set_active(real);
            ignorar.set(false);
            s.set_text(texto_estado(real));
            sw.set_sensitive(true);
        });
    });
    fila
}

pub fn abrir() {
    let a = config::cargar_ajustes();
    let m = ui::modal("Personalizar", "Apariencia, orden y sistema · los cambios se aplican al momento");
    m.ancho(520);

    m.cuerpo.append(&fila_interruptor(
        "Tema adaptado al fondo de pantalla",
        "Los colores de acento y el tinte del cristal salen de tu fondo y cambian con él.",
        a.adaptar_fondo,
        |v| {
            let mut a = config::cargar_ajustes();
            a.adaptar_fondo = v;
            config::guardar_ajustes(&a);
            vigilar_fondo();
            refrescar_paleta();
            if v && fondo_actual().is_none() {
                ui::aviso_error("No he podido localizar tu fondo de pantalla");
            }
        },
    ));

    // Transparencia: 0 % = opacidad base… hasta 75 % (muy transparente); 
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 6);
    caja.add_css_class("vidrio-suave");
    caja.set_margin_top(2);
    let cab = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    cab.set_margin_start(12);
    cab.set_margin_end(12);
    cab.set_margin_top(10);
    let titulo = ui::etiqueta("Transparencia de la ventana", "ajuste-t");
    titulo.set_xalign(0.0);
    titulo.set_hexpand(true);
    let valor = ui::etiqueta(&format!("{} %", ((1.0 - a.opacidad) * 100.0).round() as i32), "ajuste-sub");
    cab.append(&titulo);
    cab.append(&valor);
    let esc = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 75.0, 1.0);
    esc.set_value((1.0 - a.opacidad) * 100.0);
    esc.set_draw_value(false);
    esc.set_margin_start(12);
    esc.set_margin_end(12);
    esc.set_margin_bottom(12);
    esc.add_mark(24.0, gtk::PositionType::Bottom, None);
    let pendiente: Rc<std::cell::Cell<bool>> = Rc::new(std::cell::Cell::new(false));
    let guardar_gen: Rc<std::cell::Cell<u64>> = Rc::new(std::cell::Cell::new(0));
    esc.connect_value_changed(move |e| {
        let tr = e.value();
        valor.set_text(&format!("{} %", tr.round() as i32));
        let mut a = config::cargar_ajustes();
        a.opacidad = (1.0 - tr / 100.0).clamp(0.25, 1.0);
        config::actualizar_ajustes_cache(&a);
        // agrupa los cambios rápidos del deslizador en un solo recálculo por fotograma
        if !pendiente.replace(true) {
            let p = pendiente.clone();
            glib::idle_add_local_once(move || {
                p.set(false);
                aplicar();
            });
        }
        let gen_ = guardar_gen.get().wrapping_add(1);
        guardar_gen.set(gen_);
        let gg = guardar_gen.clone();
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            if gg.get() == gen_ {
                config::guardar_ajustes(&config::cargar_ajustes());
            }
        });
    });
    caja.append(&cab);
    caja.append(&esc);
    m.cuerpo.append(&caja);

    // Forma de las carpetas: rejilla 3×2 de tarjetas interactivas.
    let caja_forma = gtk::Box::new(gtk::Orientation::Vertical, 8);
    caja_forma.add_css_class("vidrio-suave");
    caja_forma.set_margin_top(2);
    let textos_forma = gtk::Box::new(gtk::Orientation::Vertical, 2);
    textos_forma.set_margin_start(12);
    textos_forma.set_margin_end(12);
    textos_forma.set_margin_top(10);
    let tf = ui::etiqueta("Forma de las carpetas", "ajuste-t");
    tf.set_xalign(0.0);
    let sf = ui::etiqueta("Elige el estilo visual de las carpetas en listas y rejillas.", "ajuste-sub");
    sf.set_xalign(0.0);
    sf.set_wrap(true);
    textos_forma.append(&tf);
    textos_forma.append(&sf);
    caja_forma.append(&textos_forma);

    let rejilla_formas = gtk::Grid::new();
    rejilla_formas.set_column_homogeneous(true);
    rejilla_formas.set_row_homogeneous(true);
    rejilla_formas.set_column_spacing(8);
    rejilla_formas.set_row_spacing(8);
    rejilla_formas.set_margin_start(12);
    rejilla_formas.set_margin_end(12);
    rejilla_formas.set_margin_bottom(12);

    let botones_forma: Rc<RefCell<Vec<(config::FormaCarpeta, gtk::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for (idx, &forma) in carpetas::TODAS.iter().enumerate() {
        let btn = gtk::Button::new();
        btn.add_css_class("tarjeta");
        btn.set_focus_on_click(false);
        if forma == a.forma_carpeta {
            btn.add_css_class("elegida");
        }
        let cont = gtk::Box::new(gtk::Orientation::Vertical, 4);
        cont.set_halign(gtk::Align::Center);
        cont.set_valign(gtk::Align::Center);
        let prev = carpetas::previsualizar(forma, 36);
        prev.set_halign(gtk::Align::Center);
        let nom = ui::etiqueta(forma.nombre(), "nombre");
        nom.set_halign(gtk::Align::Center);
        let desc = ui::etiqueta(forma.desc(), "desc");
        desc.set_halign(gtk::Align::Center);
        cont.append(&prev);
        cont.append(&nom);
        cont.append(&desc);
        btn.set_child(Some(&cont));
        rejilla_formas.attach(&btn, (idx % 3) as i32, (idx / 3) as i32, 1, 1);
        botones_forma.borrow_mut().push((forma, btn.clone()));

        let bfs = botones_forma.clone();
        btn.connect_clicked(move |_| {
            let mut a = config::cargar_ajustes();
            if a.forma_carpeta == forma {
                return;
            }
            a.forma_carpeta = forma;
            config::guardar_ajustes(&a);
            for (f, b) in bfs.borrow().iter() {
                if *f == forma {
                    b.add_css_class("elegida");
                } else {
                    b.remove_css_class("elegida");
                }
            }
            panel::repintar_todos();
        });
    }
    caja_forma.append(&rejilla_formas);
    m.cuerpo.append(&caja_forma);

    m.cuerpo.append(&fila_interruptor(
        "Modo respiro",
        "Barra lateral con letra más grande y más espacio entre los elementos, para que respire.",
        a.respiro,
        |v| {
            let mut a = config::cargar_ajustes();
            a.respiro = v;
            config::guardar_ajustes(&a);
            aplicar();
        },
    ));

    m.cuerpo.append(&fila_orden());
    m.cuerpo.append(&fila_interruptor(
        "Carpetas primero",
        "Las carpetas van delante de los archivos; si lo desactivas, se ordena todo junto.",
        a.carpetas_primero,
        |v| {
            let mut a = config::cargar_ajustes();
            a.carpetas_primero = v;
            config::guardar_ajustes(&a);
            panel::aplicar_orden_defecto();
        },
    ));

    m.cuerpo.append(&fila_explorador());

    let b = ui::boton_texto("Restablecer", "secundario");
    let bfs = botones_forma.clone();
    b.connect_clicked(move |_| {
        // «Restablecer» es solo de apariencia: no toca el explorador por defecto ni el orden.
        let act = config::cargar_ajustes();
        config::guardar_ajustes(&config::Ajustes {
            explorador_defecto: act.explorador_defecto,
            orden: act.orden,
            orden_inverso: act.orden_inverso,
            carpetas_primero: act.carpetas_primero,
            ..Default::default()
        });
        for (f, btn) in bfs.borrow().iter() {
            if *f == config::FormaCarpeta::Tema {
                btn.add_css_class("elegida");
            } else {
                btn.remove_css_class("elegida");
            }
        }
        carpetas::limpiar_cache();
        aplicar();
        refrescar_paleta();
        vigilar_fondo();
        panel::repintar_todos();
        ui::aviso("Apariencia restablecida");
    });
    m.botones.append(&b);
    m.boton_principal("Listo").connect_clicked({
        let m = Rc::downgrade(&m);
        move |_| {
            if let Some(m) = m.upgrade() {
                m.cerrar();
            }
        }
    });
}
