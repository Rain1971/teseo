//! Teseo como explorador de archivos «de sistema» (`teseo --portal`).
//!
//! Es un proceso aparte (id de aplicación `es.teseo.Teseo.Portal`) para no mezclarse con la
//! ventana principal del usuario. Ocupa dos nombres en el bus de sesión:
//!
//! - `org.freedesktop.impl.portal.desktop.teseo`: backend del portal `FileChooser`. Cuando una
//!   app pide abrir o guardar un archivo, `xdg-desktop-portal` nos llama (`OpenFile`, `SaveFile`,
//!   `SaveFiles`) y respondemos con lo que se elija en la ventana de `selector.rs`.
//! - `org.freedesktop.FileManager1`: «Mostrar en la carpeta» (`ShowFolders`, `ShowItems`,
//!   `ShowItemProperties`); abre Teseo en la carpeta.
//!
//! Sin peticiones consume casi nada (solo espera en el bucle de eventos). Si lo lanzó D-Bus por
//! activación, se cierra solo tras un minuto inactivo. Se activa desde Ajustes (ver `predeterminado.rs`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::selector::{self, Eleccion, Filtro, Peticion, Respuesta, Selector};

pub const NOMBRE_PORTAL: &str = "org.freedesktop.impl.portal.desktop.teseo";
pub const NOMBRE_FM: &str = "org.freedesktop.FileManager1";
const ID_PORTAL: &str = "es.teseo.Teseo.Portal";
const INACTIVO: Duration = Duration::from_secs(60);

const XML_PORTAL: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.FileChooser">
    <method name="OpenFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFiles">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

const XML_PETICION: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Request">
    <method name="Close"/>
  </interface>
</node>"#;

const XML_FM: &str = r#"<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
    <method name="ShowItems">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
    <method name="ShowItemProperties">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
  </interface>
</node>"#;

struct Pendiente {
    conn: gio::DBusConnection,
    registro: gio::RegistrationId,
    inv: gio::DBusMethodInvocation,
    sel: Rc<Selector>,
}

thread_local! {
    static PENDIENTES: RefCell<HashMap<String, Pendiente>> = RefCell::new(HashMap::new());
    static ULTIMA: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn tocar() {
    ULTIMA.with(|u| u.set(Some(Instant::now())));
}

/// Punto de entrada de `teseo --portal`.
pub fn ejecutar() -> glib::ExitCode {
    // xdg-desktop-portal nos arranca a nosotros al iniciarse; si GTK consultara a su vez al
    // portal (ajustes de apariencia) se esperarían el uno al otro. Se evita desde aquí.
    // SAFETY: aún no hay otros hilos.
    unsafe {
        std::env::set_var("GDK_DEBUG", "no-portals");
        std::env::set_var("GTK_USE_PORTAL", "0");
        std::env::set_var("GSETTINGS_BACKEND", "memory");
    }
    // Misma clase de ventana que la principal (reglas del compositor, icono).
    glib::set_prgname(Some(crate::ID));
    importar_entorno();
    let app = gtk::Application::builder().application_id(ID_PORTAL).build();
    app.connect_startup(|app| {
        crate::cargar_css();
        crate::personalizar::iniciar();
        iniciar(app);
    });
    app.connect_activate(|_| {});
    app.run_with_args(&["teseo"])
}

/// Cuando D-Bus nos arranca por activación, el entorno puede no traer la pantalla (o traer la de
/// una sesión anterior, como pasa con el entorno de `systemd --user`). Se busca la que está viva:
/// el socket Wayland que acepta conexiones y la instancia de Hyprland que responde.
fn importar_entorno() {
    use std::os::unix::net::UnixStream;
    let vivo = |p: &std::path::Path| UnixStream::connect(p).is_ok();
    let uid = unsafe { libc::getuid() };
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
    // SAFETY (todos los set_var): aún no hay otros hilos.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime) };
    let actual = std::env::var("WAYLAND_DISPLAY").ok();
    if !actual.as_ref().is_some_and(|w| vivo(&runtime.join(w))) {
        if let Some(w) = (0..10).map(|i| format!("wayland-{i}")).find(|w| vivo(&runtime.join(w))) {
            unsafe { std::env::set_var("WAYLAND_DISPLAY", w) };
        }
    }
    let firma = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    if !firma.as_ref().is_some_and(|f| vivo(&runtime.join("hypr").join(f).join(".socket.sock"))) {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(runtime.join("hypr")).map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).collect()).unwrap_or_default();
        dirs.sort();
        if let Some(d) = dirs.iter().rev().find(|d| vivo(&d.join(".socket.sock")))
            && let Some(n) = d.file_name()
        {
            unsafe {
                std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", n);
                if std::env::var_os("XDG_CURRENT_DESKTOP").is_none() {
                    std::env::set_var("XDG_CURRENT_DESKTOP", "Hyprland");
                }
            }
        }
    }
}

