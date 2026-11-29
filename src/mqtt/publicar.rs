//! Cajón lateral de publicación: tema, payload (texto o JSON), QoS, retener
//! e historial de envíos recientes para reenviar con un clic.
use super::config::Publicacion;
use super::*;

const RECIENTES: usize = 25;

pub(crate) struct Partes {
    pub cajon: gtk::Revealer,
    tema: gtk::Entry,
    texto: gtk::TextView,
    json: gtk::ToggleButton,
    plano: gtk::ToggleButton,
    validez: gtk::Label,
    qos: Vec<gtk::ToggleButton>,
    retener: gtk::Switch,
    enviar: gtk::Button,
    enviar_txt: gtk::Label,
    formatear: gtk::Button,
    recientes: gtk::ListBox,
}

pub(crate) fn construir() -> (gtk::Widget, Partes) {
    let cajon = gtk::Revealer::new();
    cajon.set_transition_type(gtk::RevealerTransitionType::SlideLeft);
    cajon.set_transition_duration(280);
    let c = tarjeta(gtk::Orientation::Vertical, 10);
    c.add_css_class("mq-cajon");
    c.set_size_request(350, -1);
    c.append(&titulo(G_ENVIAR, "Publicar"));

    let tema = gtk::Entry::new();
    tema.set_placeholder_text(Some("Tema (p. ej. casa/salon/luz/set)"));
    tema.add_css_class("mq-entrada");
    c.append(&tema);

    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let seg = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    seg.add_css_class("mq-seg");
    seg.add_css_class("mini");
    let plano = gtk::ToggleButton::with_label("Texto");
    let json = gtk::ToggleButton::with_label("JSON");
    json.set_group(Some(&plano));
    plano.set_active(true);
    for b in [&plano, &json] {
        b.add_css_class("mq-pestana");
        seg.append(b);
    }
    fila.append(&seg);
    let validez = etiqueta("", &["mq-validez"]);
    validez.set_hexpand(true);
    validez.set_xalign(0.0);
    fila.append(&validez);
    let formatear = boton_texto("", "Formatear", "mq-boton");
    formatear.set_visible(false);
    fila.append(&formatear);
    c.append(&fila);

    let texto = gtk::TextView::new();
    texto.set_monospace(true);
    texto.set_wrap_mode(gtk::WrapMode::WordChar);
    texto.add_css_class("mq-codigo");
    texto.set_left_margin(10);
    texto.set_right_margin(10);
    texto.set_top_margin(8);
    texto.set_bottom_margin(8);
    let sc = gtk::ScrolledWindow::new();
    sc.set_min_content_height(130);
    sc.set_max_content_height(260);
    sc.set_propagate_natural_height(true);
    sc.add_css_class("mq-hundido");
    sc.set_child(Some(&texto));
    c.append(&sc);

    let op = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    op.append(&etiqueta("QoS", &["mq-form-et"]));
    let segq = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    segq.add_css_class("mq-seg");
    segq.add_css_class("mini");
    let mut qos = vec![];
    for n in 0..3 {
        let b = gtk::ToggleButton::with_label(&n.to_string());
        b.add_css_class("mq-pestana");
        if let Some(p) = qos.first() {
            b.set_group(Some(p));
        } else {
            b.set_active(true);
        }
        segq.append(&b);
        qos.push(b);
    }
    op.append(&segq);
    let hueco = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    hueco.set_hexpand(true);
    op.append(&hueco);
    op.append(&etiqueta("Retener", &["mq-form-et"]));
    let retener = gtk::Switch::new();
    retener.add_css_class("glass-switch");
    retener.set_valign(gtk::Align::Center);
    op.append(&retener);
    c.append(&op);

    let enviar = gtk::Button::new();
    let ec = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    ec.set_halign(gtk::Align::Center);
    ec.append(&etiqueta(G_ENVIAR, &["mq-icono"]));
    let enviar_txt = gtk::Label::new(Some("Enviar"));
    ec.append(&enviar_txt);
    enviar.set_child(Some(&ec));
    enviar.add_css_class("mq-go");
    enviar.add_css_class("grande");
    c.append(&enviar);

    let rc = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let rt = titulo(G_HISTORIA, "Recientes");
    rt.set_hexpand(true);
    rc.append(&rt);
    c.append(&rc);
    let recientes = gtk::ListBox::new();
    recientes.add_css_class("mq-lista");
    recientes.set_selection_mode(gtk::SelectionMode::None);
    let rs = gtk::ScrolledWindow::new();
    rs.set_hscrollbar_policy(gtk::PolicyType::Never);
    rs.set_vexpand(true);
    rs.set_child(Some(&recientes));
    c.append(&rs);

    let envoltura = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    envoltura.add_css_class("mq-cajon-envoltura");
    envoltura.append(&c);
    cajon.set_child(Some(&envoltura));
    (cajon.clone().upcast(), Partes { cajon, tema, texto, json, plano, validez, qos, retener, enviar, enviar_txt, formatear, recientes })
}

