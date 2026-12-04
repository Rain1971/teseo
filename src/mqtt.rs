//! Vista MQTT de Teseo: gestor de brokers, explorador de temas en vivo,
//! visor de mensajes, gráficas, panel de baldosas y publicación.
//!
//! API pública: [`vista`] devuelve el widget completo y [`CSS`] su hoja de estilo.
mod anim;
mod brokers;
mod cliente;
mod config;
mod datos;
mod explorador;
mod panel;
mod pintar;
mod publicar;

use anim::Latido;
use cliente::{Conexion, Evento, Mensaje};
use config::Config;
use datos::Arbol;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

/// Hoja de estilo de la vista (clases con prefijo `mq-`).
pub const CSS: &str = include_str!("mqtt/estilo.css");

// Glifos (Font Awesome dentro de MesloLGS NF)
pub(crate) const G_SERVIDOR: &str = "\u{f233}";
pub(crate) const G_ARBOL: &str = "\u{f0e8}";
pub(crate) const G_PANEL: &str = "\u{f009}";
pub(crate) const G_ENVIAR: &str = "\u{f1d8}";
pub(crate) const G_PAUSA: &str = "\u{f04c}";
pub(crate) const G_PLAY: &str = "\u{f04b}";
pub(crate) const G_MAS: &str = "\u{f067}";
pub(crate) const G_LAPIZ: &str = "\u{f040}";
pub(crate) const G_CERRAR: &str = "\u{f00d}";
pub(crate) const G_CANDADO: &str = "\u{f023}";
pub(crate) const G_AVISO: &str = "\u{f071}";
pub(crate) const G_CHINCHETA: &str = "\u{f08d}";
pub(crate) const G_COPIAR: &str = "\u{f0c5}";
pub(crate) const G_REPETIR: &str = "\u{f01e}";
pub(crate) const G_USUARIO: &str = "\u{f007}";
pub(crate) const G_RAYO: &str = "\u{f0e7}";
pub(crate) const G_ENLACE: &str = "\u{f0c1}";
pub(crate) const G_CORTAR: &str = "\u{f127}";
pub(crate) const G_GRAFICA: &str = "\u{f201}";
pub(crate) const G_HISTORIA: &str = "\u{f1da}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EstadoCon {
    Desconectado,
    Conectando,
    Conectado,
    Error,
}

pub(crate) struct Estado {
    pub cfg: Config,
    pub arbol: Arbol,
    pub con: Option<Conexion>,
    pub generacion: u64,
    /// Broker conectado (o el último elegido, si no hay conexión)
    pub broker: String,
    pub estado: EstadoCon,
    pub pausado: bool,
    pub t_pausa: f64,
    pub sel: Option<usize>,
    pub campo: String,
    pub ventana: f64,
    pub contador: u64,
    /// Mensaje del historial fijado en el visor (si no, el último en vivo)
    pub fijado: Option<Rc<Mensaje>>,
}

pub(crate) struct Barra {
    pub punto: gtk::Box,
    pub nombre: gtk::Label,
    pub detalle: gtk::Label,
    pub boton: gtk::Button,
    pub boton_txt: gtk::Label,
    pub boton_ico: gtk::Label,
    pub tasa: gtk::Label,
    pub total: gtk::Label,
    pub tasa_caja: gtk::Box,
    pub pausa: gtk::ToggleButton,
    pub pausa_ico: gtk::Label,
    pub publicar: gtk::ToggleButton,
    pub pestanas: Vec<(String, gtk::ToggleButton)>,
}

pub(crate) struct Vista {
    pub e: RefCell<Estado>,
    pub raiz: gtk::Box,
    pub pila: gtk::Stack,
    pub barra: Barra,
    pub aviso: gtk::Revealer,
    pub aviso_txt: gtk::Label,
    pub brk: brokers::Partes,
    pub exp: explorador::Partes,
    pub pan: panel::Partes,
    pub pubs: publicar::Partes,
    pub lat_arbol: OnceCell<Latido>,
    pub lat_grafica: OnceCell<Latido>,
}

