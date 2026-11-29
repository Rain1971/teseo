//! Explorador: suscripciones, árbol de temas dibujado a mano (con destellos al
//! llegar mensajes), visor del mensaje, historial y gráfica en vivo.
use super::anim::{self, Latido, Tween, reloj};
use super::config::Suscripcion;
use super::datos::{self, Contenido};
use super::pintar::{self as p, C};
use super::*;
use gtk::{cairo, gdk};
use std::cell::Cell;

const FILA: f64 = 28.0;
const SANGRIA: f64 = 16.0;

pub(crate) struct Partes {
    // Árbol
    pub arbol: gtk::DrawingArea,
    pub adj: gtk::Adjustment,
    pub barra: gtk::Scrollbar,
    pub filtro: gtk::SearchEntry,
    pub num_temas: gtk::Label,
    pub subs: gtk::FlowBox,
    pub sub_entrada: gtk::Entry,
    pub sub_qos: gtk::DropDown,
    hover: Cell<Option<usize>>,
    scroll_obj: Cell<f64>,
    moviendo: Cell<bool>,
    t_alternar: Cell<f64>,
    // Mensaje
    pub msg_tema: gtk::Label,
    pub msg_meta: gtk::Box,
    pub msg_pila: gtk::Stack,
    pub msg_texto: gtk::TextView,
    pub en_vivo: gtk::Button,
    pub copiar: gtk::Button,
    pub fijar: gtk::Button,
    pub publicar_aqui: gtk::Button,
    // Historial
    pub historial: gtk::ListBox,
    pub hist_cuenta: gtk::Label,
    // Gráfica
    pub grafica: gtk::DrawingArea,
    pub campos: gtk::DropDown,
    pub campos_modelo: gtk::StringList,
    campos_lista: RefCell<Vec<String>>,
    campos_guardia: Cell<bool>,
    pub ventanas: Vec<(f64, gtk::ToggleButton)>,
    y_rango: Cell<(f64, f64)>,
    y_tema: Cell<Option<usize>>,
    ultimo: Cell<Tween>,
    puntero: Cell<Option<(f64, f64)>>,
}

pub(crate) fn construir() -> (gtk::Widget, Partes) {
    let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.add_css_class("mq-paned");
    paned.set_position(400);
    paned.set_shrink_start_child(false);
    paned.set_shrink_end_child(false);
    paned.set_wide_handle(true);

    // ── Columna izquierda: árbol ──
    let izq = tarjeta(gtk::Orientation::Vertical, 10);
    izq.set_size_request(300, -1);
    let cab = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let t = titulo(G_ARBOL, "Temas");
    t.set_hexpand(true);
    let num_temas = etiqueta("0", &["mq-chip"]);
    cab.append(&t);
    cab.append(&num_temas);
    izq.append(&cab);

    // Suscripciones
    let subs = gtk::FlowBox::new();
    subs.add_css_class("mq-subs");
    subs.set_selection_mode(gtk::SelectionMode::None);
    subs.set_max_children_per_line(20);
    subs.set_column_spacing(6);
    subs.set_row_spacing(6);
    izq.append(&subs);
    let fila_sub = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let sub_entrada = gtk::Entry::new();
    sub_entrada.set_placeholder_text(Some("Suscribirse a… (p. ej. casa/#)"));
    sub_entrada.add_css_class("mq-entrada");
    sub_entrada.set_hexpand(true);
    let sub_qos = gtk::DropDown::from_strings(&["QoS 0", "QoS 1", "QoS 2"]);
    sub_qos.add_css_class("mq-desplegable");
    let sub_mas = boton_icono(G_MAS, "Añadir suscripción");
    fila_sub.append(&sub_entrada);
    fila_sub.append(&sub_qos);
    fila_sub.append(&sub_mas);
    izq.append(&fila_sub);

    let filtro = gtk::SearchEntry::new();
    filtro.set_placeholder_text(Some("Filtrar temas"));
    filtro.add_css_class("mq-entrada");
    izq.append(&filtro);

    let caja_arbol = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    caja_arbol.add_css_class("mq-hundido");
    caja_arbol.set_vexpand(true);
    let arbol = gtk::DrawingArea::new();
    arbol.set_hexpand(true);
    arbol.set_vexpand(true);
    arbol.set_focusable(true);
    arbol.set_can_focus(true);
    let adj = gtk::Adjustment::new(0.0, 0.0, 0.0, FILA, FILA * 10.0, 0.0);
    let barra = gtk::Scrollbar::new(gtk::Orientation::Vertical, Some(&adj));
    caja_arbol.append(&arbol);
    caja_arbol.append(&barra);
    izq.append(&caja_arbol);

    // ── Columna derecha ──
    let der = gtk::Paned::new(gtk::Orientation::Vertical);
    der.set_position(300);
    der.set_wide_handle(true);
    der.set_shrink_start_child(false);
    der.set_shrink_end_child(false);

    // Mensaje
    let msg = tarjeta(gtk::Orientation::Vertical, 10);
    msg.set_size_request(-1, 170);
    let mc = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let msg_tema = etiqueta("Selecciona un tema", &["mq-tema"]);
    msg_tema.set_xalign(0.0);
    msg_tema.set_hexpand(true);
    msg_tema.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    msg_tema.set_selectable(true);
    let en_vivo = boton_texto(G_HISTORIA, "Histórico · volver a en vivo", "mq-boton");
    en_vivo.add_css_class("aviso");
    en_vivo.set_visible(false);
    let copiar = boton_icono(G_COPIAR, "Copiar el payload");
    let publicar_aqui = boton_icono(G_ENVIAR, "Publicar en este tema");
    let fijar = boton_texto(G_CHINCHETA, "Fijar en el panel", "mq-boton");
    for b in [&copiar, &publicar_aqui] {
        b.set_sensitive(false);
    }
    fijar.set_sensitive(false);
    for w in [en_vivo.upcast_ref::<gtk::Widget>(), copiar.upcast_ref(), publicar_aqui.upcast_ref(), fijar.upcast_ref()] {
        w.set_valign(gtk::Align::Center);
    }
    mc.append(&msg_tema);
    mc.append(&en_vivo);
    mc.append(&copiar);
    mc.append(&publicar_aqui);
    mc.append(&fijar);
    msg.append(&mc);
    let msg_meta = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    msg.append(&msg_meta);
    let msg_texto = gtk::TextView::new();
    msg_texto.set_editable(false);
    msg_texto.set_cursor_visible(false);
    msg_texto.set_monospace(true);
    msg_texto.set_wrap_mode(gtk::WrapMode::WordChar);
    msg_texto.add_css_class("mq-codigo");
    msg_texto.set_left_margin(12);
    msg_texto.set_right_margin(12);
    msg_texto.set_top_margin(10);
    msg_texto.set_bottom_margin(10);
    crear_etiquetas(&msg_texto.buffer());
    let sc = gtk::ScrolledWindow::new();
    sc.set_vexpand(true);
    sc.set_child(Some(&msg_texto));
    sc.add_css_class("mq-hundido");
    let vacio = gtk::Box::new(gtk::Orientation::Vertical, 8);
    vacio.set_valign(gtk::Align::Center);
    vacio.append(&etiqueta(G_ARBOL, &["mq-icono", "mq-vacio-ico"]));
    vacio.append(&etiqueta("Elige un tema del árbol para ver sus mensajes", &["mq-sub"]));
    let msg_pila = gtk::Stack::new();
    msg_pila.set_transition_type(gtk::StackTransitionType::Crossfade);
    msg_pila.set_transition_duration(160);
    msg_pila.add_named(&vacio, Some("vacio"));
    msg_pila.add_named(&sc, Some("texto"));
    msg_pila.set_vexpand(true);
    msg.append(&msg_pila);
    der.set_start_child(Some(&msg));

    // Abajo: gráfica + historial
    let abajo = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let gc = tarjeta(gtk::Orientation::Vertical, 8);
    gc.set_hexpand(true);
    let gcab = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let gt = titulo(G_GRAFICA, "Gráfica");
    gt.set_hexpand(true);
    gcab.append(&gt);
    let campos_modelo = gtk::StringList::new(&[]);
    let campos = gtk::DropDown::new(Some(campos_modelo.clone()), None::<gtk::Expression>);
    campos.add_css_class("mq-desplegable");
    campos.set_tooltip_text(Some("Campo numérico"));
    gcab.append(&campos);
    let seg = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    seg.add_css_class("mq-seg");
    seg.add_css_class("mini");
    let mut ventanas = vec![];
    let mut primero: Option<gtk::ToggleButton> = None;
    for (s, txt) in [(60.0, "1 min"), (300.0, "5 min"), (900.0, "15 min")] {
        let b = gtk::ToggleButton::with_label(txt);
        b.add_css_class("mq-pestana");
        if let Some(p) = &primero {
            b.set_group(Some(p));
        } else {
            b.set_active(true);
            primero = Some(b.clone());
        }
        seg.append(&b);
        ventanas.push((s, b));
    }
    gcab.append(&seg);
    gc.append(&gcab);
    let grafica = gtk::DrawingArea::new();
    grafica.set_vexpand(true);
    grafica.set_hexpand(true);
    grafica.set_content_height(160);
    gc.append(&grafica);
    abajo.append(&gc);

    let hc = tarjeta(gtk::Orientation::Vertical, 8);
    hc.set_size_request(330, -1);
    let hcab = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let ht = titulo(G_HISTORIA, "Historial");
    ht.set_hexpand(true);
    let hist_cuenta = etiqueta("", &["mq-chip"]);
    hcab.append(&ht);
    hcab.append(&hist_cuenta);
    hc.append(&hcab);
    let historial = gtk::ListBox::new();
    historial.add_css_class("mq-lista");
    historial.set_selection_mode(gtk::SelectionMode::Single);
    let hs = gtk::ScrolledWindow::new();
    hs.set_hscrollbar_policy(gtk::PolicyType::Never);
    hs.set_vexpand(true);
    hs.set_child(Some(&historial));
    hc.append(&hs);
    abajo.append(&hc);
    der.set_end_child(Some(&abajo));

    paned.set_start_child(Some(&izq));
    paned.set_end_child(Some(&der));

    let partes = Partes {
        arbol,
        adj,
        barra,
        filtro,
        num_temas,
        subs,
        sub_entrada,
        sub_qos,
        hover: Cell::new(None),
        scroll_obj: Cell::new(0.0),
        moviendo: Cell::new(false),
        t_alternar: Cell::new(-10.0),
        msg_tema,
        msg_meta,
        msg_pila,
        msg_texto,
        en_vivo,
        copiar,
        fijar,
        publicar_aqui,
        historial,
        hist_cuenta,
        grafica,
        campos,
        campos_modelo,
        campos_lista: RefCell::new(vec![]),
        campos_guardia: Cell::new(false),
        ventanas,
        y_rango: Cell::new((0.0, 1.0)),
        y_tema: Cell::new(None),
        ultimo: Cell::new(Tween::new(f64::NAN)),
        puntero: Cell::new(None),
    };
    // El botón "+" activa la entrada
    {
        let en = partes.sub_entrada.clone();
        sub_mas.connect_clicked(move |_| en.emit_activate());
    }
    (paned.upcast(), partes)
}

