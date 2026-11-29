//! Primitivas de dibujo con cairo: cristal, texto, curvas suaves, chispas y medidores.
use gtk::{cairo, pango};

pub type C = (f64, f64, f64);
pub const TEXTO: C = (0.902, 0.890, 0.961);
pub const LAVANDA: C = (0.706, 0.745, 0.996);
pub const MALVA: C = (0.796, 0.651, 0.969);
pub const AZUL: C = (0.537, 0.706, 0.980);
pub const CIELO: C = (0.537, 0.863, 0.922);
pub const VERDE_AGUA: C = (0.580, 0.886, 0.835);
pub const VERDE: C = (0.651, 0.890, 0.631);
pub const AMARILLO: C = (0.976, 0.886, 0.686);

pub const FUENTE: &str = "JetBrains Mono";

pub fn rgba(cr: &cairo::Context, c: C, a: f64) {
    cr.set_source_rgba(c.0, c.1, c.2, a);
}

pub fn redondeado(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// Tarjeta de cristal: relleno translúcido, brillo superior, borde fino y sombra suave.
pub fn cristal(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64, tinte: C, brillo: f64) {
    // Sombra (unas capas difusas)
    for k in 1..=4 {
        let d = k as f64 * 2.0;
        redondeado(cr, x - d * 0.5, y + d * 0.8, w + d, h + d * 0.6, r + d);
        cr.set_source_rgba(0.0, 0.0, 0.02, 0.05);
        let _ = cr.fill();
    }
    redondeado(cr, x, y, w, h, r);
    cr.set_source_rgba(0.110, 0.094, 0.157, 0.42);
    let _ = cr.fill_preserve();
    // Tinte radial en la esquina superior izquierda
    let g = cairo::RadialGradient::new(x + w * 0.15, y, 0.0, x + w * 0.15, y, w.max(h) * 0.8);
    g.add_color_stop_rgba(0.0, tinte.0, tinte.1, tinte.2, 0.10 + brillo * 0.25);
    g.add_color_stop_rgba(1.0, tinte.0, tinte.1, tinte.2, 0.0);
    let _ = cr.set_source(&g);
    let _ = cr.fill_preserve();
    // Brillo especular arriba
    let g = cairo::LinearGradient::new(0.0, y, 0.0, y + h);
    g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.12);
    g.add_color_stop_rgba(0.45, 1.0, 1.0, 1.0, 0.02);
    g.add_color_stop_rgba(0.55, 1.0, 1.0, 1.0, 0.0);
    g.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.03);
    let _ = cr.set_source(&g);
    let _ = cr.fill();
    // Borde
    redondeado(cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0, r);
    if brillo > 0.01 {
        cr.set_source_rgba(tinte.0, tinte.1, tinte.2, 0.16 + 0.6 * brillo);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
    }
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    // Línea especular superior
    cr.move_to(x + r, y + 1.5);
    cr.line_to(x + w - r, y + 1.5);
    let g = cairo::LinearGradient::new(x, 0.0, x + w, 0.0);
    g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.0);
    g.add_color_stop_rgba(0.3, 1.0, 1.0, 1.0, 0.30);
    g.add_color_stop_rgba(0.7, 1.0, 1.0, 1.0, 0.18);
    g.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    let _ = cr.set_source(&g);
    let _ = cr.stroke();
}

thread_local! {
    /// Descripciones de fuente ya analizadas, por (tamaño×10, peso)
    static FUENTES: std::cell::RefCell<std::collections::HashMap<(i32, String), pango::FontDescription>> = Default::default();
}

pub fn capa(cr: &cairo::Context, markup: &str, tam: f64, peso: &str) -> pango::Layout {
    let l = pangocairo::functions::create_layout(cr);
    FUENTES.with(|f| {
        let mut f = f.borrow_mut();
        let fd = f.entry(((tam * 10.0) as i32, peso.to_string())).or_insert_with(|| pango::FontDescription::from_string(&format!("{FUENTE} {peso} {tam}")));
        l.set_font_description(Some(fd));
    });
    if markup.contains('<') || markup.contains('&') {
        l.set_markup(markup);
    } else {
        l.set_text(markup);
    }
    l
}

