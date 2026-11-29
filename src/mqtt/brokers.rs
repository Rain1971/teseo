//! Gestor de brokers: tarjetas de cristal para elegir, conectar, añadir,
//! editar y borrar. Un clic en la tarjeta conecta.
use super::config::Broker;
use super::*;

pub(crate) struct Partes {
    pub flujo: gtk::FlowBox,
    pub tarjetas: RefCell<Vec<Tarjeta>>,
}

pub(crate) struct Tarjeta {
    nombre: String,
    boton: gtk::Button,
    punto: gtk::Box,
    estado: gtk::Label,
}

pub(crate) fn construir() -> (gtk::Widget, Partes) {
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 14);
    caja.add_css_class("mq-pagina");
    let cab = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let t = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let h1 = etiqueta("Brokers MQTT", &["mq-h1"]);
    h1.set_xalign(0.0);
    t.append(&h1);
    let sub = etiqueta("Pulsa una tarjeta para conectar. Las credenciales se guardan en ~/.config/teseo/mqtt.toml (0600).", &["mq-sub"]);
    sub.set_xalign(0.0);
    sub.set_wrap(true);
    t.append(&sub);
    t.set_hexpand(true);
    cab.append(&t);
    caja.append(&cab);

    let flujo = gtk::FlowBox::new();
    flujo.set_selection_mode(gtk::SelectionMode::None);
    flujo.set_homogeneous(true);
    flujo.set_min_children_per_line(1);
    flujo.set_max_children_per_line(6);
    flujo.set_column_spacing(14);
    flujo.set_row_spacing(14);
    flujo.set_valign(gtk::Align::Start);
    let sc = gtk::ScrolledWindow::new();
    sc.set_hscrollbar_policy(gtk::PolicyType::Never);
    sc.set_vexpand(true);
    sc.set_child(Some(&flujo));
    caja.append(&sc);
    (caja.upcast(), Partes { flujo, tarjetas: RefCell::new(vec![]) })
}

pub(crate) fn enlazar(v: &Rc<Vista>) {
    reconstruir(v);
}

pub(crate) fn reconstruir(v: &Rc<Vista>) {
    let f = &v.brk.flujo;
    while let Some(c) = f.first_child() {
        f.remove(&c);
    }
    v.brk.tarjetas.borrow_mut().clear();
    let lista = v.e.borrow().cfg.brokers.clone();
    for (k, b) in lista.iter().enumerate() {
        let t = tarjeta_broker(v, b, k);
        f.insert(&t, -1);
    }
    // Tarjeta para añadir
    let nuevo = gtk::Button::new();
    nuevo.add_css_class("mq-broker-nuevo");
    let c = gtk::Box::new(gtk::Orientation::Vertical, 8);
    c.set_valign(gtk::Align::Center);
    c.append(&etiqueta(G_MAS, &["mq-icono", "mq-nuevo-ico"]));
    c.append(&etiqueta("Añadir broker", &["mq-sub"]));
    nuevo.set_child(Some(&c));
    let v2 = v.clone();
    nuevo.connect_clicked(move |b| editor(&v2, b.upcast_ref(), None));
    f.insert(&nuevo, -1);
    marcar_activo(v);
}

fn tarjeta_broker(v: &Rc<Vista>, b: &Broker, k: usize) -> gtk::Widget {
    let fondo = gtk::Overlay::new();
    let boton = gtk::Button::new();
    boton.add_css_class("mq-broker");
    let c = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let ico = etiqueta(G_SERVIDOR, &["mq-icono", "mq-broker-ico"]);
    let nombre = etiqueta(&b.nombre, &["mq-broker-nombre"]);
    nombre.set_xalign(0.0);
    nombre.set_hexpand(true);
    nombre.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let punto = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    punto.add_css_class("mq-punto");
    punto.set_valign(gtk::Align::Center);
    fila.append(&ico);
    fila.append(&nombre);
    fila.append(&punto);
    c.append(&fila);
    let host = etiqueta(&format!("{}:{}", b.host, b.puerto), &["mq-broker-host"]);
    host.set_xalign(0.0);
    host.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    c.append(&host);
    let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if b.tls {
        chips.append(&etiqueta(&format!("{G_CANDADO} TLS"), &["mq-chip", "tls"]));
    }
    if !b.usuario.is_empty() {
        chips.append(&etiqueta(&format!("{G_USUARIO} {}", b.usuario), &["mq-chip"]));
    }
    let subs: Vec<String> = b.suscripciones.iter().map(|s| s.filtro.clone()).collect();
    if !subs.is_empty() {
        let l = etiqueta(&datos::recortar(&subs.join("  "), 28), &["mq-chip", "subs"]);
        chips.append(&l);
    }
    c.append(&chips);
    let estado = etiqueta("Pulsa para conectar", &["mq-broker-estado"]);
    estado.set_xalign(0.0);
    c.append(&estado);
    boton.set_child(Some(&c));
    fondo.set_child(Some(&boton));
    let lapiz = boton_icono(G_LAPIZ, "Editar broker");
    lapiz.add_css_class("mq-broker-editar");
    lapiz.set_halign(gtk::Align::End);
    lapiz.set_valign(gtk::Align::End);
    fondo.add_overlay(&lapiz);

    let nombre_b = b.nombre.clone();
    let v2 = v.clone();
    boton.connect_clicked(move |_| {
        let activo = {
            let e = v2.e.borrow();
            e.con.is_some() && e.broker == nombre_b
        };
        if activo {
            ir_a(&v2, "explorador");
        } else {
            conectar(&v2, &nombre_b);
        }
    });
    let v2 = v.clone();
    let ancla = fondo.clone();
    lapiz.connect_clicked(move |_| editor(&v2, ancla.upcast_ref(), Some(k)));
    let envoltura = gtk::Box::new(gtk::Orientation::Vertical, 0);
    envoltura.append(&fondo);
    envoltura.add_css_class("mq-aparecer");
    v.brk.tarjetas.borrow_mut().push(Tarjeta { nombre: b.nombre.clone(), boton: boton.clone(), punto, estado });
    envoltura.upcast()
}