/// Construye la vista MQTT completa.
pub fn vista() -> gtk::Widget {
    let cfg = Config::cargar();
    let broker = if cfg.broker(&cfg.ultimo).is_some() { cfg.ultimo.clone() } else { cfg.brokers.first().map(|b| b.nombre.clone()).unwrap_or_default() };
    let estado = Estado {
        cfg,
        arbol: Arbol::new(),
        con: None,
        generacion: 0,
        broker,
        estado: EstadoCon::Desconectado,
        pausado: false,
        t_pausa: 0.0,
        sel: None,
        campo: String::new(),
        ventana: 60.0,
        contador: 0,
        fijado: None,
    };

    let raiz = gtk::Box::new(gtk::Orientation::Vertical, 10);
    raiz.add_css_class("mq-vista");
    raiz.set_hexpand(true);
    raiz.set_vexpand(true);

    // ── Barra superior ──
    let (barra_w, barra) = construir_barra();
    raiz.append(&barra_w);

    // ── Aviso de error ──
    let aviso = gtk::Revealer::new();
    aviso.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    aviso.set_transition_duration(260);
    let aviso_caja = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    aviso_caja.add_css_class("mq-aviso");
    let ico = etiqueta(G_AVISO, &["mq-icono", "mq-aviso-ico"]);
    let aviso_txt = gtk::Label::new(None);
    aviso_txt.set_xalign(0.0);
    aviso_txt.set_hexpand(true);
    aviso_txt.set_wrap(true);
    aviso_txt.add_css_class("mq-aviso-txt");
    let aviso_x = boton_icono(G_CERRAR, "Cerrar aviso");
    aviso_caja.append(&ico);
    aviso_caja.append(&aviso_txt);
    aviso_caja.append(&aviso_x);
    aviso.set_child(Some(&aviso_caja));
    raiz.append(&aviso);

    // ── Cuerpo: páginas + cajón de publicación ──
    let cuerpo = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    cuerpo.set_vexpand(true);
    let pila = gtk::Stack::new();
    pila.set_hhomogeneous(false);
    pila.set_vhomogeneous(false);
    pila.set_hexpand(true);
    pila.set_vexpand(true);
    pila.set_transition_type(gtk::StackTransitionType::Crossfade);
    pila.set_transition_duration(200);
    let (brk_w, brk) = brokers::construir();
    let (exp_w, exp) = explorador::construir();
    let (pan_w, pan) = panel::construir();
    pila.add_named(&brk_w, Some("brokers"));
    pila.add_named(&exp_w, Some("explorador"));
    pila.add_named(&pan_w, Some("panel"));
    let (pub_w, pubs) = publicar::construir();
    cuerpo.append(&pila);
    cuerpo.append(&pub_w);
    raiz.append(&cuerpo);

    let v = Rc::new(Vista {
        e: RefCell::new(estado),
        raiz: raiz.clone(),
        pila,
        barra,
        aviso,
        aviso_txt,
        brk,
        exp,
        pan,
        pubs,
        lat_arbol: OnceCell::new(),
        lat_grafica: OnceCell::new(),
    });

    {
        let v2 = v.clone();
        aviso_x.connect_clicked(move |_| v2.aviso.set_reveal_child(false));
    }
    conectar_barra(&v);
    brokers::enlazar(&v);
    explorador::enlazar(&v);
    panel::enlazar(&v);
    publicar::enlazar(&v);

    // Contador de mensajes por segundo (solo con conexión abierta)
    {
        let w = Rc::downgrade(&v);
        glib::timeout_add_local(std::time::Duration::from_millis(1000), move || {
            let Some(v) = w.upgrade() else { return glib::ControlFlow::Break };
            let (n, total, con) = {
                let mut e = v.e.borrow_mut();
                let n = std::mem::take(&mut e.contador);
                (n, e.arbol.total, e.con.is_some())
            };
            if con || v.barra.tasa.text() != "0" {
                v.barra.tasa.set_text(&datos::cuenta(n));
                v.barra.total.set_text(&format!("{} en total", datos::cuenta(total)));
                if n > 0 {
                    v.barra.tasa_caja.add_css_class("activo");
                } else {
                    v.barra.tasa_caja.remove_css_class("activo");
                }
            }
            glib::ControlFlow::Continue
        });
    }

    actualizar_barra(&v);
    ir_a(&v, "brokers");
    ULTIMA.with(|u| *u.borrow_mut() = Rc::downgrade(&v));
    v.raiz.clone().upcast()
}

