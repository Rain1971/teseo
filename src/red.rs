//! Unidades de red montadas con GIO/GVfs (SMB, SFTP, FTP, WebDAV, NFS…).
//! Una vez montadas se ven como carpetas locales en
//! `/run/user/<uid>/gvfs`, así que todo Teseo funciona sobre ellas.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};

use crate::panel::Panel;
use crate::ui;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LugarRed {
    pub nombre: String,
    pub uri: String,
    #[serde(default)]
    pub usuario: String,
    #[serde(default)]
    pub dominio: String,
}

#[derive(Serialize, Deserialize, Default)]
struct Archivo {
    #[serde(default, rename = "lugar")]
    lugares: Vec<LugarRed>,
}

fn ruta() -> std::path::PathBuf {
    crate::config::dir().join("red.toml")
}

pub fn lugares() -> Vec<LugarRed> {
    std::fs::read_to_string(ruta()).ok().and_then(|t| toml::from_str::<Archivo>(&t).ok()).map(|a| a.lugares).unwrap_or_default()
}

fn guardar(v: Vec<LugarRed>) {
    if let Ok(t) = toml::to_string_pretty(&Archivo { lugares: v }) {
        crate::config::escribir_privado(&ruta(), &t);
    }
}

pub fn olvidar(uri: &str) {
    let mut v = lugares();
    v.retain(|l| l.uri != uri);
    guardar(v);
    let k = format!("red:{uri}");
    std::thread::spawn(move || crate::config::olvidar_contrasena(&k));
}

/// Montajes de red activos (los locales los lleva la sección Dispositivos).
pub fn montajes() -> Vec<gio::Mount> {
    gio::VolumeMonitor::get()
        .mounts()
        .into_iter()
        .filter(|m| m.root().uri_scheme().is_some_and(|s| s != "file"))
        .collect()
}