pub(crate) fn enlazar(v: &Rc<Vista>) {
    let x = &v.exp;
    // ── Latidos ──
    let w = Rc::downgrade(v);
    let lat = Latido::new(&x.arbol, move || {
        let Some(v) = w.upgrade() else { return false };
        paso_desplazamiento(&v);
        let ahora = reloj();
        let e = v.e.borrow();
        if e.pausado {
            return v.exp.moviendo.get();
        }
        ahora - e.arbol.nodos[0].t_sub < 0.9 || v.exp.moviendo.get() || ahora - v.exp.t_alternar.get() < 0.25
    });
    let _ = v.lat_arbol.set(lat);
    let w = Rc::downgrade(v);
    let latg = Latido::new(&x.grafica, move || {
        let Some(v) = w.upgrade() else { return false };
        grafica_viva(&v)
    });
    let _ = v.lat_grafica.set(latg);
    {
        let v2 = v.clone();
        x.arbol.connect_map(move |_| despertar_arbol(&v2));
        let v2 = v.clone();
        x.grafica.connect_map(move |_| despertar_grafica(&v2));
    }

    // ── Árbol ──
    {
        let v2 = v.clone();
        x.arbol.set_draw_func(move |_, cr, w, h| dibujar_arbol(&v2, cr, w as f64, h as f64));
    }
    {
        let v2 = v.clone();
        x.adj.connect_value_changed(move |a| {
            if !v2.exp.moviendo.get() {
                v2.exp.scroll_obj.set(a.value());
            }
            v2.exp.arbol.queue_draw();
        });
    }
    let sc = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    {
        let v2 = v.clone();
        sc.connect_scroll(move |c, _, dy| {
            let a = &v2.exp.adj;
            let max = (a.upper() - a.page_size()).max(0.0);
            if c.unit() == gdk::ScrollUnit::Wheel {
                // Rueda: desplazamiento animado
                let obj = (v2.exp.scroll_obj.get() + dy * FILA * 3.0).clamp(0.0, max);
                v2.exp.scroll_obj.set(obj);
                v2.exp.moviendo.set(true);
                despertar_arbol(&v2);
            } else {
                let n = (a.value() + dy).clamp(0.0, max);
                v2.exp.scroll_obj.set(n);
                a.set_value(n);
            }
            glib::Propagation::Stop
        });
    }
    x.arbol.add_controller(sc);
    let mov = gtk::EventControllerMotion::new();
    {
        let v2 = v.clone();
        mov.connect_motion(move |_, _, y| {
            let r = fila_en(&v2, y);
            if r != v2.exp.hover.get() {
                v2.exp.hover.set(r);
                v2.exp.arbol.queue_draw();
            }
        });
        let v2 = v.clone();
        mov.connect_leave(move |_| {
            v2.exp.hover.set(None);
            v2.exp.arbol.queue_draw();
        });
    }
    x.arbol.add_controller(mov);
    let clic = gtk::GestureClick::new();
    {
        let v2 = v.clone();
        clic.connect_pressed(move |g, n, px, py| {
            v2.exp.arbol.grab_focus();
            let Some(fila) = fila_en(&v2, py) else { return };
            let idx = v2.e.borrow().arbol.filas[fila];
            let (tiene_hijos, prof) = {
                let e = v2.e.borrow();
                let nd = &e.arbol.nodos[idx];
                (!nd.hijos.is_empty(), nd.profundidad)
            };
            let x_flecha = 8.0 + (prof as f64 - 1.0) * SANGRIA;
            if tiene_hijos && (n == 2 || (px >= x_flecha - 4.0 && px <= x_flecha + 18.0)) {
                alternar(&v2, idx);
                if n == 2 {
                    return;
                }
            }
            g.set_state(gtk::EventSequenceState::Claimed);
            seleccionar(&v2, Some(idx));
        });
    }
    x.arbol.add_controller(clic);
    let teclas = gtk::EventControllerKey::new();
    {
        let v2 = v.clone();
        teclas.connect_key_pressed(move |_, k, _, _| teclado(&v2, k));
    }
    x.arbol.add_controller(teclas);
    {
        let v2 = v.clone();
        x.filtro.connect_search_changed(move |f| {
            {
                let mut e = v2.e.borrow_mut();
                e.arbol.filtro = f.text().trim().to_string();
                e.arbol.sucio = true;
            }
            v2.exp.adj.set_value(0.0);
            despertar_arbol(&v2);
        });
    }

    // ── Suscripciones ──
    {
        let v2 = v.clone();
        x.sub_entrada.connect_activate(move |en| {
            let f = en.text().trim().to_string();
            if f.is_empty() || !filtro_valido(&f) {
                en.add_css_class("error");
                return;
            }
            en.remove_css_class("error");
            let s = Suscripcion { filtro: f, qos: v2.exp.sub_qos.selected().min(2) as u8 };
            {
                let mut e = v2.e.borrow_mut();
                let nombre = e.broker.clone();
                if let Some(b) = e.cfg.brokers.iter_mut().find(|b| b.nombre == nombre) {
                    b.suscripciones.retain(|x| x.filtro != s.filtro);
                    b.suscripciones.push(s.clone());
                }
                if let Some(c) = &e.con {
                    c.suscribir(&s);
                }
            }
            en.set_text("");
            guardar(&v2);
            refrescar_subs(&v2);
            brokers::reconstruir(&v2);
        });
    }

    // ── Mensaje ──
    {
        let v2 = v.clone();
        x.en_vivo.connect_clicked(move |_| {
            v2.e.borrow_mut().fijado = None;
            v2.exp.historial.unselect_all();
            mostrar_mensaje(&v2);
        });
        let v2 = v.clone();
        x.copiar.connect_clicked(move |b| {
            let m = mensaje_visible(&v2);
            if let Some(m) = m {
                let txt = String::from_utf8_lossy(&m.payload).to_string();
                b.clipboard().set_text(&txt);
                destello_boton(b.upcast_ref());
            }
        });
        let v2 = v.clone();
        x.fijar.connect_clicked(move |b| {
            let (tema, campo) = {
                let e = v2.e.borrow();
                let Some(i) = e.sel else { return };
                (e.arbol.nodos[i].ruta.clone(), e.campo.clone())
            };
            panel::fijar(&v2, &tema, &campo);
            destello_boton(b.upcast_ref());
        });
        let v2 = v.clone();
        x.publicar_aqui.connect_clicked(move |_| {
            let tema = {
                let e = v2.e.borrow();
                e.sel.map(|i| e.arbol.nodos[i].ruta.clone())
            };
            if let Some(t) = tema {
                publicar::preparar(&v2, &t);
            }
        });
        let v2 = v.clone();
        x.historial.connect_row_activated(move |_, fila| {
            let k = fila.index().max(0) as usize;
            let m = {
                let e = v2.e.borrow();
                e.sel.and_then(|i| e.arbol.nodos[i].historial.get(k).cloned())
            };
            if let Some(m) = m {
                v2.e.borrow_mut().fijado = if k == 0 { None } else { Some(m) };
                mostrar_mensaje(&v2);
            }
        });
    }

    // ── Gráfica ──
    {
        let v2 = v.clone();
        x.grafica.set_draw_func(move |_, cr, w, h| dibujar_grafica(&v2, cr, w as f64, h as f64));
        let v2 = v.clone();
        x.campos.connect_selected_notify(move |d| {
            if v2.exp.campos_guardia.get() {
                return;
            }
            let c = v2.exp.campos_lista.borrow().get(d.selected() as usize).cloned();
            if let Some(c) = c {
                v2.e.borrow_mut().campo = c;
                v2.exp.y_tema.set(None);
                despertar_grafica(&v2);
            }
        });
        for (s, b) in &x.ventanas {
            let v2 = v.clone();
            let s = *s;
            b.connect_toggled(move |b| {
                if b.is_active() {
                    v2.e.borrow_mut().ventana = s;
                    v2.exp.y_tema.set(None);
                    despertar_grafica(&v2);
                }
            });
        }
        let mov = gtk::EventControllerMotion::new();
        let v2 = v.clone();
        mov.connect_motion(move |_, px, py| {
            v2.exp.puntero.set(Some((px, py)));
            v2.exp.grafica.queue_draw();
        });
        let v2 = v.clone();
        mov.connect_leave(move |_| {
            v2.exp.puntero.set(None);
            v2.exp.grafica.queue_draw();
        });
        x.grafica.add_controller(mov);
    }
    refrescar_subs(v);
}

