//! Panel: baldosas fijadas por el usuario. Número con chispa, medidor,
//! interruptor que publica órdenes, o texto. Todo dibujado a mano, con
//! entrada en muelle escalonada y números que se deslizan al nuevo valor.
use super::anim::{self, Latido, Tween, reloj};
use super::config::{Baldosa, TipoBaldosa};
use super::pintar as p;
use super::*;
use gtk::cairo;
use std::cell::Cell;

const ANCHO: i32 = 250;
const ALTO: i32 = 160;

pub(crate) struct Partes {
    pub pila: gtk::Stack,
    pub flujo: gtk::FlowBox,
    pub baldosas: RefCell<Vec<Rc<Ficha>>>,
}

pub(crate) struct Ficha {
    /// Índice en `cfg.baldosas`
    k: usize,
    cfg: Baldosa,
    da: gtk::DrawingArea,
    nacido: f64,
    valor: Cell<Tween>,
    interr: Cell<Tween>,
    encendido: Cell<Option<bool>>,
    texto: RefCell<String>,
    t_msg: Cell<f64>,
    hora: RefCell<String>,
    hover: Cell<Option<(f64, f64)>>,
    lat: OnceCell<Latido>,
}

pub(crate) fn construir() -> (gtk::Widget, Partes) {
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 14);
    caja.add_css_class("mq-pagina");
    let h1 = etiqueta("Panel", &["mq-h1"]);
    h1.set_xalign(0.0);
    caja.append(&h1);
    let sub = etiqueta("Fija temas desde el Explorador con «Fijar en el panel». Clic derecho en una baldosa para editarla.", &["mq-sub"]);
    sub.set_xalign(0.0);
    sub.set_wrap(true);
    caja.append(&sub);

    let flujo = gtk::FlowBox::new();
    flujo.set_selection_mode(gtk::SelectionMode::None);
    flujo.set_homogeneous(true);
    flujo.set_min_children_per_line(1);
    flujo.set_max_children_per_line(12);
    flujo.set_column_spacing(6);
    flujo.set_row_spacing(6);
    flujo.set_valign(gtk::Align::Start);
    let sc = gtk::ScrolledWindow::new();
    sc.set_hscrollbar_policy(gtk::PolicyType::Never);
    sc.set_vexpand(true);
    sc.set_child(Some(&flujo));

    let vacio = gtk::Box::new(gtk::Orientation::Vertical, 10);
    vacio.set_valign(gtk::Align::Center);
    vacio.set_halign(gtk::Align::Center);
    vacio.add_css_class("mq-vacio");
    vacio.append(&etiqueta(G_PANEL, &["mq-icono", "mq-vacio-ico"]));
    vacio.append(&etiqueta("Tu panel está vacío", &["mq-titulo"]));
    vacio.append(&etiqueta("Elige un tema en el Explorador y pulsa  «Fijar en el panel»", &["mq-sub"]));

    let pila = gtk::Stack::new();
    pila.set_transition_type(gtk::StackTransitionType::Crossfade);
    pila.add_named(&vacio, Some("vacio"));
    pila.add_named(&sc, Some("fichas"));
    pila.set_vexpand(true);
    caja.append(&pila);
    (caja.upcast(), Partes { pila, flujo, baldosas: RefCell::new(vec![]) })
}

pub(crate) fn enlazar(v: &Rc<Vista>) {
    reconstruir(v);
}

pub(crate) fn reconstruir(v: &Rc<Vista>) {
    let f = &v.pan.flujo;
    f.remove_all();
    v.pan.baldosas.borrow_mut().clear();
    let lista: Vec<(usize, Baldosa)> = {
        let e = v.e.borrow();
        e.cfg.baldosas.iter().enumerate().filter(|(_, b)| b.broker.is_empty() || b.broker == e.broker).map(|(k, b)| (k, b.clone())).collect()
    };
    v.pan.pila.set_visible_child_name(if lista.is_empty() { "vacio" } else { "fichas" });
    let t = reloj();
    for (orden, (k, b)) in lista.into_iter().enumerate() {
        let ficha = crear_ficha(v, k, b, t + orden as f64 * 0.06);
        f.insert(&ficha.da, -1);
        v.pan.baldosas.borrow_mut().push(ficha);
    }
    mensajes(v, &HashSet::new());
}