pub(crate) fn marcar_activo(v: &Rc<Vista>) {
    let (activo, est) = {
        let e = v.e.borrow();
        (if e.con.is_some() { e.broker.clone() } else { String::new() }, e.estado)
    };
    for t in v.brk.tarjetas.borrow().iter() {
        let es = t.nombre == activo;
        if es {
            t.boton.add_css_class("conectado");
        } else {
            t.boton.remove_css_class("conectado");
        }
        for c in ["on", "busy", "err"] {
            t.punto.remove_css_class(c);
        }
        if es {
            t.punto.add_css_class(match est {
                EstadoCon::Conectado => "on",
                EstadoCon::Error => "err",
                _ => "busy",
            });
        }
        t.estado.set_text(if !es {
            "Pulsa para conectar"
        } else {
            match est {
                EstadoCon::Conectado => "Conectado · pulsa para explorar",
                EstadoCon::Error => "Error · reintentando",
                _ => "Conectando…",
            }
        });
    }
}

// ── Editor ───────────────────────────────────────────────────────────────────

fn campo(rejilla: &gtk::Grid, fila: i32, txt: &str, w: &impl IsA<gtk::Widget>) {
    let l = etiqueta(txt, &["mq-form-et"]);
    l.set_xalign(1.0);
    rejilla.attach(&l, 0, fila, 1, 1);
    w.set_hexpand(true);
    rejilla.attach(w, 1, fila, 1, 1);
}

fn entrada(txt: &str, ph: &str) -> gtk::Entry {
    let e = gtk::Entry::new();
    e.set_text(txt);
    e.set_placeholder_text(Some(ph));
    e.add_css_class("mq-entrada");
    e
}