fn despertar_arbol(v: &Rc<Vista>) {
    if let Some(l) = v.lat_arbol.get() {
        l.despertar();
    }
}
fn despertar_grafica(v: &Rc<Vista>) {
    if let Some(l) = v.lat_grafica.get() {
        l.despertar();
    }
}

fn destello_boton(w: &gtk::Widget) {
    w.add_css_class("hecho");
    let w = w.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || w.remove_css_class("hecho"));
}

fn filtro_valido(f: &str) -> bool {
    let niveles: Vec<&str> = f.split('/').collect();
    niveles.iter().enumerate().all(|(i, n)| match *n {
        "#" => i == niveles.len() - 1,
        "+" => true,
        n => !n.contains('#') && !n.contains('+'),
    })
}

// ── Suscripciones ────────────────────────────────────────────────────────────

pub(crate) fn refrescar_subs(v: &Rc<Vista>) {
    let caja = &v.exp.subs;
    while let Some(c) = caja.first_child() {
        caja.remove(&c);
    }
    let lista = {
        let e = v.e.borrow();
        e.cfg.broker(&e.broker).map(|b| b.suscripciones.clone()).unwrap_or_default()
    };
    if lista.is_empty() {
        caja.insert(&etiqueta("Sin suscripciones", &["mq-sub"]), -1);
    }
    for s in lista {
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        chip.add_css_class("mq-sub-chip");
        chip.add_css_class("mq-aparecer");
        chip.set_valign(gtk::Align::Center);
        let l = gtk::Label::new(None);
        l.set_markup(&format!("{}  <span size='80%' alpha='55%'>Q{}</span>", glib::markup_escape_text(&s.filtro), s.qos));
        l.add_css_class("mq-sub-filtro");
        chip.append(&l);
        let x = gtk::Button::new();
        x.set_child(Some(&etiqueta(G_CERRAR, &["mq-icono"])));
        x.add_css_class("mq-sub-x");
        x.set_valign(gtk::Align::Center);
        x.set_tooltip_text(Some("Cancelar suscripción"));
        let v2 = v.clone();
        let f = s.filtro.clone();
        x.connect_clicked(move |_| {
            {
                let mut e = v2.e.borrow_mut();
                let nombre = e.broker.clone();
                if let Some(b) = e.cfg.brokers.iter_mut().find(|b| b.nombre == nombre) {
                    b.suscripciones.retain(|x| x.filtro != f);
                }
                if let Some(c) = &e.con {
                    c.desuscribir(&f);
                }
            }
            guardar(&v2);
            refrescar_subs(&v2);
            brokers::reconstruir(&v2);
        });
        chip.append(&x);
        chip.set_halign(gtk::Align::Start);
        caja.insert(&chip, -1);
    }
}