fn crear_ficha(v: &Rc<Vista>, k: usize, cfg: Baldosa, nacido: f64) -> Rc<Ficha> {
    let da = gtk::DrawingArea::new();
    da.set_content_width(ANCHO);
    da.set_content_height(ALTO);
    da.add_css_class("mq-ficha");
    let f = Rc::new(Ficha {
        k,
        cfg,
        da: da.clone(),
        nacido,
        valor: Cell::new(Tween::new(f64::NAN)),
        interr: Cell::new(Tween::new(0.0)),
        encendido: Cell::new(None),
        texto: RefCell::new(String::new()),
        t_msg: Cell::new(-10.0),
        hora: RefCell::new(String::new()),
        hover: Cell::new(None),
        lat: OnceCell::new(),
    });
    let w = Rc::downgrade(&f);
    let lat = Latido::new(&da, move || {
        let Some(f) = w.upgrade() else { return false };
        let t = reloj();
        t - f.nacido < 1.4 || f.valor.get().activo(t) || f.interr.get().activo(t) || t - f.t_msg.get() < 0.9
    });
    let _ = f.lat.set(lat);
    {
        let f2 = Rc::downgrade(&f);
        let v2 = Rc::downgrade(v);
        da.set_draw_func(move |_, cr, w, h| {
            if let (Some(f), Some(v)) = (f2.upgrade(), v2.upgrade()) {
                dibujar(&v, &f, cr, w as f64, h as f64);
            }
        });
    }
    {
        let f2 = Rc::downgrade(&f);
        da.connect_map(move |_| {
            if let Some(f) = f2.upgrade() {
                f.despertar();
            }
        });
    }
    let mov = gtk::EventControllerMotion::new();
    {
        let f2 = Rc::downgrade(&f);
        mov.connect_motion(move |_, x, y| {
            if let Some(f) = f2.upgrade() {
                f.hover.set(Some((x, y)));
                f.da.queue_draw();
            }
        });
        let f2 = Rc::downgrade(&f);
        mov.connect_leave(move |_| {
            if let Some(f) = f2.upgrade() {
                f.hover.set(None);
                f.da.queue_draw();
            }
        });
    }
    da.add_controller(mov);
    let clic = gtk::GestureClick::new();
    clic.set_button(0);
    {
        let f2 = Rc::downgrade(&f);
        let v2 = Rc::downgrade(v);
        clic.connect_pressed(move |g, _, x, y| {
            let (Some(f), Some(v)) = (f2.upgrade(), v2.upgrade()) else { return };
            let w = f.da.width() as f64;
            let menu = g.current_button() == 3 || (x > w - 44.0 && y < 44.0);
            if menu {
                editor(&v, &f, x, y);
            } else if f.cfg.tipo == TipoBaldosa::Interruptor {
                conmutar(&v, &f);
            }
        });
    }
    da.add_controller(clic);
    f
}

impl Ficha {
    fn despertar(&self) {
        if let Some(l) = self.lat.get() {
            l.despertar();
        }
    }
}

/// Actualiza las baldosas cuyos temas recibieron mensajes (todas si `tocados` está vacío).
pub(crate) fn mensajes(v: &Rc<Vista>, tocados: &HashSet<String>) {
    let fichas = v.pan.baldosas.borrow();
    if fichas.is_empty() {
        return;
    }
    let e = v.e.borrow();
    let t = reloj();
    for f in fichas.iter() {
        let tocada = tocados.contains(&f.cfg.tema);
        if !tocados.is_empty() && !tocada {
            continue;
        }
        let Some(n) = e.arbol.por_ruta(&f.cfg.tema) else { continue };
        let Some(m) = &n.ultimo else { continue };
        let txt = datos::campo_texto(&m.payload, &f.cfg.campo).unwrap_or_default();
        *f.hora.borrow_mut() = datos::hora(m.t, false);
        match f.cfg.tipo {
            TipoBaldosa::Numero | TipoBaldosa::Medidor => {
                if let Some(x) = datos::escalar(&txt).or_else(|| n.serie(&f.cfg.campo).and_then(|s| s.pts.back().map(|q| q.1))) {
                    let mut tw = f.valor.get();
                    if tw.objetivo().is_nan() {
                        tw.fijar(x);
                    } else {
                        tw.ir(x, t);
                    }
                    f.valor.set(tw);
                }
            }
            TipoBaldosa::Interruptor => {
                let on = if txt == f.cfg.on {
                    Some(true)
                } else if txt == f.cfg.off {
                    Some(false)
                } else {
                    datos::booleano(&txt).or_else(|| txt.trim().parse::<f64>().ok().map(|x| x != 0.0))
                };
                if let Some(on) = on {
                    f.encendido.set(Some(on));
                    let mut tw = f.interr.get();
                    tw.ir(if on { 1.0 } else { 0.0 }, t);
                    f.interr.set(tw);
                }
            }
            TipoBaldosa::Texto => *f.texto.borrow_mut() = txt,
        }
        if tocada {
            f.t_msg.set(t);
        }
        f.despertar();
    }
}

