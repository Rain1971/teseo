//! Configuración en `~/.config/teseo` y contraseñas en el llavero.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gtk::glib;
use gtk::glib::prelude::*;
use gtk::gio;
use serde::{Deserialize, Serialize};

use crate::archivos::Orden;

pub fn dir() -> PathBuf {
    let d = glib::user_config_dir().join("teseo");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Escribe de forma atómica con permisos 0600.
pub fn escribir_privado(ruta: &Path, texto: &str) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = ruta.with_extension("tmp");
    let ok = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(texto.as_bytes()).and_then(|_| f.sync_all()));
    if ok.is_ok() {
        let _ = std::fs::rename(&tmp, ruta);
    }
}

// ── Estado de la ventana ───────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Estado {
    #[serde(default)]
    pub dividido: bool,
    #[serde(default)]
    pub ocultos: bool,
    #[serde(default)]
    pub rejilla: bool,
    #[serde(default)]
    pub izquierda: String,
    #[serde(default)]
    pub derecha: String,
    #[serde(default)]
    pub favoritos: Vec<String>,
    #[serde(default = "ancho_lateral")]
    pub ancho_lateral: i32,
    #[serde(default = "verdadero")]
    pub lateral: bool,
    /// Nivel de tamaño de la vista de archivos (Ctrl+ / Ctrl-): 0 = normal.
    #[serde(default)]
    pub zoom: i32,
}

fn ancho_lateral() -> i32 {
    230
}
fn verdadero() -> bool {
    true
}

impl Default for Estado {
    fn default() -> Self {
        Estado {
            dividido: false,
            ocultos: false,
            rejilla: false,
            izquierda: String::new(),
            derecha: String::new(),
            favoritos: Vec::new(),
            ancho_lateral: 230,
            lateral: true,
            zoom: 0,
        }
    }
}