// ── Árbol ────────────────────────────────────────────────────────────────────

fn fila_en(v: &Rc<Vista>, y: f64) -> Option<usize> {
    let k = ((y + v.exp.adj.value()) / FILA).floor();
    if k < 0.0 {
        return None;
    }
    let k = k as usize;
    (k < v.e.borrow().arbol.filas.len()).then_some(k)
}

fn alternar(v: &Rc<Vista>, idx: usize) {
    v.e.borrow_mut().arbol.alternar(idx);
    v.exp.t_alternar.set(reloj());
    despertar_arbol(v);
}

fn teclado(v: &Rc<Vista>, k: gdk::Key) -> glib::Propagation {
    let (filas, sel) = {
        let mut e = v.e.borrow_mut();
        e.arbol.recalcular();
        (e.arbol.filas.clone(), e.sel)
    };
    if filas.is_empty() {
        return glib::Propagation::Proceed;
    }
    let pos = sel.and_then(|s| filas.iter().position(|&f| f == s));
    let nuevo = match k {
        gdk::Key::Down => Some(pos.map(|p| (p + 1).min(filas.len() - 1)).unwrap_or(0)),
        gdk::Key::Up => Some(pos.map(|p| p.saturating_sub(1)).unwrap_or(0)),
        gdk::Key::Home => Some(0),
        gdk::Key::End => Some(filas.len() - 1),
        gdk::Key::Right | gdk::Key::Left | gdk::Key::Return | gdk::Key::space => {
            if let Some(s) = sel {
                let (abierto, hijos, padre) = {
                    let e = v.e.borrow();
                    let n = &e.arbol.nodos[s];
                    (n.abierto, !n.hijos.is_empty(), n.padre)
                };
                match k {
                    gdk::Key::Right if hijos && !abierto => alternar(v, s),
                    gdk::Key::Left if hijos && abierto => alternar(v, s),
                    gdk::Key::Left => {
                        if let Some(p) = padre.filter(|&p| p != 0) {
                            seleccionar(v, Some(p));
                            asegurar_visible(v);
                        }
                    }
                    gdk::Key::Return | gdk::Key::space if hijos => alternar(v, s),
                    _ => {}
                }
            }
            return glib::Propagation::Stop;
        }
        _ => return glib::Propagation::Proceed,
    };
    if let Some(n) = nuevo {
        seleccionar(v, Some(filas[n]));
        asegurar_visible(v);
    }
    glib::Propagation::Stop
}

fn asegurar_visible(v: &Rc<Vista>) {
    let pos = {
        let e = v.e.borrow();
        e.sel.and_then(|s| e.arbol.filas.iter().position(|&f| f == s))
    };
    let Some(pos) = pos else { return };
    let a = &v.exp.adj;
    let y = pos as f64 * FILA;
    let alto = a.page_size();
    let obj = if y < a.value() {
        y
    } else if y + FILA > a.value() + alto {
        y + FILA - alto
    } else {
        return;
    };
    v.exp.scroll_obj.set(obj.max(0.0));
    v.exp.moviendo.set(true);
    despertar_arbol(v);
}

/// Un paso del desplazamiento animado (se llama en el tick, antes de pintar).
fn paso_desplazamiento(v: &Rc<Vista>) {
    let x = &v.exp;
    if !x.moviendo.get() {
        return;
    }
    let a = &x.adj;
    let obj = x.scroll_obj.get();
    let cur = a.value();
    let n = cur + (obj - cur) * 0.28;
    let fin = (obj - n).abs() < 0.5;
    a.set_value(if fin { obj } else { n });
    if fin {
        x.moviendo.set(false);
    }
}