// ── Utilidades de widgets ────────────────────────────────────────────────────

pub(crate) fn etiqueta(txt: &str, clases: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(txt));
    for c in clases {
        l.add_css_class(c);
    }
    l
}

pub(crate) fn boton_icono(glifo: &str, ayuda: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.set_child(Some(&etiqueta(glifo, &["mq-icono"])));
    b.add_css_class("mq-boton-ico");
    b.set_tooltip_text(Some(ayuda));
    b.set_valign(gtk::Align::Center);
    b
}

pub(crate) fn boton_texto(glifo: &str, txt: &str, clase: &str) -> gtk::Button {
    let b = gtk::Button::new();
    let c = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    if !glifo.is_empty() {
        c.append(&etiqueta(glifo, &["mq-icono"]));
    }
    c.append(&gtk::Label::new(Some(txt)));
    b.set_child(Some(&c));
    b.add_css_class(clase);
    b
}

pub(crate) fn tarjeta(orient: gtk::Orientation, esp: i32) -> gtk::Box {
    let c = gtk::Box::new(orient, esp);
    c.add_css_class("mq-tarjeta");
    c
}

pub(crate) fn titulo(glifo: &str, txt: &str) -> gtk::Box {
    let c = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    c.append(&etiqueta(glifo, &["mq-icono", "mq-titulo-ico"]));
    c.append(&etiqueta(txt, &["mq-titulo"]));
    c
}

// ── Barra superior ───────────────────────────────────────────────────────────

fn construir_barra() -> (gtk::Box, Barra) {
    let barra = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    barra.add_css_class("mq-barra");

    // Pestañas
    let seg = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    seg.add_css_class("mq-seg");
    let mut pestanas = vec![];
    let mut primero: Option<gtk::ToggleButton> = None;
    for (nombre, glifo, txt) in [("brokers", G_SERVIDOR, "Brokers"), ("explorador", G_ARBOL, "Explorador"), ("panel", G_PANEL, "Panel")] {
        let b = gtk::ToggleButton::new();
        let c = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        c.append(&etiqueta(glifo, &["mq-icono"]));
        c.append(&gtk::Label::new(Some(txt)));
        b.set_child(Some(&c));
        b.add_css_class("mq-pestana");
        if let Some(p) = &primero {
            b.set_group(Some(p));
        } else {
            primero = Some(b.clone());
        }
        seg.append(&b);
        pestanas.push((nombre.to_string(), b));
    }
    barra.append(&seg);

    let hueco = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    hueco.set_hexpand(true);
    barra.append(&hueco);

    // Estado de la conexión
    let isla = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    isla.add_css_class("mq-isla");
    let punto = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    punto.add_css_class("mq-punto");
    punto.set_valign(gtk::Align::Center);
    let textos = gtk::Box::new(gtk::Orientation::Vertical, 0);
    textos.set_valign(gtk::Align::Center);
    let nombre = etiqueta("", &["mq-con-nombre"]);
    nombre.set_xalign(0.0);
    let detalle = etiqueta("", &["mq-con-detalle"]);
    detalle.set_xalign(0.0);
    textos.append(&nombre);
    textos.append(&detalle);
    let boton = gtk::Button::new();
    let bc = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let boton_ico = etiqueta(G_ENLACE, &["mq-icono"]);
    let boton_txt = gtk::Label::new(Some("Conectar"));
    bc.append(&boton_ico);
    bc.append(&boton_txt);
    boton.set_child(Some(&bc));
    boton.add_css_class("mq-go");
    boton.set_valign(gtk::Align::Center);
    isla.append(&punto);
    isla.append(&textos);
    isla.append(&boton);
    barra.append(&isla);

    // Tasa de mensajes + pausa
    let tasa_caja = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    tasa_caja.add_css_class("mq-isla");
    tasa_caja.add_css_class("mq-tasa");
    let rayo = etiqueta(G_RAYO, &["mq-icono", "mq-tasa-ico"]);
    let tv = gtk::Box::new(gtk::Orientation::Vertical, 0);
    tv.set_valign(gtk::Align::Center);
    let fila = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let tasa = etiqueta("0", &["mq-tasa-num"]);
    fila.append(&tasa);
    fila.append(&etiqueta("msg/s", &["mq-tasa-uni"]));
    let total = etiqueta("0 en total", &["mq-con-detalle"]);
    total.set_xalign(0.0);
    tv.append(&fila);
    tv.append(&total);
    let pausa = gtk::ToggleButton::new();
    let pausa_ico = etiqueta(G_PAUSA, &["mq-icono"]);
    pausa.set_child(Some(&pausa_ico));
    pausa.add_css_class("mq-boton-ico");
    pausa.set_tooltip_text(Some("Pausar la vista en vivo"));
    pausa.set_valign(gtk::Align::Center);
    tasa_caja.append(&rayo);
    tasa_caja.append(&tv);
    tasa_caja.append(&pausa);
    barra.append(&tasa_caja);

    let publicar = gtk::ToggleButton::new();
    let pc = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    pc.append(&etiqueta(G_ENVIAR, &["mq-icono"]));
    pc.append(&gtk::Label::new(Some("Publicar")));
    publicar.set_child(Some(&pc));
    publicar.add_css_class("mq-pestana");
    publicar.add_css_class("mq-isla-boton");
    barra.append(&publicar);

    (barra, Barra { punto, nombre, detalle, boton, boton_txt, boton_ico, tasa, total, tasa_caja, pausa, pausa_ico, publicar, pestanas })
}