fn conmutar(v: &Rc<Vista>, f: &Rc<Ficha>) {
    let nuevo = !f.encendido.get().unwrap_or(false);
    let tema = if f.cfg.tema_orden.trim().is_empty() { f.cfg.tema.clone() } else { f.cfg.tema_orden.trim().to_string() };
    let payload = if nuevo { f.cfg.on.clone() } else { f.cfg.off.clone() };
    let r = {
        let e = v.e.borrow();
        match &e.con {
            Some(c) => c.publicar(&tema, payload.into_bytes(), 1, false),
            None => Err("no hay conexión con el broker".into()),
        }
    };
    match r {
        Ok(()) => {
            // Respuesta inmediata; el estado real llegará con el siguiente mensaje
            f.encendido.set(Some(nuevo));
            let mut tw = f.interr.get();
            tw.ir(if nuevo { 1.0 } else { 0.0 }, reloj());
            f.interr.set(tw);
            f.despertar();
        }
        Err(err) => mostrar_aviso(v, &format!("No se pudo publicar en «{tema}»: {err}")),
    }
}

fn dibujar(v: &Rc<Vista>, f: &Ficha, cr: &cairo::Context, w: f64, h: f64) {
    let t = reloj();
    let edad = t - f.nacido;
    if edad < 0.0 {
        return;
    }
    let s = 0.82 + 0.18 * anim::muelle(edad);
    let alfa = (edad * 4.0).clamp(0.0, 1.0);
    cr.translate(w / 2.0, h / 2.0 + (1.0 - alfa) * 12.0);
    cr.scale(s, s);
    cr.translate(-w / 2.0, -h / 2.0);
    cr.push_group();
    let fl = anim::destello(t - f.t_msg.get(), 0.9);
    let tinte = match f.cfg.tipo {
        TipoBaldosa::Numero => p::CIELO,
        TipoBaldosa::Medidor => p::MALVA,
        TipoBaldosa::Interruptor => if f.encendido.get() == Some(true) { p::AZUL } else { p::LAVANDA },
        TipoBaldosa::Texto => p::VERDE,
    };
    let (x0, y0, cw, ch) = (8.0, 8.0, w - 16.0, h - 16.0);
    let hov = f.hover.get().is_some();
    p::cristal(cr, x0, y0, cw, ch, 18.0, tinte, fl * 0.6 + if hov { 0.08 } else { 0.0 });

    // Cabecera
    let titulo = if f.cfg.titulo.is_empty() { f.cfg.tema.rsplit('/').next().unwrap_or("").to_string() } else { f.cfg.titulo.clone() };
    p::texto(cr, x0 + 16.0, y0 + 20.0, &p::esc(&titulo), 10.0, "Bold", p::TEXTO, 0.95, 0.0, Some(cw - 60.0));
    let sub = if f.cfg.campo.is_empty() { f.cfg.tema.clone() } else { format!("{} · {}", f.cfg.tema, f.cfg.campo) };
    p::texto(cr, x0 + 16.0, y0 + 37.0, &p::esc(&sub), 7.5, "", p::TEXTO, 0.4, 0.0, Some(cw - 32.0));
    let en_menu = f.hover.get().is_some_and(|(x, y)| x > w - 44.0 && y < 44.0);
    if hov {
        p::redondeado(cr, x0 + cw - 34.0, y0 + 8.0, 24.0, 22.0, 8.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, if en_menu { 0.18 } else { 0.07 });
        let _ = cr.fill();
        p::texto(cr, x0 + cw - 22.0, y0 + 18.0, "⋯", 11.0, "Bold", p::TEXTO, 0.9, 0.5, None);
    } else {
        p::texto(cr, x0 + cw - 14.0, y0 + 20.0, &p::esc(&f.hora.borrow()), 7.5, "", p::TEXTO, 0.38, 1.0, None);
    }

    let e = v.e.borrow();
    let nodo = e.arbol.por_ruta(&f.cfg.tema);
    let val = f.valor.get().valor(t);
    let unidad = if f.cfg.unidad.is_empty() { String::new() } else { format!(" <span size='60%' alpha='60%'>{}</span>", p::esc(&f.cfg.unidad)) };
    match f.cfg.tipo {
        TipoBaldosa::Numero => {
            let txt = if val.is_nan() { "—".to_string() } else { datos::num(val) };
            p::texto(cr, x0 + 16.0, y0 + 70.0, &format!("{}{}", p::esc(&txt), unidad), 24.0, "ExtraBold", (1.0, 1.0, 1.0), 1.0, 0.0, Some(cw - 32.0));
            // Chispa
            if let Some(serie) = nodo.and_then(|n| n.serie(&f.cfg.campo)) {
                let n = serie.pts.len();
                let ult: Vec<(f64, f64)> = serie.pts.range(n.saturating_sub(60)..).copied().collect();
                if ult.len() >= 2 {
                    let (sx, sy, sw, sh) = (x0 + 14.0, y0 + ch - 44.0, cw - 28.0, 32.0);
                    let mn = ult.iter().map(|q| q.1).fold(f64::INFINITY, f64::min);
                    let mx = ult.iter().map(|q| q.1).fold(f64::NEG_INFINITY, f64::max);
                    let rango = if (mx - mn).abs() < 1e-9 { 1.0 } else { mx - mn };
                    let (ta, tb) = (ult[0].0, ult.last().unwrap().0.max(ult[0].0 + 1e-6));
                    let pts: Vec<(f64, f64)> = ult.iter().map(|&(tt, y)| (sx + (tt - ta) / (tb - ta) * sw, sy + sh - (y - mn) / rango * sh)).collect();
                    p::linea_rellena(cr, &pts, sy + sh, sy, tinte, 1.6);
                    if let Some(&(lx, ly)) = pts.last() {
                        p::punto(cr, lx, ly, tinte, fl);
                    }
                }
            }
        }
        TipoBaldosa::Medidor => {
            let (mn, mx) = (f.cfg.min, if f.cfg.max > f.cfg.min { f.cfg.max } else { f.cfg.min + 1.0 });
            let fr = if val.is_nan() { 0.0 } else { (val - mn) / (mx - mn) };
            let r = (cw.min(ch * 1.4) * 0.27).max(20.0);
            let (cx, cy) = (x0 + cw / 2.0, y0 + ch * 0.66);
            p::medidor(cr, cx, cy, r, fr, p::AZUL, p::MALVA);
            let txt = if val.is_nan() { "—".to_string() } else { datos::num(val) };
            p::texto(cr, cx, cy - 2.0, &format!("{}{}", p::esc(&txt), unidad), 15.0, "ExtraBold", (1.0, 1.0, 1.0), 1.0, 0.5, None);
            p::texto(cr, cx - r, cy + r * 0.75, &datos::num(mn), 7.5, "", p::TEXTO, 0.4, 0.5, None);
            p::texto(cr, cx + r, cy + r * 0.75, &datos::num(mx), 7.5, "", p::TEXTO, 0.4, 0.5, None);
        }
        TipoBaldosa::Interruptor => {
            let k = f.interr.get().valor(t);
            let estado = match f.encendido.get() {
                Some(true) => "Encendido",
                Some(false) => "Apagado",
                None => "Sin estado",
            };
            let c = if f.encendido.get() == Some(true) { p::AZUL } else { p::TEXTO };
            p::texto(cr, x0 + 16.0, y0 + ch * 0.62, estado, 15.0, "ExtraBold", c, if f.encendido.get() == Some(true) { 1.0 } else { 0.7 }, 0.0, None);
            let orden = if f.cfg.tema_orden.is_empty() { "Pulsa para conmutar".to_string() } else { format!("→ {}", f.cfg.tema_orden) };
            p::texto(cr, x0 + 16.0, y0 + ch - 18.0, &p::esc(&orden), 7.5, "", p::TEXTO, 0.38, 0.0, Some(cw - 32.0));
            let (sw, sh) = (62.0, 32.0);
            p::interruptor(cr, x0 + cw - 16.0 - sw, y0 + ch * 0.62 - sh / 2.0, sw, sh, k.clamp(0.0, 1.0));
        }
        TipoBaldosa::Texto => {
            let l = p::capa(cr, &p::esc(&f.texto.borrow()), 12.0, "Bold");
            l.set_width(((cw - 32.0) * gtk::pango::SCALE as f64) as i32);
            l.set_wrap(gtk::pango::WrapMode::WordChar);
            l.set_height(-3);
            l.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let (_, lh) = l.pixel_size();
            cr.move_to(x0 + 16.0, y0 + 52.0 + ((ch - 70.0 - lh as f64) / 2.0).max(0.0));
            p::rgba(cr, (1.0, 1.0, 1.0), 0.95);
            pangocairo::functions::show_layout(cr, &l);
        }
    }
    drop(e);
    let _ = cr.pop_group_to_source();
    let _ = cr.paint_with_alpha(alfa);
}