pub(crate) fn enlazar(v: &Rc<Vista>) {
    let x = &v.pubs;
    {
        let v2 = v.clone();
        x.texto.buffer().connect_changed(move |_| validar(&v2));
        let v2 = v.clone();
        x.json.connect_toggled(move |_| validar(&v2));
    }
    {
        let v2 = v.clone();
        x.formatear.connect_clicked(move |_| {
            let buf = v2.pubs.texto.buffer();
            let s = buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&s) {
                buf.set_text(&serde_json::to_string_pretty(&val).unwrap_or(s));
            }
        });
    }
    {
        let v2 = v.clone();
        x.enviar.connect_clicked(move |_| enviar(&v2));
        let v2 = v.clone();
        x.tema.connect_activate(move |_| enviar(&v2));
    }
    // Ctrl+Intro envía desde el payload
    let k = gtk::EventControllerKey::new();
    {
        let v2 = v.clone();
        k.connect_key_pressed(move |_, tecla, _, m| {
            if m.contains(gtk::gdk::ModifierType::CONTROL_MASK) && matches!(tecla, gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter) {
                enviar(&v2);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    x.texto.add_controller(k);
    rehacer_recientes(v);
}

/// Abre el cajón con el tema indicado listo para escribir.
pub(crate) fn preparar(v: &Rc<Vista>, tema: &str) {
    v.pubs.tema.set_text(tema);
    if !v.barra.publicar.is_active() {
        v.barra.publicar.set_active(true);
    }
    v.pubs.texto.grab_focus();
}

pub(crate) fn al_abrir(v: &Rc<Vista>) {
    if v.pubs.tema.text().is_empty() {
        let tema = {
            let e = v.e.borrow();
            e.sel.map(|i| e.arbol.nodos[i].ruta.clone())
        };
        if let Some(t) = tema {
            v.pubs.tema.set_text(&t);
        }
        v.pubs.tema.grab_focus();
    }
}

fn payload(v: &Rc<Vista>) -> String {
    let buf = v.pubs.texto.buffer();
    buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string()
}

fn validar(v: &Rc<Vista>) {
    let x = &v.pubs;
    let es_json = x.json.is_active();
    x.formatear.set_visible(es_json);
    for c in ["ok", "mal"] {
        x.validez.remove_css_class(c);
    }
    if !es_json {
        x.validez.set_text("");
        return;
    }
    let s = payload(v);
    if s.trim().is_empty() {
        x.validez.set_text("");
        return;
    }
    match serde_json::from_str::<serde_json::Value>(&s) {
        Ok(_) => {
            x.validez.set_text("\u{f00c} JSON válido");
            x.validez.add_css_class("ok");
        }
        Err(e) => {
            x.validez.set_text(&format!("\u{f071} línea {}, col. {}", e.line(), e.column()));
            x.validez.add_css_class("mal");
        }
    }
}

fn enviar(v: &Rc<Vista>) {
    let x = &v.pubs;
    let tema = x.tema.text().trim().to_string();
    if tema.is_empty() || tema.contains('#') || tema.contains('+') {
        x.tema.add_css_class("error");
        x.tema.grab_focus();
        return;
    }
    x.tema.remove_css_class("error");
    let mut cuerpo = payload(v);
    let es_json = x.json.is_active();
    if es_json {
        match serde_json::from_str::<serde_json::Value>(&cuerpo) {
            // Se envía compacto
            Ok(val) => cuerpo = val.to_string(),
            Err(_) => {
                x.validez.add_css_class("mal");
                return;
            }
        }
    }
    let qos = x.qos.iter().position(|b| b.is_active()).unwrap_or(0) as u8;
    let retener = x.retener.is_active();
    let r = {
        let e = v.e.borrow();
        match &e.con {
            Some(c) => c.publicar(&tema, cuerpo.clone().into_bytes(), qos, retener),
            None => Err("no hay conexión con ningún broker".into()),
        }
    };
    if let Err(err) = r {
        mostrar_aviso(v, &format!("No se pudo publicar: {err}"));
        return;
    }
    // Respuesta visual
    x.enviar.add_css_class("hecho");
    x.enviar_txt.set_text("Enviado");
    {
        let b = x.enviar.clone();
        let l = x.enviar_txt.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(900), move || {
            b.remove_css_class("hecho");
            l.set_text("Enviar");
        });
    }
    let p = Publicacion { tema, payload: payload(v), qos, retener, json: es_json };
    {
        let mut e = v.e.borrow_mut();
        e.cfg.publicaciones.retain(|q| q != &p);
        e.cfg.publicaciones.insert(0, p);
        e.cfg.publicaciones.truncate(RECIENTES);
    }
    guardar(v);
    rehacer_recientes(v);
}

fn cargar(v: &Rc<Vista>, p: &Publicacion) {
    let x = &v.pubs;
    x.tema.set_text(&p.tema);
    x.texto.buffer().set_text(&p.payload);
    if p.json {
        x.json.set_active(true);
    } else {
        x.plano.set_active(true);
    }
    if let Some(b) = x.qos.get(p.qos as usize) {
        b.set_active(true);
    }
    x.retener.set_active(p.retener);
}

fn rehacer_recientes(v: &Rc<Vista>) {
    let l = &v.pubs.recientes;
    l.remove_all();
    let lista = v.e.borrow().cfg.publicaciones.clone();
    if lista.is_empty() {
        let f = gtk::ListBoxRow::new();
        f.set_activatable(false);
        let e = etiqueta("Aún no has publicado nada", &["mq-sub"]);
        e.set_margin_top(10);
        f.set_child(Some(&e));
        l.append(&f);
        return;
    }
    for p in lista {
        let fila = gtk::ListBoxRow::new();
        fila.add_css_class("mq-hist-fila");
        let c = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let t = gtk::Box::new(gtk::Orientation::Vertical, 2);
        t.set_hexpand(true);
        let cab = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let tl = etiqueta(&p.tema, &["mq-hist-hora"]);
        tl.set_xalign(0.0);
        tl.set_hexpand(true);
        tl.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        cab.append(&tl);
        cab.append(&etiqueta(&format!("Q{}", p.qos), &["mq-mini-chip"]));
        if p.retener {
            cab.append(&etiqueta("R", &["mq-mini-chip", "ret"]));
        }
        if p.json {
            cab.append(&etiqueta("JSON", &["mq-mini-chip", "json"]));
        }
        t.append(&cab);
        let pl = etiqueta(&datos::recortar(&p.payload.replace('\n', " "), 80), &["mq-hist-txt"]);
        pl.set_xalign(0.0);
        pl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        t.append(&pl);
        c.append(&t);
        let re = boton_icono(G_REPETIR, "Reenviar");
        c.append(&re);
        fila.set_child(Some(&c));
        // Clic en la fila: cargar; botón: cargar y enviar
        let gc = gtk::GestureClick::new();
        {
            let v2 = v.clone();
            let p2 = p.clone();
            gc.connect_released(move |_, _, _, _| cargar(&v2, &p2));
        }
        t.add_controller(gc);
        {
            let v2 = v.clone();
            re.connect_clicked(move |_| {
                cargar(&v2, &p);
                enviar(&v2);
            });
        }
        l.append(&fila);
    }
}