fn conectar_barra(v: &Rc<Vista>) {
    for (nombre, b) in &v.barra.pestanas {
        let v2 = v.clone();
        let n = nombre.clone();
        b.connect_toggled(move |b| {
            if b.is_active() && v2.pila.visible_child_name().as_deref() != Some(n.as_str()) {
                ir_a(&v2, &n);
            }
        });
    }
    let v2 = v.clone();
    v.barra.boton.connect_clicked(move |_| {
        let (hay, nombre) = {
            let e = v2.e.borrow();
            (e.con.is_some(), e.broker.clone())
        };
        if hay {
            desconectar(&v2);
        } else if !nombre.is_empty() {
            conectar(&v2, &nombre);
        } else {
            ir_a(&v2, "brokers");
        }
    });
    let v2 = v.clone();
    v.barra.pausa.connect_toggled(move |b| {
        let p = b.is_active();
        {
            let mut e = v2.e.borrow_mut();
            e.pausado = p;
            e.t_pausa = cliente::ahora();
        }
        v2.barra.pausa_ico.set_text(if p { G_PLAY } else { G_PAUSA });
        b.set_tooltip_text(Some(if p { "Reanudar la vista en vivo" } else { "Pausar la vista en vivo" }));
        if p {
            b.add_css_class("activo");
        } else {
            b.remove_css_class("activo");
            refrescar_todo(&v2);
        }
    });
    let v2 = v.clone();
    v.barra.publicar.connect_toggled(move |b| {
        v2.pubs.cajon.set_reveal_child(b.is_active());
        if b.is_active() {
            publicar::al_abrir(&v2);
        }
    });
}

pub(crate) fn ir_a(v: &Rc<Vista>, pagina: &str) {
    v.pila.set_visible_child_name(pagina);
    for (n, b) in &v.barra.pestanas {
        if n == pagina && !b.is_active() {
            b.set_active(true);
        }
    }
    if pagina == "panel" {
        panel::reconstruir(v);
    }
    if pagina == "explorador" {
        refrescar_todo(v);
    }
}