thread_local! {
    static AL_CAMBIAR: std::cell::RefCell<Vec<Box<dyn Fn()>>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn al_cambiar(f: impl Fn() + 'static) {
    AL_CAMBIAR.with_borrow_mut(|v| v.push(Box::new(f)));
}

pub fn avisar() {
    AL_CAMBIAR.with_borrow(|v| v.iter().for_each(|f| f()));
}

/// Vigila montajes y desmontajes del sistema.
pub fn vigilar() {
    let vm = gio::VolumeMonitor::get();
    vm.connect_mount_added(|_, _| avisar());
    vm.connect_mount_removed(|_, _| avisar());
    vm.connect_mount_changed(|_, _| avisar());
    // Mantener vivo el monitor.
    std::mem::forget(vm);
}

/// Monta `uri` (si hace falta) y abre su carpeta en el panel.
pub fn montar_uri(uri: &str, panel: Weak<Panel>) {
    montar(uri, "", "", None, false, panel);
}

fn montar(uri: &str, usuario: &str, dominio: &str, contrasena: Option<String>, recordar: bool, panel: Weak<Panel>) {
    let f = gio::File::for_uri(uri);
    let op = gio::MountOperation::new();
    if !usuario.is_empty() {
        op.set_username(Some(usuario));
    }
    if !dominio.is_empty() {
        op.set_domain(Some(dominio));
    }
    let intentos = Rc::new(Cell::new(0));
    let clave = format!("red:{uri}");
    let pass = Rc::new(std::cell::RefCell::new(contrasena));
    {
        let (intentos, pass, usuario, clave) = (intentos.clone(), pass.clone(), usuario.to_string(), clave.clone());
        op.connect_ask_password(move |op, mensaje, user_def, _dom, flags| {
            let n = intentos.get() + 1;
            intentos.set(n);
            // Primer intento: lo que ya sabemos (o anónimo si se permite).
            if n == 1 {
                if let Some(p) = pass.borrow().clone() {
                    if !usuario.is_empty() {
                        op.set_username(Some(&usuario));
                    }
                    op.set_password(Some(&p));
                    op.set_password_save(gio::PasswordSave::Never);
                    op.reply(gio::MountOperationResult::Handled);
                    return;
                }
                if usuario.is_empty() && flags.contains(gio::AskPasswordFlags::ANONYMOUS_SUPPORTED) {
                    op.set_anonymous(true);
                    op.reply(gio::MountOperationResult::Handled);
                    return;
                }
            }
            if n > 4 {
                op.reply(gio::MountOperationResult::Aborted);
                return;
            }
            pedir_credenciales(op, mensaje, if usuario.is_empty() { user_def } else { &usuario }, n > 1, clave.clone(), recordar);
        });
    }
    op.connect_local("ask-question", false, |args| {
        // Normalmente: aceptar la huella de un servidor nuevo.
        let op = args[0].get::<gio::MountOperation>().ok()?;
        let mensaje = args[1].get::<String>().unwrap_or_default();
        let opciones: Vec<String> = args[2].get::<glib::StrV>().map(|v| v.iter().map(|s| s.to_string()).collect()).unwrap_or_default();
        let m = ui::modal("El servidor pregunta", &mensaje);
        for (i, o) in opciones.iter().enumerate().rev() {
            let b = if i == 0 { ui::boton_texto(o, "secundario") } else { ui::boton_texto(o, "primario") };
            let (op2, mw) = (op.clone(), Rc::downgrade(&m));
            b.connect_clicked(move |_| {
                op2.set_choice(i as i32);
                op2.reply(gio::MountOperationResult::Handled);
                if let Some(m) = mw.upgrade() {
                    m.cerrar();
                }
            });
            m.botones.append(&b);
        }
        None
    });
    ui::aviso(&format!("Conectando con {}…", host_de(uri)));
    let f2 = f.clone();
    let uri = uri.to_string();
    let op_vivo = op.clone();
    f.mount_enclosing_volume(gio::MountMountFlags::NONE, Some(&op), gio::Cancellable::NONE, move |r| {
        let ok = match r {
            Ok(()) => true,
            Err(e) if e.matches(gio::IOErrorEnum::AlreadyMounted) => true,
            Err(e) if e.matches(gio::IOErrorEnum::FailedHandled) => false,
            Err(e) => {
                ui::aviso_error(&format!("No se pudo montar {}: {}", host_de(&uri), e.message()));
                false
            }
        };
        if !ok {
            return;
        }
        let _ = &op_vivo;
        avisar();
        match f2.path() {
            Some(p) => {
                if let Some(panel) = panel.upgrade() {
                    panel.ir_local(p);
                }
            }
            None => ui::aviso_error("Montado, pero GVfs no ofrece una ruta local (¿falta gvfs-fuse?)"),
        }
    });
}

fn pedir_credenciales(op: &gio::MountOperation, mensaje: &str, usuario: &str, fallo: bool, clave: String, recordar: bool) {
    let sub = if fallo { format!("Datos incorrectos. {mensaje}") } else { mensaje.to_string() };
    let m = ui::modal("Credenciales", &sub);
    let u = gtk::Entry::new();
    u.set_text(usuario);
    let p = gtk::PasswordEntry::new();
    p.set_show_peek_icon(true);
    let rec = gtk::CheckButton::with_label("Recordar en el llavero");
    rec.set_active(recordar);
    m.cuerpo.append(&ui::campo("USUARIO", &u));
    m.cuerpo.append(&ui::campo("CONTRASEÑA", &p));
    m.cuerpo.append(&rec);
    let cancelar = ui::boton_texto("Cancelar", "secundario");
    m.botones.append(&cancelar);
    let ok = m.boton_principal("Conectar");
    let respondido = Rc::new(Cell::new(false));
    {
        let (op, mw, r) = (op.clone(), Rc::downgrade(&m), respondido.clone());
        cancelar.connect_clicked(move |_| {
            r.set(true);
            op.reply(gio::MountOperationResult::Aborted);
            if let Some(m) = mw.upgrade() {
                m.cerrar();
            }
        });
    }
    {
        let (op, r) = (op.clone(), respondido.clone());
        m.al_cerrar(move || {
            if !r.replace(true) {
                op.reply(gio::MountOperationResult::Aborted);
            }
        });
    }
    let aceptar = {
        let (op, mw, r, u, p, rec) = (op.clone(), Rc::downgrade(&m), respondido.clone(), u.clone(), p.clone(), rec.clone());
        Rc::new(move || {
            r.set(true);
            op.set_username(Some(&u.text()));
            op.set_password(Some(&p.text()));
            op.set_password_save(gio::PasswordSave::Never);
            if rec.is_active() {
                let (k, v) = (clave.clone(), p.text().to_string());
                std::thread::spawn(move || crate::config::guardar_contrasena(&k, &v));
            }
            op.reply(gio::MountOperationResult::Handled);
            if let Some(m) = mw.upgrade() {
                m.cerrar();
            }
        })
    };
    let a = aceptar.clone();
    ok.connect_clicked(move |_| a());
    let a = aceptar.clone();
    p.connect_activate(move |_| a());
    let foco = if usuario.is_empty() { u.upcast::<gtk::Widget>() } else { p.upcast() };
    glib::timeout_add_local_once(std::time::Duration::from_millis(60), move || {
        foco.grab_focus();
    });
}

fn host_de(uri: &str) -> String {
    uri.split("://").nth(1).unwrap_or(uri).split('/').next().unwrap_or(uri).rsplit('@').next().unwrap_or(uri).to_string()
}

/// Abre un lugar guardado con su contraseña del llavero.
pub fn abrir_lugar(l: &LugarRed, panel: Weak<Panel>) {
    let l = l.clone();
    glib::spawn_future_local(async move {
        let k = format!("red:{}", l.uri);
        let pass = gio::spawn_blocking(move || crate::config::contrasena(&k)).await.ok().flatten();
        montar(&l.uri, &l.usuario, &l.dominio, pass, pass_recordada(), panel);
    });
}

fn pass_recordada() -> bool {
    true
}

pub fn desmontar(m: &gio::Mount) {
    let nombre = m.name();
    m.unmount_with_operation(gio::MountUnmountFlags::NONE, gio::MountOperation::NONE, gio::Cancellable::NONE, move |r| match r {
        Ok(()) => {
            ui::aviso(&format!("«{nombre}» desconectado"));
            avisar();
        }
        Err(e) => ui::aviso_error(&format!("No se pudo desconectar: {}", e.message())),
    });
}

struct Protocolo {
    clave: &'static str,
    glifo: &'static str,
    color: &'static str,
    nombre: &'static str,
    desc: &'static str,
    puerto: &'static str,
    ruta: &'static str,
}

const PROTOCOLOS: [Protocolo; 6] = [
    Protocolo { clave: "smb", glifo: "\u{f17a}", color: "#89b4fa", nombre: "Windows / SMB", desc: "Carpetas compartidas, NAS", puerto: "", ruta: "Recurso compartido" },
    Protocolo { clave: "sftp", glifo: "\u{f489}", color: "#a6e3a1", nombre: "SFTP", desc: "Servidor SSH montado", puerto: "22", ruta: "Carpeta" },
    Protocolo { clave: "ftp", glifo: "\u{f0ed}", color: "#f9e2af", nombre: "FTP", desc: "Servidor FTP clásico", puerto: "21", ruta: "Carpeta" },
    Protocolo { clave: "davs", glifo: "\u{f0c2}", color: "#cba6f7", nombre: "WebDAV", desc: "Nextcloud, ownCloud…", puerto: "", ruta: "Ruta (p. ej. remote.php/dav/files/yo)" },
    Protocolo { clave: "nfs", glifo: "\u{f0a0}", color: "#fab387", nombre: "NFS", desc: "Exportaciones Unix", puerto: "", ruta: "Exportación (p. ej. /srv/datos)" },
    Protocolo { clave: "afp", glifo: "\u{f179}", color: "#f5c2e7", nombre: "AFP", desc: "Mac antiguos", puerto: "", ruta: "Volumen" },
];

/// Diálogo «Conectar a la red»: tarjetas de protocolo y cuatro campos.
pub fn dialogo(panel: Weak<Panel>) {
    let m = ui::modal("Conectar a una unidad de red", "Elige el tipo, escribe el servidor y listo. Se monta como una carpeta más.");
    m.ancho(640);
    let elegido = Rc::new(Cell::new(0usize));
    let rejilla = gtk::Grid::new();
    rejilla.set_column_spacing(8);
    rejilla.set_row_spacing(8);
    rejilla.set_column_homogeneous(true);
    let mut tarjetas = Vec::new();
    for (i, p) in PROTOCOLOS.iter().enumerate() {
        let t = ui::tarjeta(p.glifo, p.color, p.nombre, p.desc);
        rejilla.attach(&t, (i % 3) as i32, (i / 3) as i32, 1, 1);
        tarjetas.push(t);
    }
    tarjetas[0].add_css_class("elegida");
    m.cuerpo.append(&rejilla);

    let host = gtk::Entry::new();
    host.set_placeholder_text(Some("nas.local o 192.168.1.20"));
    let puerto = gtk::Entry::new();
    puerto.set_placeholder_text(Some("auto"));
    puerto.set_width_chars(6);
    puerto.set_hexpand(false);
    let recurso = gtk::Entry::new();
    recurso.set_placeholder_text(Some("compartido"));
    let usuario = gtk::Entry::new();
    usuario.set_placeholder_text(Some("vacío = invitado"));
    let pass = gtk::PasswordEntry::new();
    pass.set_show_peek_icon(true);
    let dominio = gtk::Entry::new();
    dominio.set_placeholder_text(Some("WORKGROUP"));
    let nombre = gtk::Entry::new();
    nombre.set_placeholder_text(Some("Nombre en la barra lateral (opcional)"));
    let recordar = gtk::CheckButton::with_label("Guardar en la barra lateral (contraseña en el llavero)");
    recordar.set_active(true);

    let f1 = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    f1.append(&ui::campo("SERVIDOR", &host));
    let cp = ui::campo("PUERTO", &puerto);
    cp.set_hexpand(false);
    f1.append(&cp);
    let rot_recurso = ui::campo("RECURSO COMPARTIDO", &recurso);
    let f2 = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    f2.append(&rot_recurso);
    let cd = ui::campo("DOMINIO", &dominio);
    f2.append(&cd);
    let f3 = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    f3.append(&ui::campo("USUARIO", &usuario));
    f3.append(&ui::campo("CONTRASEÑA", &pass));
    m.cuerpo.append(&f1);
    m.cuerpo.append(&f2);
    m.cuerpo.append(&f3);
    m.cuerpo.append(&nombre);
    m.cuerpo.append(&recordar);
    let vista_uri = ui::etiqueta("", "vr-nav");
    vista_uri.set_xalign(0.0);
    vista_uri.set_selectable(true);
    m.cuerpo.append(&vista_uri);

    let construir = {
        let (el, host, puerto, recurso) = (elegido.clone(), host.clone(), puerto.clone(), recurso.clone());
        Rc::new(move || -> String {
            let p = &PROTOCOLOS[el.get()];
            let h = host.text().trim().to_string();
            let mut s = format!("{}://{}", p.clave, h);
            let pu = puerto.text().trim().to_string();
            if !pu.is_empty() {
                s.push(':');
                s.push_str(&pu);
            }
            let r = recurso.text().trim().trim_start_matches('/').to_string();
            if !r.is_empty() {
                s.push('/');
                s.push_str(&r);
            }
            s
        })
    };
    let refrescar = {
        let (c, v, el, rot, cd) = (construir.clone(), vista_uri.clone(), elegido.clone(), rot_recurso.clone(), cd.clone());
        Rc::new(move || {
            v.set_text(&format!("\u{f0c1}  {}", c()));
            if let Some(l) = rot.first_child().and_downcast::<gtk::Label>() {
                l.set_text(&PROTOCOLOS[el.get()].ruta.to_uppercase());
            }
            cd.set_visible(PROTOCOLOS[el.get()].clave == "smb");
        })
    };
    for (i, t) in tarjetas.iter().enumerate() {
        let (el, ts, r, pu) = (elegido.clone(), tarjetas.clone(), refrescar.clone(), puerto.clone());
        t.connect_clicked(move |_| {
            el.set(i);
            for (j, x) in ts.iter().enumerate() {
                if j == i {
                    x.add_css_class("elegida");
                } else {
                    x.remove_css_class("elegida");
                }
            }
            pu.set_placeholder_text(Some(if PROTOCOLOS[i].puerto.is_empty() { "auto" } else { PROTOCOLOS[i].puerto }));
            r();
        });
    }
    for e in [&host, &puerto, &recurso] {
        let r = refrescar.clone();
        e.connect_changed(move |_| r());
    }
    refrescar();

    // Explorar la red (equipos anunciados por DNS-SD / SMB).
    let explorar = ui::boton_texto("\u{f002}  Explorar la red", "secundario");
    m.botones.append(&explorar);
    {
        let (mw, pw) = (Rc::downgrade(&m), panel.clone());
        explorar.connect_clicked(move |_| {
            if let Some(m) = mw.upgrade() {
                m.cerrar();
            }
            explorar_red(pw.clone());
        });
    }
    m.boton_cerrar("Cancelar");
    let ok = m.boton_principal("Conectar");
    let aceptar = {
        let mw = Rc::downgrade(&m);
        let (c, host, usuario, pass, dominio, nombre, recordar, el) =
            (construir.clone(), host.clone(), usuario.clone(), pass.clone(), dominio.clone(), nombre.clone(), recordar.clone(), elegido.clone());
        Rc::new(move || {
            if host.text().trim().is_empty() {
                host.grab_focus();
                return;
            }
            let uri = c();
            let u = usuario.text().trim().to_string();
            let p = pass.text().to_string();
            let d = if PROTOCOLOS[el.get()].clave == "smb" { dominio.text().trim().to_string() } else { String::new() };
            if recordar.is_active() {
                let mut v = lugares();
                v.retain(|l| l.uri != uri);
                let n = nombre.text().trim().to_string();
                v.push(LugarRed { nombre: if n.is_empty() { host_de(&uri) } else { n }, uri: uri.clone(), usuario: u.clone(), dominio: d.clone() });
                guardar(v);
                if !p.is_empty() {
                    let (k, v) = (format!("red:{uri}"), p.clone());
                    std::thread::spawn(move || crate::config::guardar_contrasena(&k, &v));
                }
                avisar();
            }
            if let Some(m) = mw.upgrade() {
                m.cerrar();
            }
            montar(&uri, &u, &d, if p.is_empty() { None } else { Some(p) }, recordar.is_active(), panel.clone());
        })
    };
    let a = aceptar.clone();
    ok.connect_clicked(move |_| a());
    for e in [&host, &recurso, &usuario] {
        let a = aceptar.clone();
        e.connect_activate(move |_| a());
    }
    let a = aceptar.clone();
    pass.connect_activate(move |_| a());
    glib::timeout_add_local_once(std::time::Duration::from_millis(60), move || {
        host.grab_focus();
    });
}

/// Lista lo que GVfs ve en `network:///` y deja montarlo con un clic.
pub fn explorar_red(panel: Weak<Panel>) {
    let m = ui::modal("Equipos en la red", "Servidores anunciados en la red local (SMB, SFTP, WebDAV…).");
    m.ancho(520);
    let lista = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let sp = gtk::Spinner::new();
    sp.set_spinning(true);
    lista.append(&sp);
    let sw = gtk::ScrolledWindow::new();
    sw.set_min_content_height(260);
    sw.set_child(Some(&lista));
    m.cuerpo.append(&sw);
    m.boton_cerrar("Cerrar");
    let mw = Rc::downgrade(&m);
    glib::spawn_future_local(async move {
        let mut vistos = Vec::new();
        for raiz in ["network:///", "smb:///"] {
            let f = gio::File::for_uri(raiz);
            let Ok(en) = f.enumerate_children_future("standard::*", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await else { continue };
            while let Ok(infos) = en.next_files_future(64, glib::Priority::DEFAULT).await {
                if infos.is_empty() {
                    break;
                }
                for i in infos {
                    let destino = i.attribute_string("standard::target-uri").map(|s| s.to_string()).unwrap_or_else(|| f.child(i.name()).uri().to_string());
                    if vistos.iter().any(|(_, d): &(String, String)| d == &destino) {
                        continue;
                    }
                    vistos.push((i.display_name().to_string(), destino));
                }
            }
        }
        let Some(m) = mw.upgrade() else { return };
        while let Some(h) = lista.first_child() {
            lista.remove(&h);
        }
        if vistos.is_empty() {
            lista.append(&ui::etiqueta("No se ha encontrado nada. Prueba a escribir el servidor a mano.", "vr-nav"));
        }
        for (n, uri) in vistos {
            let b = gtk::Button::new();
            b.add_css_class("lugar");
            let f = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            f.append(&ui::etiqueta("\u{f108}", "icono"));
            let t = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let l = ui::etiqueta(&n, "nombre");
            l.set_xalign(0.0);
            let u = ui::etiqueta(&uri, "extra");
            u.set_xalign(0.0);
            t.append(&l);
            t.append(&u);
            f.append(&t);
            b.set_child(Some(&f));
            let (pw, mw) = (panel.clone(), Rc::downgrade(&m));
            b.connect_clicked(move |_| {
                if let Some(m) = mw.upgrade() {
                    m.cerrar();
                }
                montar_uri(&uri, pw.clone());
            });
            lista.append(&b);
        }
    });
}