/// Fija un tema (y campo) como baldosa nueva, eligiendo el tipo más adecuado.
pub(crate) fn fijar(v: &Rc<Vista>, tema: &str, campo: &str) {
    let b = {
        let e = v.e.borrow();
        let n = e.arbol.por_ruta(tema);
        let txt = n.and_then(|n| n.ultimo.as_ref()).and_then(|m| datos::campo_texto(&m.payload, campo)).unwrap_or_default();
        let tipo = if datos::booleano(&txt).is_some() {
            TipoBaldosa::Interruptor
        } else if datos::escalar(&txt).is_some() || n.is_some_and(|n| n.serie(campo).is_some()) {
            TipoBaldosa::Numero
        } else {
            TipoBaldosa::Texto
        };
        let (on, off) = match txt.trim() {
            "true" | "false" => ("true", "false"),
            "on" | "off" => ("on", "off"),
            "1" | "0" => ("1", "0"),
            _ => ("ON", "OFF"),
        };
        let rango = n.and_then(|n| n.serie(campo)).map(|s| {
            let mx = s.pts.iter().map(|q| q.1).fold(f64::NEG_INFINITY, f64::max);
            let mn = s.pts.iter().map(|q| q.1).fold(f64::INFINITY, f64::min);
            (mn.min(0.0), if mx > 0.0 { (mx * 1.5).ceil() } else { 100.0 })
        });
        let hoja = tema.rsplit('/').next().unwrap_or(tema);
        Baldosa {
            broker: e.broker.clone(),
            tema: tema.to_string(),
            campo: campo.to_string(),
            titulo: if campo.is_empty() { hoja.to_string() } else { format!("{hoja} · {campo}") },
            tipo,
            min: rango.map(|r| r.0).unwrap_or(0.0),
            max: rango.map(|r| r.1).unwrap_or(100.0),
            on: on.into(),
            off: off.into(),
            ..Baldosa::default()
        }
    };
    {
        let mut e = v.e.borrow_mut();
        if e.cfg.baldosas.iter().any(|x| x.tema == b.tema && x.campo == b.campo && x.broker == b.broker) {
            return;
        }
        e.cfg.baldosas.push(b);
    }
    guardar(v);
    reconstruir(v);
}