pub(crate) fn actualizar_barra(v: &Rc<Vista>) {
    let (estado, nombre, host, hay) = {
        let e = v.e.borrow();
        let host = e.cfg.broker(&e.broker).map(|b| format!("{}{}:{}", if b.tls { "tls://" } else { "" }, b.host, b.puerto)).unwrap_or_default();
        (e.estado, e.broker.clone(), host, e.con.is_some())
    };
    let b = &v.barra;
    for c in ["on", "busy", "err"] {
        b.punto.remove_css_class(c);
    }
    let det = match estado {
        EstadoCon::Conectado => {
            b.punto.add_css_class("on");
            format!("Conectado · {host}")
        }
        EstadoCon::Conectando => {
            b.punto.add_css_class("busy");
            format!("Conectando… · {host}")
        }
        EstadoCon::Error => {
            b.punto.add_css_class("err");
            "Reintentando…".to_string()
        }
        EstadoCon::Desconectado => {
            if nombre.is_empty() {
                "Sin brokers".into()
            } else {
                format!("Desconectado · {host}")
            }
        }
    };
    b.nombre.set_text(if nombre.is_empty() { "MQTT" } else { &nombre });
    b.detalle.set_text(&det);
    b.boton_txt.set_text(if hay { "Desconectar" } else { "Conectar" });
    b.boton_ico.set_text(if hay { G_CORTAR } else { G_ENLACE });
    if hay {
        b.boton.add_css_class("peligro");
    } else {
        b.boton.remove_css_class("peligro");
    }
    brokers::marcar_activo(v);
}

pub(crate) fn mostrar_aviso(v: &Rc<Vista>, txt: &str) {
    v.aviso_txt.set_text(txt);
    v.aviso.set_reveal_child(true);
}

pub(crate) fn guardar(v: &Rc<Vista>) {
    let r = v.e.borrow().cfg.guardar();
    if let Err(err) = r {
        mostrar_aviso(v, &format!("No se pudo guardar la configuración: {err}"));
    }
}

// ── Conexión ─────────────────────────────────────────────────────────────────

pub(crate) fn conectar(v: &Rc<Vista>, nombre: &str) {
    let b = {
        let mut e = v.e.borrow_mut();
        let Some(b) = e.cfg.broker(nombre).cloned() else { return };
        if let Some(c) = e.con.take() {
            c.cerrar();
        }
        e.generacion += 1;
        e.arbol.vaciar();
        e.sel = None;
        e.fijado = None;
        e.campo.clear();
        e.broker = nombre.to_string();
        e.cfg.ultimo = nombre.to_string();
        e.estado = EstadoCon::Conectando;
        b
    };
    guardar(v);
    v.aviso.set_reveal_child(false);
    match cliente::conectar(&b) {
        Ok((con, rx)) => {
            let generacion = {
                let mut e = v.e.borrow_mut();
                e.con = Some(con);
                e.generacion
            };
            let v2 = v.clone();
            glib::MainContext::default().spawn_local(async move {
                while let Ok(lote) = rx.recv().await {
                    if !procesar(&v2, generacion, lote) {
                        break;
                    }
                }
            });
        }
        Err(err) => {
            v.e.borrow_mut().estado = EstadoCon::Desconectado;
            mostrar_aviso(v, &format!("No se pudo conectar a «{nombre}»: {err}"));
        }
    }
    actualizar_barra(v);
    explorador::refrescar_subs(v);
    explorador::seleccion_cambiada(v);
    ir_a(v, "explorador");
}

pub(crate) fn desconectar(v: &Rc<Vista>) {
    {
        let mut e = v.e.borrow_mut();
        if let Some(c) = e.con.take() {
            c.cerrar();
        }
        e.generacion += 1;
        e.estado = EstadoCon::Desconectado;
    }
    actualizar_barra(v);
    refrescar_todo(v);
}

