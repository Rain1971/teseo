//! Gestión de servidores SFTP: alta, edición, contraseña en el llavero y
//! conexión desde un panel (normalmente el de la derecha de la pantalla
//! partida, para mandar y recibir archivos).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::panel::{Panel, Ubic};
use crate::remoto::{self, Conexion, Servidor};
use crate::ui;

thread_local! {
    static CONEXIONES: RefCell<HashMap<String, Arc<Conexion>>> = RefCell::new(HashMap::new());
    static AL_CAMBIAR: RefCell<Vec<Box<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

pub fn al_cambiar(f: impl Fn() + 'static) {
    AL_CAMBIAR.with_borrow_mut(|v| v.push(Box::new(f)));
}

fn avisar() {
    AL_CAMBIAR.with_borrow(|v| v.iter().for_each(|f| f()));
}

pub fn conectado(s: &Servidor) -> bool {
    CONEXIONES.with_borrow(|c| c.contains_key(&s.clave_llavero()))
}

pub fn desconectar(s: &Servidor) {
    if let Some(c) = CONEXIONES.with_borrow_mut(|m| m.remove(&s.clave_llavero())) {
        remoto::rt().spawn(async move { c.cerrar().await });
        ui::aviso(&format!("Desconectado de {}", s.titulo()));
        avisar();
    }
}

const COLORES: [&str; 8] = ["#a6e3a1", "#89b4fa", "#cba6f7", "#f9e2af", "#fab387", "#f38ba8", "#94e2d5", "#f5c2e7"];

/// Alta o edición de un servidor.
pub fn dialogo(existente: Option<Servidor>, panel: Weak<Panel>) {
    let editar = existente.is_some();
    let s = existente.clone().unwrap_or(Servidor { puerto: 22, color: COLORES[remoto::cargar_servidores().len() % COLORES.len()].into(), ..Default::default() });
    let m = ui::modal(
        if editar { "Editar servidor" } else { "Nuevo servidor SFTP" },
        "Usuario y contraseña (o tu clave SSH). La contraseña se guarda en el llavero de GNOME.",
    );
    m.ancho(560);
    let nombre = gtk::Entry::new();
    nombre.set_text(&s.nombre);
    nombre.set_placeholder_text(Some("Mi servidor"));
    let host = gtk::Entry::new();
    host.set_text(&s.host);
    host.set_placeholder_text(Some("servidor.ejemplo.com"));
    let puerto = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
    puerto.set_value(s.puerto as f64);
    let usuario = gtk::Entry::new();
    let yo = std::env::var("USER").unwrap_or_default();
    usuario.set_text(if s.usuario.is_empty() { &yo } else { &s.usuario });
    let pass = gtk::PasswordEntry::new();
    pass.set_show_peek_icon(true);
    pass.set_placeholder_text(Some(if editar { "(sin cambios)" } else { "vacío = clave SSH" }));
    let ruta = gtk::Entry::new();
    ruta.set_text(&s.ruta);
    ruta.set_placeholder_text(Some("vacío = carpeta personal"));
    let recordar = gtk::CheckButton::with_label("Recordar la contraseña");
    recordar.set_active(true);

    let f1 = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    f1.append(&ui::campo("SERVIDOR", &host));
    let cp = ui::campo("PUERTO", &puerto);
    cp.set_hexpand(false);
    f1.append(&cp);
    let f2 = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    f2.append(&ui::campo("USUARIO", &usuario));
    f2.append(&ui::campo("CONTRASEÑA", &pass));
    m.cuerpo.append(&ui::campo("NOMBRE", &nombre));
    m.cuerpo.append(&f1);
    m.cuerpo.append(&f2);
    m.cuerpo.append(&ui::campo("CARPETA INICIAL", &ruta));
    // Color.
    let color = Rc::new(RefCell::new(s.color.clone()));
    let fila_col = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    fila_col.append(&ui::etiqueta("COLOR  ", "etiqueta-campo"));
    for c in COLORES {
        let b = gtk::Button::new();
        b.add_css_class("mini");
        b.set_child(Some(&crate::etiquetas::circulo(c, 16)));
        let col = color.clone();
        b.connect_clicked(move |_| *col.borrow_mut() = c.to_string());
        fila_col.append(&b);
    }
    m.cuerpo.append(&fila_col);
    m.cuerpo.append(&recordar);

    if editar {
        let borrar = ui::boton_texto("Eliminar", "secundario");
        m.botones.append(&borrar);
        let (s2, mw) = (s.clone(), Rc::downgrade(&m));
        borrar.connect_clicked(move |_| {
            let mut v = remoto::cargar_servidores();
            v.retain(|x| x.clave_llavero() != s2.clave_llavero());
            remoto::guardar_servidores(&v);
            let k = s2.clave_llavero();
            std::thread::spawn(move || crate::config::olvidar_contrasena(&k));
            desconectar(&s2);
            avisar();
            if let Some(m) = mw.upgrade() {
                m.cerrar();
            }
        });
    }
    m.boton_cerrar("Cancelar");
    let guardar = ui::boton_texto("Guardar", "secundario");
    m.botones.append(&guardar);
    let conectar_b = m.boton_principal("Guardar y conectar");

    let hecho = {
        let mw = Rc::downgrade(&m);
        let viejo = existente.clone();
        Rc::new(move |conectar_ya: bool| {
            if host.text().trim().is_empty() {
                host.grab_focus();
                return;
            }
            let nuevo = Servidor {
                nombre: nombre.text().trim().to_string(),
                host: host.text().trim().to_string(),
                puerto: puerto.value() as u16,
                usuario: usuario.text().trim().to_string(),
                ruta: ruta.text().trim().to_string(),
                color: color.borrow().clone(),
            };
            let mut v = remoto::cargar_servidores();
            if let Some(o) = &viejo {
                v.retain(|x| x.clave_llavero() != o.clave_llavero());
            }
            v.retain(|x| x.clave_llavero() != nuevo.clave_llavero());
            v.push(nuevo.clone());
            remoto::guardar_servidores(&v);
            let p = pass.text().to_string();
            if recordar.is_active() && !p.is_empty() {
                let (k, val) = (nuevo.clave_llavero(), p.clone());
                std::thread::spawn(move || crate::config::guardar_contrasena(&k, &val));
            }
            avisar();
            if let Some(m) = mw.upgrade() {
                m.cerrar();
            }
            if conectar_ya && let Some(pn) = panel.upgrade() {
                conectar_con(nuevo, if p.is_empty() { None } else { Some(p) }, &pn);
            }
        })
    };
    let h = hecho.clone();
    guardar.connect_clicked(move |_| h(false));
    let h = hecho.clone();
    conectar_b.connect_clicked(move |_| h(true));
}

/// Conecta (o reutiliza la conexión) y abre el servidor en el panel.
pub fn conectar(s: Servidor, panel: &Rc<Panel>) {
    if let Some(c) = CONEXIONES.with_borrow(|m| m.get(&s.clave_llavero()).cloned()) {
        let r = if s.ruta.is_empty() { c.casa.clone() } else { s.ruta.clone() };
        panel.ir(Ubic::Remota(c, r));
        return;
    }
    let pw = Rc::downgrade(panel);
    glib::spawn_future_local(async move {
        let k = s.clave_llavero();
        let pass = gio::spawn_blocking(move || crate::config::contrasena(&k)).await.ok().flatten();
        if let Some(p) = pw.upgrade() {
            conectar_con(s, pass, &p);
        }
    });
}

fn conectar_con(s: Servidor, pass: Option<String>, panel: &Rc<Panel>) {
    let (tx, rx) = async_channel::unbounded::<remoto::PreguntaHost>();
    // Preguntas sobre la clave del servidor (servidor nuevo).
    glib::spawn_future_local(async move {
        while let Ok(p) = rx.recv().await {
            preguntar_host(p);
        }
    });
    ui::aviso(&format!("Conectando con {}…", s.titulo()));
    let pw = Rc::downgrade(panel);
    glib::spawn_future_local(async move {
        let (s2, p2) = (s.clone(), pass.clone());
        let r = remoto::en_rt(async move { remoto::conectar(s2, p2, tx).await }).await;
        match r {
            Ok(c) => {
                CONEXIONES.with_borrow_mut(|m| m.insert(s.clave_llavero(), c.clone()));
                avisar();
                let ruta = if s.ruta.is_empty() { c.casa.clone() } else { s.ruta.clone() };
                ui::aviso(&format!("Conectado a {}", s.titulo()));
                if let Some(p) = pw.upgrade() {
                    p.ir(Ubic::Remota(c, ruta));
                }
            }
            Err(e) if e.contains("pide contraseña") || e.contains("incorrectos") => {
                let fallo = pass.is_some();
                let s3 = s.clone();
                pedir_pass(&s, fallo, move |p, recordar| {
                    if recordar {
                        let (k, v) = (s3.clave_llavero(), p.clone());
                        std::thread::spawn(move || crate::config::guardar_contrasena(&k, &v));
                    }
                    if let Some(pn) = pw.upgrade() {
                        conectar_con(s3.clone(), Some(p), &pn);
                    }
                });
            }
            Err(e) => ui::aviso_error(&e),
        }
    });
}

fn pedir_pass(s: &Servidor, fallo: bool, hecho: impl Fn(String, bool) + 'static) {
    let sub = if fallo {
        format!("Contraseña incorrecta para {}@{}", s.usuario, s.host)
    } else {
        format!("{}@{} pide contraseña", s.usuario, s.host)
    };
    let m = ui::modal("Contraseña", &sub);
    let p = gtk::PasswordEntry::new();
    p.set_show_peek_icon(true);
    let rec = gtk::CheckButton::with_label("Recordar en el llavero");
    rec.set_active(true);
    m.cuerpo.append(&p);
    m.cuerpo.append(&rec);
    m.boton_cerrar("Cancelar");
    let ok = m.boton_principal("Conectar");
    let hecho = Rc::new(hecho);
    let acepta = {
        let (mw, p, rec, h) = (Rc::downgrade(&m), p.clone(), rec.clone(), hecho.clone());
        Rc::new(move || {
            let t = p.text().to_string();
            if t.is_empty() {
                return;
            }
            if let Some(m) = mw.upgrade() {
                m.cerrar();
            }
            h(t, rec.is_active());
        })
    };
    let a = acepta.clone();
    ok.connect_clicked(move |_| a());
    let a = acepta.clone();
    p.connect_activate(move |_| a());
    glib::timeout_add_local_once(std::time::Duration::from_millis(60), move || {
        p.grab_focus();
    });
}

fn preguntar_host(p: remoto::PreguntaHost) {
    let m = ui::modal(
        "Servidor nuevo",
        &format!("Es la primera vez que te conectas a {}. Comprueba que la huella coincide con la del servidor antes de seguir.", p.host),
    );
    let h = ui::etiqueta(&p.huella, "vr-codigo");
    h.set_selectable(true);
    h.set_wrap(true);
    h.set_xalign(0.0);
    let marco = gtk::Box::new(gtk::Orientation::Vertical, 0);
    marco.add_css_class("vr-codigo-marco");
    h.set_margin_start(10);
    marco.append(&h);
    m.cuerpo.append(&marco);
    let no = ui::boton_texto("Cancelar", "secundario");
    m.botones.append(&no);
    let si = m.boton_principal("Confiar y conectar");
    let respondido = Rc::new(std::cell::Cell::new(false));
    let r = p.responder.clone();
    let (mw, resp) = (Rc::downgrade(&m), respondido.clone());
    si.connect_clicked(move |_| {
        resp.set(true);
        let _ = r.send_blocking(true);
        if let Some(m) = mw.upgrade() {
            m.cerrar();
        }
    });
    let r = p.responder.clone();
    let (mw, resp) = (Rc::downgrade(&m), respondido.clone());
    no.connect_clicked(move |_| {
        resp.set(true);
        let _ = r.send_blocking(false);
        if let Some(m) = mw.upgrade() {
            m.cerrar();
        }
    });
    let r = p.responder.clone();
    m.al_cerrar(move || {
        if !respondido.replace(true) {
            let _ = r.send_blocking(false);
        }
    });
}