fn dibujar_arbol(v: &Rc<Vista>, cr: &cairo::Context, w: f64, h: f64) {
    let ahora = reloj();
    let x = &v.exp;
    let mut e = v.e.borrow_mut();
    let e = &mut *e;
    e.arbol.recalcular();
    let total = e.arbol.filas.len() as f64 * FILA;
    let a = &x.adj;
    if (a.upper() - total.max(h)).abs() > 0.5 || (a.page_size() - h).abs() > 0.5 {
        // Fuera del pintado: tocar el ajuste aquí recolocaría la barra en pleno snapshot
        let a = a.clone();
        let barra = x.barra.clone();
        glib::idle_add_local_once(move || {
            a.configure(a.value().min((total - h).max(0.0)), 0.0, total.max(h), FILA, h * 0.9, h);
            barra.set_visible(total > h);
        });
    }
    let off = a.value().min((total - h).max(0.0)).max(0.0);
    let nt = format!("{} temas", datos::cuenta(e.arbol.indice.len() as u64));
    if x.num_temas.text() != nt {
        x.num_temas.set_text(&nt);
    }

    if e.arbol.filas.is_empty() {
        let (msg, sub) = match (e.estado, e.arbol.filtro.is_empty()) {
            (_, false) => ("Ningún tema coincide con el filtro", ""),
            (EstadoCon::Conectado, _) => ("Esperando mensajes…", "Los temas aparecerán aquí en cuanto lleguen"),
            (EstadoCon::Conectando, _) => ("Conectando…", ""),
            (EstadoCon::Error, _) => ("Sin conexión con el broker", "Reintentando automáticamente"),
            (EstadoCon::Desconectado, _) => ("Sin conexión", "Conecta un broker desde la barra o la pestaña Brokers"),
        };
        p::texto(cr, w / 2.0, h / 2.0 - 10.0, &p::esc(msg), 11.0, "Bold", p::TEXTO, 0.7, 0.5, Some(w - 20.0));
        if !sub.is_empty() {
            p::texto(cr, w / 2.0, h / 2.0 + 12.0, &p::esc(sub), 9.0, "", p::TEXTO, 0.45, 0.5, Some(w - 20.0));
        }
        return;
    }

    let primera = (off / FILA).floor().max(0.0) as usize;
    let ultima = ((off + h) / FILA).ceil() as usize;
    let filas = &e.arbol.filas;
    let nodos = &e.arbol.nodos;
    for k in primera..ultima.min(filas.len()) {
        let i = filas[k];
        let n = &nodos[i];
        let y = k as f64 * FILA - off;
        let cy = y + FILA / 2.0;
        let sel = e.sel == Some(i);
        let hov = x.hover.get() == Some(k);
        let rx = 4.0;
        let rw = w - 8.0;
        // Fondo: selección, hover y destello
        if sel {
            p::redondeado(cr, rx, y + 2.0, rw, FILA - 4.0, 9.0);
            let g = cairo::LinearGradient::new(rx, 0.0, rx + rw, 0.0);
            g.add_color_stop_rgba(0.0, p::LAVANDA.0, p::LAVANDA.1, p::LAVANDA.2, 0.24);
            g.add_color_stop_rgba(1.0, p::MALVA.0, p::MALVA.1, p::MALVA.2, 0.08);
            let _ = cr.set_source(&g);
            let _ = cr.fill_preserve();
            p::rgba(cr, p::LAVANDA, 0.45);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        } else if hov {
            p::redondeado(cr, rx, y + 2.0, rw, FILA - 4.0, 9.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.06);
            let _ = cr.fill();
        }
        let propio = anim::destello(ahora - n.t_propio, 0.9);
        let sub = if n.abierto { 0.0 } else { anim::destello(ahora - n.t_sub, 0.9) * 0.55 };
        let fl = propio.max(sub);
        if fl > 0.0 && !e.pausado {
            p::redondeado(cr, rx, y + 2.0, rw, FILA - 4.0, 9.0);
            let g = cairo::LinearGradient::new(rx, 0.0, rx + rw, 0.0);
            g.add_color_stop_rgba(0.0, p::VERDE_AGUA.0, p::VERDE_AGUA.1, p::VERDE_AGUA.2, 0.30 * fl);
            g.add_color_stop_rgba(1.0, p::VERDE_AGUA.0, p::VERDE_AGUA.1, p::VERDE_AGUA.2, 0.02 * fl);
            let _ = cr.set_source(&g);
            let _ = cr.fill();
            // Barra de acento a la izquierda
            p::redondeado(cr, rx + 1.0, y + 7.0, 3.0, FILA - 14.0, 1.5);
            p::rgba(cr, p::VERDE_AGUA, fl);
            let _ = cr.fill();
        }
        let x0 = 8.0 + (n.profundidad as f64 - 1.0) * SANGRIA;
        // Guías de sangría
        for d in 1..n.profundidad {
            let gx = 8.0 + (d as f64 - 1.0) * SANGRIA + 6.5;
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.05);
            cr.rectangle(gx.round(), y, 1.0, FILA);
            let _ = cr.fill();
        }
        // Flecha animada
        if !n.hijos.is_empty() {
            let t = anim::ease_out_cubic((ahora - n.t_abrir) / 0.2);
            let ang = if n.abierto { t } else { 1.0 - t } * std::f64::consts::FRAC_PI_2;
            cr.save().ok();
            cr.translate(x0 + 6.0, cy);
            cr.rotate(ang);
            cr.move_to(-2.5, -4.0);
            cr.line_to(2.5, 0.0);
            cr.line_to(-2.5, 4.0);
            cr.set_line_width(1.6);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            p::rgba(cr, if sel { p::LAVANDA } else { p::TEXTO }, if sel { 0.95 } else { 0.5 });
            let _ = cr.stroke();
            cr.restore().ok();
        } else {
            cr.arc(x0 + 6.0, cy, 2.0, 0.0, std::f64::consts::TAU);
            p::rgba(cr, if n.cuenta > 0 { p::VERDE_AGUA } else { p::TEXTO }, if n.cuenta > 0 { 0.4 + 0.6 * propio } else { 0.25 });
            let _ = cr.fill();
        }
        // Contador a la derecha
        let cuenta = if n.hijos.is_empty() { n.cuenta } else { n.cuenta_sub };
        let ctxt = datos::cuenta(cuenta);
        let (cw, _) = p::medir(cr, &ctxt, 8.0, "Bold");
        let pw = cw + 12.0;
        let px = w - 10.0 - pw;
        p::redondeado(cr, px, cy - 8.0, pw, 16.0, 8.0);
        if propio > 0.0 {
            cr.set_source_rgba(p::VERDE_AGUA.0, p::VERDE_AGUA.1, p::VERDE_AGUA.2, 0.10 + 0.35 * propio);
        } else {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.07);
        }
        let _ = cr.fill();
        p::texto(cr, px + pw / 2.0, cy, &ctxt, 8.0, "Bold", if propio > 0.3 { p::VERDE_AGUA } else { p::TEXTO }, 0.75, 0.5, None);
        let mut der = px - 6.0;
        // Retenido
        if n.ultimo.as_ref().is_some_and(|m| m.retenido) {
            p::redondeado(cr, der - 16.0, cy - 8.0, 16.0, 16.0, 5.0);
            p::rgba(cr, p::AMARILLO, 0.16);
            let _ = cr.fill();
            p::texto(cr, der - 8.0, cy, "R", 8.0, "Bold", p::AMARILLO, 0.95, 0.5, None);
            der -= 22.0;
        }
        // Nombre
        let nombre = if n.nombre.is_empty() { "<i>(vacío)</i>".to_string() } else { p::esc(&n.nombre) };
        let nx = x0 + 16.0;
        let max_nombre = (der - nx - 8.0).max(10.0);
        let (nw, _) = p::texto(cr, nx, cy, &nombre, 9.5, if n.hijos.is_empty() { "" } else { "Bold" }, if sel { (1.0, 1.0, 1.0) } else { p::TEXTO }, if n.hijos.is_empty() { 0.92 } else { 1.0 }, 0.0, Some(max_nombre));
        // Último valor
        let vx = nx + nw + 10.0;
        if n.ultimo.is_some() && der - vx > 24.0 {
            let numerico = n.series.len() == 1 && n.series[0].campo.is_empty();
            let c: C = if numerico { p::CIELO } else { p::TEXTO };
            let a = if numerico { 0.85 } else { 0.42 } + 0.15 * propio;
            p::texto(cr, vx, cy, &p::esc(&n.resumen), 8.5, "", c, a, 0.0, Some(der - vx - 4.0));
        }
    }
}