fn editor(v: &Rc<Vista>, ancla: &gtk::Widget, k: Option<usize>) {
    let b = k.and_then(|k| v.e.borrow().cfg.brokers.get(k).cloned()).unwrap_or_default();
    let pop = gtk::Popover::new();
    pop.add_css_class("mq-pop");
    pop.set_has_arrow(false);
    pop.set_parent(ancla);
    pop.set_position(gtk::PositionType::Bottom);
    let caja = gtk::Box::new(gtk::Orientation::Vertical, 12);
    caja.add_css_class("mq-panel");
    caja.append(&titulo(G_SERVIDOR, if k.is_some() { "Editar broker" } else { "Nuevo broker" }));
    let r = gtk::Grid::new();
    r.set_row_spacing(8);
    r.set_column_spacing(10);
    let nombre = entrada(&b.nombre, "Nombre");
    let host = entrada(&b.host, "broker.ejemplo.es");
    let puerto = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
    puerto.set_value(b.puerto as f64);
    puerto.add_css_class("mq-entrada");
    let tls = gtk::Switch::new();
    tls.add_css_class("glass-switch");
    tls.set_active(b.tls);
    tls.set_halign(gtk::Align::Start);
    let usuario = entrada(&b.usuario, "opcional");
    let clave = gtk::PasswordEntry::new();
    clave.set_text(&b.clave);
    clave.set_show_peek_icon(true);
    clave.add_css_class("mq-entrada");
    let cid = entrada(&b.client_id, "automático");
    let ka = gtk::SpinButton::with_range(5.0, 3600.0, 5.0);
    ka.set_value(b.keepalive as f64);
    ka.add_css_class("mq-entrada");
    campo(&r, 0, "Nombre", &nombre);
    campo(&r, 1, "Servidor", &host);
    campo(&r, 2, "Puerto", &puerto);
    campo(&r, 3, "TLS", &tls);
    campo(&r, 4, "Usuario", &usuario);
    campo(&r, 5, "Contraseña", &clave);
    campo(&r, 6, "Client ID", &cid);
    campo(&r, 7, "Keepalive (s)", &ka);
    caja.append(&r);
    {
        let puerto = puerto.clone();
        tls.connect_active_notify(move |s| {
            let p = puerto.value() as u16;
            if s.is_active() && p == 1883 {
                puerto.set_value(8883.0);
            } else if !s.is_active() && p == 8883 {
                puerto.set_value(1883.0);
            }
        });
    }
    let err = etiqueta("", &["mq-form-error"]);
    err.set_xalign(0.0);
    err.set_visible(false);
    caja.append(&err);

    let botones = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let borrar = boton_texto("\u{f1f8}", "Eliminar", "mq-boton");
    borrar.add_css_class("peligro");
    borrar.set_visible(k.is_some());
    let hueco = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    hueco.set_hexpand(true);
    let cancelar = boton_texto("", "Cancelar", "mq-boton");
    let guardar_b = boton_texto("\u{f00c}", if k.is_some() { "Guardar" } else { "Añadir" }, "mq-go");
    let conectar_b = boton_texto(G_ENLACE, "Guardar y conectar", "mq-go");
    botones.append(&borrar);
    botones.append(&hueco);
    botones.append(&cancelar);
    botones.append(&guardar_b);
    caja.append(&botones);
    let fila2 = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    conectar_b.set_hexpand(true);
    fila2.append(&conectar_b);
    caja.append(&fila2);
    pop.set_child(Some(&caja));

    {
        let p = pop.clone();
        cancelar.connect_clicked(move |_| p.popdown());
    }
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    // Borrar con confirmación (segundo clic)
    {
        let v2 = v.clone();
        let p = pop.clone();
        let confirmar = Rc::new(std::cell::Cell::new(false));
        borrar.connect_clicked(move |bt| {
            if !confirmar.get() {
                confirmar.set(true);
                if let Some(l) = bt.child().and_then(|c| c.last_child()).and_then(|l| l.downcast::<gtk::Label>().ok()) {
                    l.set_text("¿Seguro? Pulsa otra vez");
                }
                return;
            }
            let Some(k) = k else { return };
            let nombre = {
                let mut e = v2.e.borrow_mut();
                if k >= e.cfg.brokers.len() {
                    return;
                }
                e.cfg.brokers.remove(k).nombre
            };
            let activo = {
                let e = v2.e.borrow();
                e.broker == nombre
            };
            if activo {
                desconectar(&v2);
                let mut e = v2.e.borrow_mut();
                e.broker = e.cfg.brokers.first().map(|b| b.nombre.clone()).unwrap_or_default();
            }
            guardar(&v2);
            p.popdown();
            reconstruir(&v2);
            actualizar_barra(&v2);
        });
    }
    let recoger = {
        let base = b.clone();
        let v2 = v.clone();
        let err = err.clone();
        move || -> Option<String> {
            let mut nb = base.clone();
            nb.nombre = nombre.text().trim().to_string();
            nb.host = host.text().trim().to_string();
            nb.puerto = puerto.value() as u16;
            nb.tls = tls.is_active();
            nb.usuario = usuario.text().to_string();
            nb.clave = clave.text().to_string();
            nb.client_id = cid.text().trim().to_string();
            nb.keepalive = ka.value() as u64;
            let fallo = |m: &str| {
                err.set_text(m);
                err.set_visible(true);
            };
            if nb.nombre.is_empty() {
                fallo("El nombre no puede estar vacío");
                return None;
            }
            if nb.host.is_empty() || nb.host.contains(' ') || nb.host.contains("://") {
                fallo("Servidor no válido (solo el nombre o la IP, sin «mqtt://»)");
                return None;
            }
            let mut e = v2.e.borrow_mut();
            if e.cfg.brokers.iter().enumerate().any(|(i, x)| x.nombre == nb.nombre && Some(i) != k) {
                drop(e);
                fallo("Ya hay un broker con ese nombre");
                return None;
            }
            let viejo = k.and_then(|k| e.cfg.brokers.get(k)).map(|x| x.nombre.clone());
            match k {
                Some(k) if k < e.cfg.brokers.len() => e.cfg.brokers[k] = nb.clone(),
                _ => e.cfg.brokers.push(nb.clone()),
            }
            // Renombrado: arrastra baldosas, último y el broker actual
            if let Some(viejo) = viejo.filter(|o| *o != nb.nombre) {
                for t in e.cfg.baldosas.iter_mut().filter(|t| t.broker == viejo) {
                    t.broker = nb.nombre.clone();
                }
                if e.cfg.ultimo == viejo {
                    e.cfg.ultimo = nb.nombre.clone();
                }
                if e.broker == viejo {
                    e.broker = nb.nombre.clone();
                }
            }
            if e.broker.is_empty() {
                e.broker = nb.nombre.clone();
            }
            Some(nb.nombre)
        }
    };
    let recoger = Rc::new(recoger);
    {
        let v2 = v.clone();
        let p = pop.clone();
        let rc = recoger.clone();
        guardar_b.connect_clicked(move |_| {
            if rc().is_some() {
                guardar(&v2);
                p.popdown();
                reconstruir(&v2);
                actualizar_barra(&v2);
            }
        });
    }
    {
        let v2 = v.clone();
        let p = pop.clone();
        let rc = recoger.clone();
        conectar_b.connect_clicked(move |_| {
            if let Some(n) = rc() {
                guardar(&v2);
                p.popdown();
                reconstruir(&v2);
                conectar(&v2, &n);
            }
        });
    }
    pop.popup();
}