fn iniciar(app: &gtk::Application) {
    // Residente: sin ventanas no se cierra por sí solo.
    std::mem::forget(app.hold());
    tocar();

    let a = app.clone();
    gio::bus_own_name(
        gio::BusType::Session,
        NOMBRE_PORTAL,
        gio::BusNameOwnerFlags::NONE,
        |conn, _| registrar_portal(&conn),
        |_, _| {},
        move |_, n| {
            eprintln!("teseo: no he podido ocupar {n} (¿ya hay otro backend?); salgo");
            a.quit();
        },
    );
    gio::bus_own_name(
        gio::BusType::Session,
        NOMBRE_FM,
        gio::BusNameOwnerFlags::NONE,
        |conn, _| registrar_fm(&conn),
        |_, _| {},
        |_, n| eprintln!("teseo: {n} lo tiene otro programa; «Mostrar en la carpeta» irá a él"),
    );

    // Lanzado por D-Bus (activación): se cierra tras un minuto sin peticiones.
    if std::env::var_os("DBUS_STARTER_BUS_TYPE").is_some() {
        let app = app.clone();
        glib::timeout_add_seconds_local(10, move || {
            let libre = PENDIENTES.with_borrow(|p| p.is_empty());
            let paso = ULTIMA.with(|u| u.get()).is_none_or(|t| t.elapsed() >= INACTIVO);
            if libre && paso {
                app.quit();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
}

// ── FileChooser ────────────────────────────────────────────────────

fn registrar_portal(conn: &gio::DBusConnection) {
    let Ok(nodo) = gio::DBusNodeInfo::for_xml(XML_PORTAL) else { return };
    let Some(iface) = nodo.lookup_interface("org.freedesktop.impl.portal.FileChooser") else { return };
    let r = conn
        .register_object("/org/freedesktop/portal/desktop", &iface)
        .method_call(|conn, _sender, _ruta, _iface, metodo, params, inv| {
            tocar();
            match metodo {
                "OpenFile" | "SaveFile" | "SaveFiles" => abrir_peticion(conn, metodo, params, inv),
                otro => inv.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", &format!("Método desconocido: {otro}")),
            }
        })
        .property(|_, _, _, _, prop| match prop {
            "version" => 4u32.to_variant(),
            _ => 0u32.to_variant(),
        })
        .build();
    if let Err(e) = r {
        eprintln!("teseo: no he podido registrar el backend FileChooser: {e}");
    }
}

fn bytes_a_ruta(v: &glib::Variant) -> Option<PathBuf> {
    let mut b: Vec<u8> = v.get()?;
    while b.last() == Some(&0) {
        b.pop();
    }
    if b.is_empty() { None } else { Some(PathBuf::from(OsStr::from_bytes(&b))) }
}

/// Convierte las opciones del portal en una `Peticion` para el selector.
fn leer_peticion(metodo: &str, titulo: &str, opts: &glib::Variant) -> Peticion {
    let d = glib::VariantDict::new(Some(opts));
    let valor = |k: &str| d.lookup_value(k, None);
    let booleano = |k: &str| valor(k).and_then(|v| v.get::<bool>()).unwrap_or(false);
    let mut p = Peticion {
        titulo: titulo.to_string(),
        aceptar: valor("accept_label").and_then(|v| v.get::<String>()),
        guardar: metodo != "OpenFile",
        multiple: booleano("multiple"),
        carpetas: booleano("directory"),
        ..Default::default()
    };
    if p.titulo.trim().is_empty() {
        p.titulo = if p.guardar { "Guardar".into() } else if p.carpetas { "Elegir carpeta".into() } else { "Abrir".into() };
    }
    if metodo == "SaveFiles" {
        p.nombres = valor("files")
            .map(|v| (0..v.n_children()).filter_map(|i| bytes_a_ruta(&v.child_value(i))).filter_map(|r| r.file_name().map(|n| n.to_string_lossy().into_owned())).collect())
            .unwrap_or_default();
    }
    if metodo == "SaveFile" {
        p.nombre = valor("current_name").and_then(|v| v.get::<String>()).unwrap_or_default();
    }
    p.carpeta = valor("current_folder").and_then(|v| bytes_a_ruta(&v));
    if let Some(f) = valor("current_file").and_then(|v| bytes_a_ruta(&v)) {
        if p.nombre.is_empty() {
            p.nombre = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        }
        if p.carpeta.is_none() {
            p.carpeta = f.parent().map(|x| x.to_path_buf());
        }
    }
    // Filtros.
    if let Some(v) = valor("filters") {
        for i in 0..v.n_children() {
            let f = v.child_value(i);
            if let Some((nombre, reglas)) = f.get::<(String, Vec<(u32, String)>)>() {
                p.filtros.push(Filtro { nombre, reglas, original: f });
            }
        }
    }
    if let Some(actual) = valor("current_filter") {
        match p.filtros.iter().position(|f| f.original == actual) {
            Some(i) => p.filtro_actual = Some(i),
            None => {
                if let Some((nombre, reglas)) = actual.get::<(String, Vec<(u32, String)>)>() {
                    p.filtros.insert(0, Filtro { nombre, reglas, original: actual });
                    p.filtro_actual = Some(0);
                }
            }
        }
    }
    // Opciones extra (casillas y desplegables).
    if let Some(v) = valor("choices") {
        for i in 0..v.n_children() {
            if let Some((id, etiqueta, opciones, inicial)) = v.child_value(i).get::<(String, String, Vec<(String, String)>, String)>() {
                p.elecciones.push(Eleccion { id, etiqueta, opciones, inicial });
            }
        }
    }
    p
}

fn abrir_peticion(conn: gio::DBusConnection, metodo: &str, params: glib::Variant, inv: gio::DBusMethodInvocation) {
    let (Some(handle), Some(titulo)) = (params.child_value(0).str().map(String::from), params.child_value(3).str().map(String::from)) else {
        inv.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "Argumentos no válidos");
        return;
    };
    let peticion = leer_peticion(metodo, &titulo, &params.child_value(4));

    // El objeto Request del handle: el portal llama a Close si la app cancela.
    let registro = (|| {
        let nodo = gio::DBusNodeInfo::for_xml(XML_PETICION).ok()?;
        let iface = nodo.lookup_interface("org.freedesktop.impl.portal.Request")?;
        let h = handle.clone();
        conn.register_object(&handle, &iface)
            .method_call(move |_, _, _, _, metodo, _, inv| {
                if metodo == "Close" {
                    cerrar_desde_portal(&h);
                    inv.return_value(None);
                } else {
                    inv.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", "Solo Close");
                }
            })
            .build()
            .ok()
    })();
    let Some(registro) = registro else {
        inv.return_dbus_error("org.freedesktop.DBus.Error.Failed", "No he podido registrar la petición");
        return;
    };

    let h = handle.clone();
    let sel = selector::abrir(peticion, move |r| match r {
        Some(r) => responder(&h, 0, resultados(r)),
        None => responder(&h, 1, HashMap::new()),
    });
    PENDIENTES.with_borrow_mut(|m| m.insert(handle, Pendiente { conn, registro, inv, sel }));
}

fn resultados(r: Respuesta) -> HashMap<String, glib::Variant> {
    let mut m: HashMap<String, glib::Variant> = HashMap::new();
    m.insert("uris".into(), r.uris.to_variant());
    if let Some(f) = r.filtro {
        m.insert("current_filter".into(), f);
    }
    if !r.elecciones.is_empty() {
        m.insert("choices".into(), r.elecciones.to_variant());
    }
    m
}

/// Contesta al portal (0 = aceptado, 1 = cancelado, 2 = otro) y libera la petición.
fn responder(handle: &str, codigo: u32, res: HashMap<String, glib::Variant>) {
    tocar();
    let p = PENDIENTES.with_borrow_mut(|m| m.remove(handle));
    if let Some(p) = p {
        let _ = p.conn.unregister_object(p.registro);
        p.inv.return_value(Some(&(codigo, res).to_variant()));
    }
}

/// El portal canceló la petición (la app cerró su diálogo): se cierra la ventana.
fn cerrar_desde_portal(handle: &str) {
    tocar();
    let p = PENDIENTES.with_borrow_mut(|m| m.remove(handle));
    if let Some(p) = p {
        p.sel.descartar();
        let _ = p.conn.unregister_object(p.registro);
        p.inv.return_value(Some(&(2u32, HashMap::<String, glib::Variant>::new()).to_variant()));
    }
}

// ── FileManager1 ───────────────────────────────────────────────────

fn registrar_fm(conn: &gio::DBusConnection) {
    let Ok(nodo) = gio::DBusNodeInfo::for_xml(XML_FM) else { return };
    let Some(iface) = nodo.lookup_interface("org.freedesktop.FileManager1") else { return };
    let r = conn
        .register_object("/org/freedesktop/FileManager1", &iface)
        .method_call(|_, _, _, _, metodo, params, inv| {
            tocar();
            let uris: Vec<String> = params.child_value(0).get().unwrap_or_default();
            let rutas: Vec<PathBuf> = uris.iter().filter_map(|u| gio::File::for_uri(u).path()).collect();
            match metodo {
                "ShowFolders" => {
                    for r in &rutas {
                        lanzar(r);
                    }
                }
                "ShowItems" | "ShowItemProperties" => {
                    // Una ventana por carpeta, con el primer elemento seleccionado.
                    let mut vistas: Vec<PathBuf> = Vec::new();
                    for r in &rutas {
                        let carpeta = r.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| r.clone());
                        if !vistas.contains(&carpeta) {
                            vistas.push(carpeta);
                            lanzar(r);
                        }
                    }
                }
                otro => {
                    inv.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", &format!("Método desconocido: {otro}"));
                    return;
                }
            }
            inv.return_value(None);
        })
        .build();
    if let Err(e) = r {
        eprintln!("teseo: no he podido registrar FileManager1: {e}");
    }
}

/// Abre la ruta en la aplicación principal de Teseo (una carpeta, o la carpeta de un archivo
/// con el archivo seleccionado). Va por `teseo <ruta>`: así llega a la instancia que ya esté abierta.
fn lanzar(ruta: &std::path::Path) {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("teseo"));
    // El ejecutable instalado puede haberse reemplazado: current_exe() acaba en « (deleted)».
    let exe = if exe.exists() { exe } else { glib::home_dir().join(".local/bin/teseo") };
    match std::process::Command::new(exe).arg(ruta).stdin(std::process::Stdio::null()).spawn() {
        // Se espera al hijo en un hilo para no dejar zombis.
        Ok(mut h) => {
            std::thread::spawn(move || {
                let _ = h.wait();
            });
        }
        Err(e) => eprintln!("teseo: no he podido abrir {}: {e}", ruta.display()),
    }
}