// ── Selección y visor ────────────────────────────────────────────────────────

pub(crate) fn seleccionar(v: &Rc<Vista>, idx: Option<usize>) {
    {
        let mut e = v.e.borrow_mut();
        if e.sel == idx {
            drop(e);
            v.exp.arbol.queue_draw();
            return;
        }
        e.sel = idx;
        e.fijado = None;
    }
    v.exp.y_tema.set(None);
    v.exp.arbol.queue_draw();
    seleccion_cambiada(v);
}

/// Rehace visor, historial y lista de campos para el tema seleccionado.
pub(crate) fn seleccion_cambiada(v: &Rc<Vista>) {
    let x = &v.exp;
    let (tema, hay) = {
        let e = v.e.borrow();
        match e.sel {
            Some(i) if i < e.arbol.nodos.len() => (e.arbol.nodos[i].ruta.clone(), e.arbol.nodos[i].ultimo.is_some()),
            _ => (String::new(), false),
        }
    };
    if tema.is_empty() {
        x.msg_tema.set_text("Selecciona un tema");
    } else {
        x.msg_tema.set_text(&tema);
    }
    x.copiar.set_sensitive(hay);
    x.fijar.set_sensitive(hay);
    x.publicar_aqui.set_sensitive(!tema.is_empty());
    actualizar_campos(v);
    rehacer_historial(v);
    mostrar_mensaje(v);
    let mut t = x.ultimo.get();
    t.fijar(f64::NAN);
    x.ultimo.set(t);
    despertar_grafica(v);
}

/// Llega un mensaje nuevo al tema seleccionado.
pub(crate) fn mensaje_nuevo(v: &Rc<Vista>, cuantos: usize) {
    let (nuevos, fijado) = {
        let e = v.e.borrow();
        let n: Vec<Rc<Mensaje>> = e.sel.map(|i| e.arbol.nodos[i].historial.iter().take(cuantos.min(datos::HISTORIAL)).cloned().collect()).unwrap_or_default();
        (n, e.fijado.is_some())
    };
    if nuevos.is_empty() {
        return;
    }
    v.exp.copiar.set_sensitive(true);
    v.exp.fijar.set_sensitive(true);
    // Historial: filas nuevas arriba (de la más antigua a la más reciente)
    for m in nuevos.iter().rev() {
        let fila = fila_historial(m);
        fila.add_css_class("mq-nuevo");
        v.exp.historial.prepend(&fila);
        // Quitar la clase tras el primer fotograma: la transición hace el desvanecido
        let f = fila.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(60), move || f.remove_css_class("mq-nuevo"));
    }
    while let Some(ultima) = v.exp.historial.row_at_index(datos::HISTORIAL as i32) {
        v.exp.historial.remove(&ultima);
    }
    actualizar_cuenta_hist(v);
    if !fijado {
        mostrar_mensaje(v);
    }
    actualizar_campos(v);
    despertar_grafica(v);
}

fn actualizar_cuenta_hist(v: &Rc<Vista>) {
    let n = {
        let e = v.e.borrow();
        e.sel.map(|i| e.arbol.nodos[i].cuenta).unwrap_or(0)
    };
    v.exp.hist_cuenta.set_visible(n > 0);
    v.exp.hist_cuenta.set_text(&format!("{} msgs", datos::cuenta(n)));
}

fn rehacer_historial(v: &Rc<Vista>) {
    let l = &v.exp.historial;
    l.remove_all();
    let hist: Vec<Rc<Mensaje>> = {
        let e = v.e.borrow();
        e.sel.map(|i| e.arbol.nodos[i].historial.iter().cloned().collect()).unwrap_or_default()
    };
    for m in hist {
        l.append(&fila_historial(&m));
    }
    actualizar_cuenta_hist(v);
}

fn fila_historial(m: &Mensaje) -> gtk::ListBoxRow {
    let fila = gtk::ListBoxRow::new();
    fila.add_css_class("mq-hist-fila");
    let c = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let cab = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let h = etiqueta(&datos::hora(m.t, true), &["mq-hist-hora"]);
    h.set_xalign(0.0);
    h.set_hexpand(true);
    cab.append(&h);
    cab.append(&etiqueta(&format!("Q{}", m.qos), &["mq-mini-chip"]));
    if m.retenido {
        cab.append(&etiqueta("R", &["mq-mini-chip", "ret"]));
    }
    c.append(&cab);
    let txt = etiqueta(&m.resumen, &["mq-hist-txt"]);
    txt.set_xalign(0.0);
    txt.set_ellipsize(gtk::pango::EllipsizeMode::End);
    c.append(&txt);
    fila.set_child(Some(&c));
    fila
}

fn mensaje_visible(v: &Rc<Vista>) -> Option<Rc<Mensaje>> {
    let e = v.e.borrow();
    e.fijado.clone().or_else(|| e.sel.and_then(|i| e.arbol.nodos.get(i)).and_then(|n| n.ultimo.clone()))
}

fn chip_meta(caja: &gtk::Box, txt: &str, clase: &str) {
    let l = etiqueta(txt, &["mq-chip"]);
    if !clase.is_empty() {
        l.add_css_class(clase);
    }
    caja.append(&l);
}

fn mostrar_mensaje(v: &Rc<Vista>) {
    let x = &v.exp;
    let m = mensaje_visible(v);
    let fijado = v.e.borrow().fijado.is_some();
    x.en_vivo.set_visible(fijado);
    while let Some(c) = x.msg_meta.first_child() {
        x.msg_meta.remove(&c);
    }
    let Some(m) = m else {
        x.msg_pila.set_visible_child_name("vacio");
        return;
    };
    x.msg_pila.set_visible_child_name("texto");
    let cont = datos::contenido(&m.payload);
    let tipo = match &cont {
        Contenido::Json(_) => ("JSON", "json"),
        Contenido::Texto(s) if datos::escalar(s).is_some() => ("Número", "num"),
        Contenido::Texto(_) => ("Texto", ""),
        Contenido::Binario => ("Binario", "bin"),
    };
    chip_meta(&x.msg_meta, &datos::fecha_hora(m.t), "");
    chip_meta(&x.msg_meta, tipo.0, tipo.1);
    chip_meta(&x.msg_meta, &format!("QoS {}", m.qos), "");
    if m.retenido {
        chip_meta(&x.msg_meta, "Retenido", "ret");
    }
    chip_meta(&x.msg_meta, &datos::tam(m.payload.len()), "");
    let buf = x.msg_texto.buffer();
    buf.set_text("");
    let mut it = buf.end_iter();
    match cont {
        Contenido::Json(val) => {
            json_coloreado(&buf, &mut it, &val, 0, &mut 0);
        }
        Contenido::Texto(s) => {
            let s = if s.len() > 200_000 {
                let mut corte = 200_000;
                while !s.is_char_boundary(corte) {
                    corte -= 1;
                }
                format!("{}…", &s[..corte])
            } else {
                s
            };
            let tag = if datos::escalar(&s).is_some() { "numero" } else { "texto" };
            buf.insert_with_tags_by_name(&mut it, &s, &[tag]);
        }
        Contenido::Binario => hex(&buf, &mut it, &m.payload),
    }
    if m.payload.is_empty() {
        buf.insert_with_tags_by_name(&mut it, "(payload vacío)", &["punt"]);
    }
}