/// Texto alineado (`alin` 0 = izquierda, 0,5 = centro, 1 = derecha) centrado en vertical en `cy`.
/// Devuelve (ancho, alto).
#[allow(clippy::too_many_arguments)]
pub fn texto(cr: &cairo::Context, x: f64, cy: f64, markup: &str, tam: f64, peso: &str, c: C, a: f64, alin: f64, ancho: Option<f64>) -> (f64, f64) {
    let l = capa(cr, markup, tam, peso);
    if let Some(w) = ancho {
        l.set_width((w.max(1.0) * pango::SCALE as f64) as i32);
        l.set_ellipsize(pango::EllipsizeMode::End);
    }
    let (w, h) = l.pixel_size();
    let (w, h) = (w as f64, h as f64);
    cr.move_to((x - w * alin).round(), (cy - h / 2.0).round());
    rgba(cr, c, a);
    pangocairo::functions::show_layout(cr, &l);
    (w, h)
}

pub fn medir(cr: &cairo::Context, markup: &str, tam: f64, peso: &str) -> (f64, f64) {
    let (w, h) = capa(cr, markup, tam, peso).pixel_size();
    (w as f64, h as f64)
}

pub fn esc(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

/// Trazo suave (Catmull-Rom → Bézier) por los puntos.
pub fn curva(cr: &cairo::Context, p: &[(f64, f64)]) {
    if p.is_empty() {
        return;
    }
    cr.move_to(p[0].0, p[0].1);
    if p.len() == 1 {
        cr.line_to(p[0].0 + 1.0, p[0].1);
        return;
    }
    for i in 0..p.len() - 1 {
        let p0 = if i == 0 { p[0] } else { p[i - 1] };
        let p1 = p[i];
        let p2 = p[i + 1];
        let p3 = if i + 2 < p.len() { p[i + 2] } else { p2 };
        let t = 0.18;
        let c1 = (p1.0 + (p2.0 - p0.0) * t, p1.1 + (p2.1 - p0.1) * t);
        let c2 = (p2.0 - (p3.0 - p1.0) * t, p2.1 - (p3.1 - p1.1) * t);
        // Sin sobrepasar en horizontal…
        let c1x = c1.0.clamp(p1.0, p2.0);
        let c2x = c2.0.clamp(p1.0, p2.0);
        // Ni en vertical: sin picos falsos por encima o por debajo de los datos
        let (ya, yb) = (p1.1.min(p2.1), p1.1.max(p2.1));
        cr.curve_to(c1x, c1.1.clamp(ya, yb), c2x, c2.1.clamp(ya, yb), p2.0, p2.1);
    }
}

/// Reduce puntos a uno por píxel aproximadamente (media por cubeta).
pub fn reducir(p: &[(f64, f64)], ancho: f64) -> Vec<(f64, f64)> {
    let max = (ancho / 2.0).max(8.0) as usize;
    if p.len() <= max {
        return p.to_vec();
    }
    let paso = p.len() as f64 / max as f64;
    (0..max)
        .map(|k| {
            let a = (k as f64 * paso) as usize;
            let b = (((k + 1) as f64 * paso) as usize).min(p.len()).max(a + 1);
            let tr = &p[a..b];
            let n = tr.len() as f64;
            (tr.iter().map(|q| q.0).sum::<f64>() / n, tr.iter().map(|q| q.1).sum::<f64>() / n)
        })
        .collect()
}

/// Línea con relleno degradado bajo ella.
pub fn linea_rellena(cr: &cairo::Context, pts: &[(f64, f64)], base: f64, top: f64, c: C, grosor: f64) {
    if pts.is_empty() {
        return;
    }
    curva(cr, pts);
    cr.line_to(pts.last().unwrap().0, base);
    cr.line_to(pts[0].0, base);
    cr.close_path();
    let g = cairo::LinearGradient::new(0.0, top, 0.0, base);
    g.add_color_stop_rgba(0.0, c.0, c.1, c.2, 0.32);
    g.add_color_stop_rgba(1.0, c.0, c.1, c.2, 0.0);
    let _ = cr.set_source(&g);
    let _ = cr.fill();
    // Halo y trazo
    curva(cr, pts);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_width(grosor + 4.0);
    rgba(cr, c, 0.12);
    let _ = cr.stroke_preserve();
    cr.set_line_width(grosor);
    let g = cairo::LinearGradient::new(pts[0].0, 0.0, pts.last().unwrap().0, 0.0);
    g.add_color_stop_rgba(0.0, c.0, c.1, c.2, 0.55);
    g.add_color_stop_rgba(1.0, c.0, c.1, c.2, 1.0);
    let _ = cr.set_source(&g);
    let _ = cr.stroke();
}

/// Punto brillante (último valor), con pulso opcional 0..1.
pub fn punto(cr: &cairo::Context, x: f64, y: f64, c: C, pulso: f64) {
    use std::f64::consts::TAU;
    if pulso > 0.0 {
        cr.arc(x, y, 4.0 + 10.0 * (1.0 - pulso), 0.0, TAU);
        rgba(cr, c, 0.45 * pulso);
        let _ = cr.fill();
    }
    let g = cairo::RadialGradient::new(x, y, 0.0, x, y, 10.0);
    g.add_color_stop_rgba(0.0, c.0, c.1, c.2, 0.55);
    g.add_color_stop_rgba(1.0, c.0, c.1, c.2, 0.0);
    let _ = cr.set_source(&g);
    cr.arc(x, y, 10.0, 0.0, TAU);
    let _ = cr.fill();
    cr.arc(x, y, 3.5, 0.0, TAU);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    let _ = cr.fill_preserve();
    rgba(cr, c, 1.0);
    cr.set_line_width(1.5);
    let _ = cr.stroke();
}

/// Medidor semicircular con arco degradado; `f` en 0..1.
pub fn medidor(cr: &cairo::Context, cx: f64, cy: f64, r: f64, f: f64, c1: C, c2: C) {
    use std::f64::consts::PI;
    let (a0, a1) = (PI * 0.8, PI * 2.2);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_width(9.0);
    cr.arc(cx, cy, r, a0, a1);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
    let _ = cr.stroke();
    let f = f.clamp(0.0, 1.0);
    if f > 0.001 {
        let af = a0 + (a1 - a0) * f;
        let g = cairo::LinearGradient::new(cx - r, cy, cx + r, cy);
        g.add_color_stop_rgba(0.0, c1.0, c1.1, c1.2, 1.0);
        g.add_color_stop_rgba(1.0, c2.0, c2.1, c2.2, 1.0);
        cr.set_line_width(14.0);
        cr.arc(cx, cy, r, a0, af);
        rgba(cr, c2, 0.14);
        let _ = cr.stroke();
        cr.set_line_width(9.0);
        cr.arc(cx, cy, r, a0, af);
        let _ = cr.set_source(&g);
        let _ = cr.stroke();
        // Brillo en la punta
        let (px, py) = (cx + r * af.cos(), cy + r * af.sin());
        cr.arc(px, py, 3.0, 0.0, 2.0 * PI);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
        let _ = cr.fill();
    }
}

/// Interruptor dibujado; `f` 0 = apagado, 1 = encendido (animable).
pub fn interruptor(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, f: f64) {
    redondeado(cr, x, y, w, h, h / 2.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
    let _ = cr.fill_preserve();
    if f > 0.0 {
        let g = cairo::LinearGradient::new(x, 0.0, x + w, 0.0);
        g.add_color_stop_rgba(0.0, AZUL.0, AZUL.1, AZUL.2, f);
        g.add_color_stop_rgba(1.0, MALVA.0, MALVA.1, MALVA.2, f);
        let _ = cr.set_source(&g);
        let _ = cr.fill_preserve();
    }
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.16 + 0.2 * f);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    let d = h - 6.0;
    let kx = x + 3.0 + (w - 6.0 - d) * f;
    // Sombra del pomo
    cr.arc(kx + d / 2.0, y + 3.0 + d / 2.0 + 1.5, d / 2.0, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.3);
    let _ = cr.fill();
    cr.arc(kx + d / 2.0, y + 3.0 + d / 2.0, d / 2.0, 0.0, std::f64::consts::TAU);
    let g = cairo::LinearGradient::new(0.0, y, 0.0, y + h);
    g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 1.0);
    g.add_color_stop_rgba(1.0, 0.90, 0.90, 0.96, 1.0);
    let _ = cr.set_source(&g);
    let _ = cr.fill();
}