// ── Editor de baldosa ───────────────────────────────────────────────────────

fn editor(v: &Rc<Vista>, f: &Rc<Ficha>, x: f64, y: f64) {
    let b = f.cfg.clone();
    let pop = gtk::Popover::new();
    pop.add_css_class("mq-pop");
    pop.set_has_arrow(false);
    pop.set_parent(&f.da);
    pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 12);
    caja.add_css_class("mq-panel");
    caja.append(&super::titulo(G_PANEL, "Baldosa"));
    let r = gtk::Grid::new();
    r.set_row_spacing(8);
    r.set_column_spacing(10);
    let ent = |t: &str, ph: &str| {
        let e = gtk::Entry::new();
        e.set_text(t);
        e.set_placeholder_text(Some(ph));
        e.add_css_class("mq-entrada");
        e.set_hexpand(true);
        e
    };
    let fila = |n: i32, et: &str, w: &gtk::Widget| {
        let l = etiqueta(et, &["mq-form-et"]);
        l.set_xalign(1.0);
        r.attach(&l, 0, n, 1, 1);
        r.attach(w, 1, n, 1, 1);
    };
    let titulo_e = ent(&b.titulo, "automático");
    let tema = ent(&b.tema, "casa/salon/temperatura");
    let campo = ent(&b.campo, "vacío = payload entero");
    let tipo = gtk::DropDown::from_strings(&["Número", "Medidor", "Interruptor", "Texto"]);
    tipo.add_css_class("mq-desplegable");
    tipo.set_selected(match b.tipo {
        TipoBaldosa::Numero => 0,
        TipoBaldosa::Medidor => 1,
        TipoBaldosa::Interruptor => 2,
        TipoBaldosa::Texto => 3,
    });
    let unidad = ent(&b.unidad, "°C, %, W…");
    let min = gtk::SpinButton::with_range(-1e9, 1e9, 1.0);
    min.set_value(b.min);
    min.set_digits(1);
    min.add_css_class("mq-entrada");
    let max = gtk::SpinButton::with_range(-1e9, 1e9, 1.0);
    max.set_value(b.max);
    max.set_digits(1);
    max.add_css_class("mq-entrada");
    let orden = ent(&b.tema_orden, "vacío = el mismo tema");
    let on = ent(&b.on, "ON");
    let off = ent(&b.off, "OFF");
    fila(0, "Título", titulo_e.upcast_ref());
    fila(1, "Tema", tema.upcast_ref());
    fila(2, "Campo JSON", campo.upcast_ref());
    fila(3, "Tipo", tipo.upcast_ref());
    fila(4, "Unidad", unidad.upcast_ref());
    fila(5, "Mínimo", min.upcast_ref());
    fila(6, "Máximo", max.upcast_ref());
    fila(7, "Tema de orden", orden.upcast_ref());
    fila(8, "Payload ON", on.upcast_ref());
    fila(9, "Payload OFF", off.upcast_ref());
    caja.append(&r);
    // Mostrar solo los campos que aplican al tipo
    let ajustar = {
        let r = r.clone();
        move |sel: u32| {
            let vis = |fila: i32, si: bool| {
                for c in 0..2 {
                    if let Some(w) = r.child_at(c, fila) {
                        w.set_visible(si);
                    }
                }
            };
            vis(4, sel <= 1);
            vis(5, sel == 1);
            vis(6, sel == 1);
            for k in 7..=9 {
                vis(k, sel == 2);
            }
        }
    };
    ajustar(tipo.selected());
    tipo.connect_selected_notify(move |d| ajustar(d.selected()));

    let botones = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let borrar = boton_texto("\u{f1f8}", "Quitar", "mq-boton");
    borrar.add_css_class("peligro");
    let hueco = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    hueco.set_hexpand(true);
    let guardar_b = boton_texto("\u{f00c}", "Guardar", "mq-go");
    botones.append(&borrar);
    botones.append(&hueco);
    botones.append(&guardar_b);
    caja.append(&botones);
    pop.set_child(Some(&caja));
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    let k = f.k;
    {
        let v2 = v.clone();
        let p = pop.clone();
        borrar.connect_clicked(move |_| {
            {
                let mut e = v2.e.borrow_mut();
                if k < e.cfg.baldosas.len() {
                    e.cfg.baldosas.remove(k);
                }
            }
            guardar(&v2);
            p.popdown();
            reconstruir(&v2);
        });
    }
    {
        let v2 = v.clone();
        let p = pop.clone();
        guardar_b.connect_clicked(move |_| {
            {
                let mut e = v2.e.borrow_mut();
                if let Some(x) = e.cfg.baldosas.get_mut(k) {
                    x.titulo = titulo_e.text().trim().to_string();
                    x.tema = tema.text().trim().to_string();
                    x.campo = campo.text().trim().to_string();
                    x.tipo = match tipo.selected() {
                        1 => TipoBaldosa::Medidor,
                        2 => TipoBaldosa::Interruptor,
                        3 => TipoBaldosa::Texto,
                        _ => TipoBaldosa::Numero,
                    };
                    x.unidad = unidad.text().trim().to_string();
                    x.min = min.value();
                    x.max = max.value();
                    x.tema_orden = orden.text().trim().to_string();
                    x.on = on.text().to_string();
                    x.off = off.text().to_string();
                }
            }
            guardar(&v2);
            p.popdown();
            reconstruir(&v2);
        });
    }
    pop.popup();
}