fn crear_etiquetas(buf: &gtk::TextBuffer) {
    let t = buf.tag_table();
    for (n, color) in [
        ("clave", "#b4befe"),
        ("cadena", "#a6e3a1"),
        ("numero", "#fab387"),
        ("literal", "#cba6f7"),
        ("punt", "rgba(230,227,245,0.45)"),
        ("texto", "#e6e3f5"),
        ("hexoff", "rgba(230,227,245,0.35)"),
        ("hex", "#89dceb"),
        ("ascii", "rgba(230,227,245,0.6)"),
    ] {
        let tag = gtk::TextTag::new(Some(n));
        tag.set_foreground(Some(color));
        if n == "clave" {
            tag.set_weight(700);
        }
        t.add(&tag);
    }
}

/// Escribe JSON indentado con colores. `n` limita el tamaño total.
fn json_coloreado(buf: &gtk::TextBuffer, it: &mut gtk::TextIter, v: &serde_json::Value, nivel: usize, n: &mut usize) {
    use serde_json::Value;
    if *n > 20_000 {
        if *n < usize::MAX {
            buf.insert_with_tags_by_name(it, "…", &["punt"]);
            *n = usize::MAX;
        }
        return;
    }
    *n += 1;
    let sangria = |k: usize| "  ".repeat(k);
    match v {
        Value::Null => buf.insert_with_tags_by_name(it, "null", &["literal"]),
        Value::Bool(b) => buf.insert_with_tags_by_name(it, if *b { "true" } else { "false" }, &["literal"]),
        Value::Number(x) => buf.insert_with_tags_by_name(it, &x.to_string(), &["numero"]),
        Value::String(s) => buf.insert_with_tags_by_name(it, &serde_json::to_string(s).unwrap_or_default(), &["cadena"]),
        Value::Array(a) => {
            if a.is_empty() {
                buf.insert_with_tags_by_name(it, "[]", &["punt"]);
                return;
            }
            buf.insert_with_tags_by_name(it, "[\n", &["punt"]);
            for (k, x) in a.iter().enumerate() {
                buf.insert(it, &sangria(nivel + 1));
                json_coloreado(buf, it, x, nivel + 1, n);
                buf.insert_with_tags_by_name(it, if k + 1 < a.len() { ",\n" } else { "\n" }, &["punt"]);
            }
            buf.insert(it, &sangria(nivel));
            buf.insert_with_tags_by_name(it, "]", &["punt"]);
        }
        Value::Object(o) => {
            if o.is_empty() {
                buf.insert_with_tags_by_name(it, "{}", &["punt"]);
                return;
            }
            buf.insert_with_tags_by_name(it, "{\n", &["punt"]);
            let len = o.len();
            for (k, (clave, x)) in o.iter().enumerate() {
                buf.insert(it, &sangria(nivel + 1));
                buf.insert_with_tags_by_name(it, &serde_json::to_string(clave).unwrap_or_default(), &["clave"]);
                buf.insert_with_tags_by_name(it, ": ", &["punt"]);
                json_coloreado(buf, it, x, nivel + 1, n);
                buf.insert_with_tags_by_name(it, if k + 1 < len { ",\n" } else { "\n" }, &["punt"]);
            }
            buf.insert(it, &sangria(nivel));
            buf.insert_with_tags_by_name(it, "}", &["punt"]);
        }
    }
}

fn hex(buf: &gtk::TextBuffer, it: &mut gtk::TextIter, p: &[u8]) {
    let max = p.len().min(8192);
    for (k, trozo) in p[..max].chunks(16).enumerate() {
        buf.insert_with_tags_by_name(it, &format!("{:08x}  ", k * 16), &["hexoff"]);
        let mut h = String::new();
        for (j, b) in trozo.iter().enumerate() {
            h.push_str(&format!("{b:02x} "));
            if j == 7 {
                h.push(' ');
            }
        }
        for j in trozo.len()..16 {
            h.push_str("   ");
            if j == 7 {
                h.push(' ');
            }
        }
        buf.insert_with_tags_by_name(it, &h, &["hex"]);
        let a: String = trozo.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '·' }).collect();
        buf.insert_with_tags_by_name(it, &format!(" {a}\n"), &["ascii"]);
    }
    if p.len() > max {
        buf.insert_with_tags_by_name(it, &format!("… {} bytes más", p.len() - max), &["punt"]);
    }
}

// ── Gráfica ──────────────────────────────────────────────────────────────────

fn actualizar_campos(v: &Rc<Vista>) {
    let x = &v.exp;
    let (lista, actual) = {
        let e = v.e.borrow();
        let lista: Vec<String> = e.sel.map(|i| e.arbol.nodos[i].series.iter().map(|s| s.campo.clone()).collect()).unwrap_or_default();
        (lista, e.campo.clone())
    };
    if *x.campos_lista.borrow() != lista {
        x.campos_guardia.set(true);
        let nombres: Vec<String> = lista.iter().map(|c| if c.is_empty() { "valor".to_string() } else { c.clone() }).collect();
        let refs: Vec<&str> = nombres.iter().map(|s| s.as_str()).collect();
        x.campos_modelo.splice(0, x.campos_modelo.n_items(), &refs);
        *x.campos_lista.borrow_mut() = lista.clone();
        x.campos_guardia.set(false);
    }
    x.campos.set_visible(lista.len() > 1);
    // Mantener el campo elegido si existe; si no, el primero
    let pos = lista.iter().position(|c| *c == actual);
    let pos = match pos {
        Some(p) => p,
        None => {
            if let Some(c) = lista.first() {
                v.e.borrow_mut().campo = c.clone();
            }
            0
        }
    };
    if !lista.is_empty() && x.campos.selected() as usize != pos {
        x.campos_guardia.set(true);
        x.campos.set_selected(pos as u32);
        x.campos_guardia.set(false);
    }
}

/// ¿Hay algo que mover en la gráfica? (puntos dentro de la ventana o transiciones).
fn grafica_viva(v: &Rc<Vista>) -> bool {
    let e = v.e.borrow();
    if e.pausado {
        return false;
    }
    let Some(i) = e.sel else { return false };
    let Some(s) = e.arbol.nodos.get(i).and_then(|n| n.serie(&e.campo)) else { return false };
    let Some(&(t, _)) = s.pts.back() else { return false };
    cliente::ahora() - t < e.ventana + 1.0 || v.exp.ultimo.get().activo(reloj())
}