pub fn cargar_estado() -> Estado {
    std::fs::read_to_string(dir().join("estado.toml"))
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn guardar_estado(e: &Estado) {
    if let Ok(t) = toml::to_string_pretty(e) {
        escribir_privado(&dir().join("estado.toml"), &t);
    }
}

// ── Ajustes de apariencia ──────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "kebab-case")]
pub enum FormaCarpeta {
    #[default]
    Tema,
    Clasica,
    Cristal,
    Moderna,
    Esquinas,
    Bento,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ajustes {
    /// El tema (acento y tinte del cristal) sigue al fondo de pantalla.
    #[serde(default)]
    pub adaptar_fondo: bool,
    /// Opacidad de la ventana (1.0 = sólida). Por defecto, la de siempre.
    #[serde(default = "opacidad_base")]
    pub opacidad: f64,
    /// «Modo respiro»: barra lateral con letra grande y más espacio.
    #[serde(default)]
    pub respiro: bool,
    /// Teseo atiende «Abrir/Guardar archivo» de otras apps (portal) y «Mostrar en la carpeta».
    /// El estado real lo marca `predeterminado`; esto solo lo recuerda.
    #[serde(default)]
    pub explorador_defecto: bool,
    /// Forma visual de los iconos de carpeta.
    #[serde(default)]
    pub forma_carpeta: FormaCarpeta,
    /// Orden con el que se abre cada carpeta (en Teseo y en el selector de archivos del sistema).
    #[serde(default)]
    pub orden: Orden,
    /// Orden inverso: Z → A, lo más reciente o lo más grande primero según el campo.
    #[serde(default)]
    pub orden_inverso: bool,
    /// Las carpetas van delante de los archivos.
    #[serde(default = "verdadero")]
    pub carpetas_primero: bool,
}

fn opacidad_base() -> f64 {
    crate::personalizar::OPACIDAD_BASE
}

impl Default for Ajustes {
    fn default() -> Self {
        Ajustes {
            adaptar_fondo: false,
            opacidad: opacidad_base(),
            respiro: false,
            explorador_defecto: false,
            forma_carpeta: FormaCarpeta::Tema,
            orden: Orden::Nombre,
            orden_inverso: false,
            carpetas_primero: true,
        }
    }
}

thread_local! {
    static AJUSTES_CACHE: std::cell::RefCell<Option<Ajustes>> = const { std::cell::RefCell::new(None) };
}

pub fn cargar_ajustes() -> Ajustes {
    AJUSTES_CACHE.with_borrow_mut(|c| {
        if let Some(a) = c {
            return a.clone();
        }
        let a: Ajustes = std::fs::read_to_string(dir().join("ajustes.toml"))
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default();
        *c = Some(a.clone());
        a
    })
}

pub fn actualizar_ajustes_cache(a: &Ajustes) {
    AJUSTES_CACHE.with_borrow_mut(|c| *c = Some(a.clone()));
}

pub fn guardar_ajustes(a: &Ajustes) {
    actualizar_ajustes_cache(a);
    if let Ok(t) = toml::to_string_pretty(a) {
        escribir_privado(&dir().join("ajustes.toml"), &t);
    }
}

// ── Llavero (Secret Service de GNOME Keyring por D-Bus) ────────────
//
// Las contraseñas van al llavero de la sesión. Si no está disponible o
// está bloqueado, se guardan en `~/.config/teseo/claves.toml` con
// permisos 0600 para no dejar al usuario sin poder recordar nada.

const SERVICIO: &str = "org.freedesktop.secrets";
const RUTA: &str = "/org/freedesktop/secrets";

fn op(s: &str) -> glib::variant::ObjectPath {
    glib::variant::ObjectPath::try_from(s.to_string()).expect("ruta D-Bus")
}

struct Llavero {
    c: gio::DBusConnection,
    sesion: String,
}

impl Llavero {
    fn abrir() -> Option<Self> {
        let c = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let r = c
            .call_sync(
                Some(SERVICIO),
                RUTA,
                "org.freedesktop.Secret.Service",
                "OpenSession",
                Some(&("plain", "".to_variant()).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                3000,
                gio::Cancellable::NONE,
            )
            .ok()?;
        let sesion = r.child_value(1).str()?.to_string();
        Some(Llavero { c, sesion })
    }

    fn llamar(&self, ruta: &str, iface: &str, metodo: &str, args: glib::Variant) -> Option<glib::Variant> {
        self.c
            .call_sync(Some(SERVICIO), ruta, iface, metodo, Some(&args), None, gio::DBusCallFlags::NONE, 4000, gio::Cancellable::NONE)
            .map_err(|e| eprintln!("teseo: llavero: {e}"))
            .ok()
    }

    fn atributos(clave: &str) -> HashMap<String, String> {
        HashMap::from([("application".to_string(), "teseo".to_string()), ("cuenta".to_string(), clave.to_string())])
    }

    fn buscar(&self, clave: &str) -> Option<String> {
        let r = self.llamar(RUTA, "org.freedesktop.Secret.Service", "SearchItems", (Self::atributos(clave),).to_variant())?;
        let desbloqueados: Vec<String> = r.child_value(0).iter().filter_map(|v| v.str().map(String::from)).collect();
        let item = desbloqueados.first()?;
        let items = vec![op(item)];
        let r = self.llamar(RUTA, "org.freedesktop.Secret.Service", "GetSecrets", (items, op(&self.sesion)).to_variant())?;
        let mapa = r.child_value(0);
        let par = mapa.iter().next()?;
        let secreto = par.child_value(1);
        let bytes: Vec<u8> = secreto.child_value(2).get()?;
        String::from_utf8(bytes).ok()
    }

    fn guardar(&self, clave: &str, valor: &str) -> bool {
        let mut props: HashMap<String, glib::Variant> = HashMap::new();
        props.insert("org.freedesktop.Secret.Item.Label".into(), format!("Teseo: {clave}").to_variant());
        props.insert("org.freedesktop.Secret.Item.Attributes".into(), Self::atributos(clave).to_variant());
        let secreto = (op(&self.sesion), Vec::<u8>::new(), valor.as_bytes().to_vec(), "text/plain".to_string());
        let Some(r) = self.llamar(
            "/org/freedesktop/secrets/aliases/default",
            "org.freedesktop.Secret.Collection",
            "CreateItem",
            (props, secreto, true).to_variant(),
        ) else {
            return false;
        };
        // Si pide desbloquear con un diálogo, no se considera guardada.
        r.child_value(1).str() == Some("/")
    }

    fn borrar(&self, clave: &str) {
        if let Some(r) = self.llamar(RUTA, "org.freedesktop.Secret.Service", "SearchItems", (Self::atributos(clave),).to_variant()) {
            for v in r.child_value(0).iter() {
                if let Some(item) = v.str() {
                    let _ = self.llamar(item, "org.freedesktop.Secret.Item", "Delete", ().to_variant());
                }
            }
        }
    }
}

fn ruta_claves() -> PathBuf {
    dir().join("claves.toml")
}

fn claves_archivo() -> HashMap<String, String> {
    std::fs::read_to_string(ruta_claves()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
}

/// Contraseña guardada (bloqueante: llámese desde un hilo).
pub fn contrasena(clave: &str) -> Option<String> {
    if let Some(l) = Llavero::abrir()
        && let Some(v) = l.buscar(clave)
    {
        return Some(v);
    }
    claves_archivo().get(clave).cloned()
}

/// Guarda una contraseña (bloqueante).
pub fn guardar_contrasena(clave: &str, valor: &str) {
    let en_llavero = Llavero::abrir().map(|l| l.guardar(clave, valor)).unwrap_or(false);
    let mut m = claves_archivo();
    if en_llavero {
        if m.remove(clave).is_some() {
            escribir_privado(&ruta_claves(), &toml::to_string(&m).unwrap_or_default());
        }
    } else {
        m.insert(clave.into(), valor.into());
        escribir_privado(&ruta_claves(), &toml::to_string(&m).unwrap_or_default());
    }
}

pub fn olvidar_contrasena(clave: &str) {
    if let Some(l) = Llavero::abrir() {
        l.borrar(clave);
    }
    let mut m = claves_archivo();
    if m.remove(clave).is_some() {
        escribir_privado(&ruta_claves(), &toml::to_string(&m).unwrap_or_default());
    }
}