/// Procesa un lote de eventos. Devuelve `false` si la conexión ya no es la actual.
fn procesar(v: &Rc<Vista>, generacion: u64, lote: Vec<Evento>) -> bool {
    let mut estado_cambio = false;
    let mut sel_cambio = 0usize;
    let mut error: Option<String> = None;
    let mut tocados: HashSet<String> = HashSet::new();
    let hay_baldosas = !v.pan.baldosas.borrow().is_empty();
    {
        let mut e = v.e.borrow_mut();
        if e.generacion != generacion {
            return false;
        }
        for ev in lote {
            match ev {
                Evento::Conectando => {
                    if e.estado != EstadoCon::Error {
                        e.estado = EstadoCon::Conectando;
                    }
                    estado_cambio = true;
                }
                Evento::Conectado => {
                    e.estado = EstadoCon::Conectado;
                    estado_cambio = true;
                    error = None;
                }
                Evento::Error(s) => {
                    e.estado = EstadoCon::Error;
                    estado_cambio = true;
                    error = Some(s);
                }
                Evento::Terminado => {
                    e.con = None;
                    e.estado = EstadoCon::Desconectado;
                    estado_cambio = true;
                }
                Evento::Mensaje(m) => {
                    e.contador += 1;
                    let tema = m.tema.clone();
                    let idx = e.arbol.insertar(Rc::new(m));
                    if idx.is_some() && idx == e.sel {
                        sel_cambio += 1;
                    }
                    if hay_baldosas {
                        tocados.insert(tema);
                    }
                }
            }
        }
    }
    if estado_cambio {
        actualizar_barra(v);
        match &error {
            Some(s) => mostrar_aviso(v, &format!("{s}. Reintentando automáticamente…")),
            None => {
                if v.e.borrow().estado == EstadoCon::Conectado {
                    v.aviso.set_reveal_child(false);
                }
            }
        }
    }
    let pausado = v.e.borrow().pausado;
    if !pausado {
        if let Some(l) = v.lat_arbol.get() {
            l.despertar();
        }
        if sel_cambio > 0 {
            explorador::mensaje_nuevo(v, sel_cambio);
        }
        if !tocados.is_empty() {
            panel::mensajes(v, &tocados);
        }
    }
    true
}

pub(crate) fn refrescar_todo(v: &Rc<Vista>) {
    v.e.borrow_mut().arbol.sucio = true;
    if let Some(l) = v.lat_arbol.get() {
        l.despertar();
    }
    explorador::seleccion_cambiada(v);
    panel::mensajes(v, &HashSet::new());
}

// ── Prueba automática (solo para el banco de pruebas) ────────────────────────

thread_local! {
    static ULTIMA: RefCell<std::rc::Weak<Vista>> = const { RefCell::new(std::rc::Weak::new()) };
}

/// Conecta al broker indicado, selecciona un tema numérico, fija baldosas y
/// acaba en `pagina`. Pensado para pruebas sin interacción (TESEO_PRUEBA="mqtt:broker:pagina").
pub fn prueba_automatica(broker: &str, pagina: &str) {
    let Some(v) = ULTIMA.with(|u| u.borrow().upgrade()) else { return };
    conectar(&v, broker);
    let pagina = pagina.to_string();
    glib::timeout_add_local_once(std::time::Duration::from_secs(5), move || {
        let elegido = {
            let e = v.e.borrow();
            let mut cands: Vec<(usize, usize)> = e.arbol.nodos.iter().enumerate().filter(|(_, n)| !n.series.is_empty()).map(|(i, n)| (n.series.len(), i)).collect();
            cands.sort();
            cands.last().map(|c| c.1)
        };
        if let Some(i) = elegido {
            explorador::seleccionar(&v, Some(i));
        }
        // Fija todas las hojas con datos
        let hojas: Vec<(String, String)> = {
            let e = v.e.borrow();
            e.arbol.nodos.iter().filter(|n| n.hijos.is_empty() && n.ultimo.is_some()).map(|n| (n.ruta.clone(), n.series.first().map(|s| s.campo.clone()).unwrap_or_default())).take(6).collect()
        };
        if pagina == "panel" {
            for (t, c) in hojas {
                panel::fijar(&v, &t, &c);
            }
        }
        if pagina == "eco" {
            // Publica y comprueba que vuelve por la suscripción
            let base = v.e.borrow().arbol.nodos.iter().find(|n| n.nombre == "casa").map(|n| n.ruta.clone());
            if let Some(base) = base {
                let tema = format!("{base}/eco");
                if let Some(c) = &v.e.borrow().con {
                    let _ = c.publicar(&tema, br#"{"eco": 7}"#.to_vec(), 1, false);
                }
                let v2 = v.clone();
                glib::timeout_add_local_once(std::time::Duration::from_secs(3), move || {
                    let ok = v2.e.borrow().arbol.por_ruta(&tema).is_some();
                    eprintln!("ECO {}: {tema}", if ok { "OK" } else { "FALLO" });
                });
            }
        } else if pagina == "publicar" {
            v.barra.publicar.set_active(true);
        } else if pagina != "explorador" {
            ir_a(&v, &pagina);
        }
    });
}