fn dibujar_grafica(v: &Rc<Vista>, cr: &cairo::Context, w: f64, h: f64) {
    let x = &v.exp;
    let e = v.e.borrow();
    let ahora_m = reloj();
    let t1 = if e.pausado { e.t_pausa } else { cliente::ahora() };
    let t0 = t1 - e.ventana;
    let nodo = e.sel.and_then(|i| e.arbol.nodos.get(i));
    let serie = nodo.and_then(|n| n.serie(&e.campo));
    let pl = 54.0;
    let pa = R { x: pl, y: 34.0, w: (w - pl - 14.0).max(10.0), h: (h - 34.0 - 24.0).max(10.0) };

    let vacio = |cr: &cairo::Context, msg: &str| {
        p::texto(cr, w / 2.0, h / 2.0, &p::esc(msg), 10.5, "", p::TEXTO, 0.45, 0.5, Some(w - 20.0));
    };
    let Some(serie) = serie else {
        vacio(cr, if nodo.is_some() { "Este tema no tiene valores numéricos" } else { "Selecciona un tema con valores numéricos" });
        return;
    };
    // Puntos visibles (y uno anterior para que la línea entre por la izquierda)
    let ini = serie.pts.partition_point(|q| q.0 < t0).saturating_sub(1);
    let vis: Vec<(f64, f64)> = serie.pts.range(ini..).copied().collect();
    if vis.is_empty() {
        vacio(cr, "Sin datos en esta ventana");
        return;
    }
    let dentro: Vec<f64> = vis.iter().filter(|q| q.0 >= t0).map(|q| q.1).collect();
    let base = if dentro.is_empty() { vec![vis.last().unwrap().1] } else { dentro };
    let mn = base.iter().copied().fold(f64::INFINITY, f64::min);
    let mx = base.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let ultimo = vis.last().unwrap().1;
    // Rango Y con margen, suavizado entre fotogramas
    let (mut lo, mut hi) = (mn, mx);
    if (hi - lo).abs() < 1e-9 {
        lo -= 1.0_f64.max(lo.abs() * 0.1);
        hi += 1.0_f64.max(hi.abs() * 0.1);
    }
    let m = (hi - lo) * 0.12;
    let (lo, hi) = (lo - m, hi + m);
    let (lo, hi) = if x.y_tema.get() != e.sel {
        x.y_tema.set(e.sel);
        (lo, hi)
    } else {
        let (a, b) = x.y_rango.get();
        (a + (lo - a) * 0.15, b + (hi - b) * 0.15)
    };
    x.y_rango.set((lo, hi));
    let yv = |val: f64| pa.y + pa.h - (val - lo) / (hi - lo) * pa.h;
    let xt = |t: f64| pa.x + (t - t0) / (t1 - t0) * pa.w;

    // Rejilla y ejes
    for k in 0..=4 {
        let val = lo + (hi - lo) * k as f64 / 4.0;
        let y = yv(val).round() + 0.5;
        cr.set_source_rgba(1.0, 1.0, 1.0, if k == 0 { 0.10 } else { 0.045 });
        cr.rectangle(pa.x, y, pa.w, 1.0);
        let _ = cr.fill();
        p::texto(cr, pa.x - 8.0, y, &datos::num(val), 8.0, "", p::TEXTO, 0.4, 1.0, None);
    }
    for k in 0..=4 {
        let t = t0 + e.ventana * k as f64 / 4.0;
        let xx = xt(t);
        let et = if k == 4 { "ahora".to_string() } else { format!("-{}", seg_txt(e.ventana * (4 - k) as f64 / 4.0)) };
        p::texto(cr, xx, pa.y + pa.h + 12.0, &et, 8.0, "", p::TEXTO, 0.4, if k == 0 { 0.0 } else if k == 4 { 1.0 } else { 0.5 }, None);
    }

    // Línea
    cr.save().ok();
    cr.rectangle(pa.x, pa.y - 12.0, pa.w + 2.0, pa.h + 14.0);
    cr.clip();
    let pts: Vec<(f64, f64)> = vis.iter().map(|&(t, val)| (xt(t), yv(val))).collect();
    let pts = p::reducir(&pts, pa.w);
    let color = p::CIELO;
    p::linea_rellena(cr, &pts, pa.y + pa.h, pa.y, color, 2.0);
    if let Some(&(lx, ly)) = pts.last() {
        let pulso = nodo.map(|n| anim::destello(ahora_m - n.t_propio, 0.8)).unwrap_or(0.0);
        p::punto(cr, lx, ly, color, if e.pausado { 0.0 } else { pulso });
    }
    cr.restore().ok();

    // Cabecera: mín, máx, último (interpolado)
    let mut tw = x.ultimo.get();
    if tw.objetivo().is_nan() {
        tw.fijar(ultimo);
    } else {
        tw.ir(ultimo, ahora_m);
    }
    x.ultimo.set(tw);
    let vu = tw.valor(ahora_m);
    let mut cx = pa.x;
    for (et, val, c) in [("último", vu, color), ("mín", mn, p::AZUL), ("máx", mx, p::MALVA)] {
        let (a, _) = p::texto(cr, cx, 14.0, et, 8.0, "", p::TEXTO, 0.45, 0.0, None);
        let (b, _) = p::texto(cr, cx + a + 6.0, 14.0, &datos::num(val), if et == "último" { 12.0 } else { 10.0 }, "Bold", c, 1.0, 0.0, None);
        cx += a + b + 22.0;
    }
    // Cursor
    if let Some((px, _)) = x.puntero.get().filter(|(px, _)| *px >= pa.x && *px <= pa.x + pa.w) {
        let t = t0 + (px - pa.x) / pa.w * (t1 - t0);
        let mejor = vis.iter().min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs()));
        if let Some(&(tt, val)) = mejor {
            let qx = xt(tt);
            let qy = yv(val);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.25);
            cr.rectangle(qx.round(), pa.y, 1.0, pa.h);
            let _ = cr.fill();
            p::punto(cr, qx, qy, color, 0.0);
            let txt = format!("<b>{}</b>  <span alpha='60%'>{}</span>", datos::num(val), datos::hora(tt, true));
            let (bw, bh) = p::medir(cr, &txt, 9.0, "");
            let mut bx = qx + 12.0;
            if bx + bw + 20.0 > w {
                bx = qx - 12.0 - bw - 20.0;
            }
            let by = (qy - bh - 24.0).max(pa.y);
            p::redondeado(cr, bx, by, bw + 20.0, bh + 12.0, 9.0);
            cr.set_source_rgba(0.10, 0.09, 0.16, 0.92);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            p::texto(cr, bx + 10.0, by + (bh + 12.0) / 2.0, &txt, 9.0, "", p::TEXTO, 0.95, 0.0, None);
        }
    }
}

fn seg_txt(s: f64) -> String {
    if s >= 60.0 {
        let m = s / 60.0;
        if m.fract().abs() < 0.01 { format!("{m:.0} min") } else { format!("{} min", datos::num(m)) }
    } else {
        format!("{s:.0} s")
    }
}

#[derive(Clone, Copy)]
struct R {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
