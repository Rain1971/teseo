//! Activar y desactivar «Teseo como explorador de archivos por defecto».
//!
//! Activar crea (solo lo que falta, guardando copia de lo que ya hubiera) los ficheros que hacen
//! que `xdg-desktop-portal` use a Teseo para «Abrir/Guardar archivo» y que D-Bus lo arranque para
//! «Mostrar en la carpeta». Todo lo que se hace queda anotado en
//! `~/.config/teseo/portal-instalado.json`, de modo que desactivar lo deshace exactamente.
//! Si algo falla a medias al activar, se revierte solo.

use std::path::{Path, PathBuf};
use std::process::Command;

use gtk::glib;
use serde_json::{Value, json};

use crate::{config, portal};

const CLAVE_FILECHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
const PREFERENCIA: &str = "teseo;gtk";

fn home() -> PathBuf {
    glib::home_dir()
}

fn manifiesto() -> PathBuf {
    config::dir().join("portal-instalado.json")
}

fn copias() -> PathBuf {
    config::dir().join("portal-copias")
}

fn ruta_portal() -> PathBuf {
    glib::user_data_dir().join("xdg-desktop-portal/portals/teseo.portal")
}

fn ruta_servicio(nombre: &str) -> PathBuf {
    glib::user_data_dir().join(format!("dbus-1/services/{nombre}.service"))
}

fn escritorio() -> String {
    std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
}

/// Nombre del escritorio en minúsculas tal como lo usa xdg-desktop-portal (el primero de la lista).
fn escritorio_minusculas() -> Option<String> {
    escritorio().split(':').map(|s| s.trim().to_lowercase()).find(|s| !s.is_empty())
}

fn ruta_conf() -> Option<PathBuf> {
    Some(glib::user_config_dir().join(format!("xdg-desktop-portal/{}-portals.conf", escritorio_minusculas()?)))
}

fn binario() -> PathBuf {
    let instalado = home().join(".local/bin/teseo");
    if instalado.exists() {
        return instalado;
    }
    std::env::current_exe().unwrap_or(instalado)
}

/// ¿Está activado? Se mira lo que hay en disco, no lo que dicen los ajustes.
pub fn activo() -> bool {
    manifiesto().exists() && ruta_portal().exists()
}

// ── Ayudas ─────────────────────────────────────────────────────────

fn ejecutar(prog: &str, args: &[&str]) -> Result<String, String> {
    let o = Command::new(prog).args(args).output().map_err(|e| format!("{prog}: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(format!("{prog} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()))
    }
}

fn mime_actual() -> Option<String> {
    ejecutar("xdg-mime", &["query", "default", "inode/directory"]).ok().filter(|s| !s.is_empty())
}

/// Reinicia xdg-desktop-portal y comprueba que arranca.
fn reiniciar_portal() -> Result<(), String> {
    ejecutar("systemctl", &["--user", "restart", "xdg-desktop-portal"])?;
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if ejecutar("systemctl", &["--user", "is-active", "xdg-desktop-portal"]).is_ok_and(|s| s == "active") {
            // Le damos un momento por si cae justo después de arrancar.
            std::thread::sleep(std::time::Duration::from_millis(600));
            if ejecutar("systemctl", &["--user", "is-active", "xdg-desktop-portal"]).is_ok_and(|s| s == "active") {
                return Ok(());
            }
        }
    }
    Err("xdg-desktop-portal no arranca después del cambio".into())
}

/// Qué se ha hecho hasta ahora (se guarda en el manifiesto).
#[derive(Default)]
struct Registro {
    /// Ficheros creados por Teseo.
    creados: Vec<PathBuf>,
    /// Carpetas creadas por Teseo (se quitan si quedan vacías).
    carpetas: Vec<PathBuf>,
    /// (fichero original, copia guardada).
    copias: Vec<(PathBuf, PathBuf)>,
    /// Valor anterior de `xdg-mime query default inode/directory`, si lo cambiamos.
    mime_previo: Option<String>,
    mime_cambiado: bool,
}

impl Registro {
    fn a_json(&self) -> Value {
        json!({
            "version": 1,
            "creados": self.creados,
            "carpetas": self.carpetas,
            "copias": self.copias.iter().map(|(o, c)| json!({"ruta": o, "copia": c})).collect::<Vec<_>>(),
            "mime_previo": self.mime_previo,
            "mime_cambiado": self.mime_cambiado,
        })
    }

    fn de_json(v: &Value) -> Registro {
        let rutas = |k: &str| -> Vec<PathBuf> { v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(PathBuf::from)).collect()).unwrap_or_default() };
        Registro {
            creados: rutas("creados"),
            carpetas: rutas("carpetas"),
            copias: v["copias"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| Some((PathBuf::from(x["ruta"].as_str()?), PathBuf::from(x["copia"].as_str()?)))).collect())
                .unwrap_or_default(),
            mime_previo: v["mime_previo"].as_str().map(String::from),
            mime_cambiado: v["mime_cambiado"].as_bool().unwrap_or(false),
        }
    }

    fn guardar(&self) -> Result<(), String> {
        let t = serde_json::to_string_pretty(&self.a_json()).map_err(|e| e.to_string())?;
        std::fs::write(manifiesto(), t).map_err(|e| format!("no puedo escribir el registro: {e}"))
    }

    /// Crea las carpetas que falten hasta `dir`, anotándolas.
    fn carpeta(&mut self, dir: &Path) -> Result<(), String> {
        let mut faltan: Vec<PathBuf> = Vec::new();
        let mut c = dir.to_path_buf();
        while !c.exists() {
            faltan.push(c.clone());
            if !c.pop() {
                break;
            }
        }
        faltan.reverse();
        for f in faltan {
            std::fs::create_dir(&f).map_err(|e| format!("no puedo crear {}: {e}", f.display()))?;
            self.carpetas.push(f);
            self.guardar()?;
        }
        Ok(())
    }

    /// Escribe un fichero. Si ya existía lo copia antes (y lo anota); si no, lo anota como creado.
    fn escribir(&mut self, ruta: &Path, texto: &str) -> Result<(), String> {
        if let Some(d) = ruta.parent() {
            self.carpeta(d)?;
        }
        if ruta.exists() {
            std::fs::create_dir_all(copias()).map_err(|e| e.to_string())?;
            let copia = copias().join(format!("{:02}-{}", self.copias.len(), ruta.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            std::fs::copy(ruta, &copia).map_err(|e| format!("no puedo copiar {}: {e}", ruta.display()))?;
            self.copias.push((ruta.to_path_buf(), copia));
        } else {
            self.creados.push(ruta.to_path_buf());
        }
        self.guardar()?;
        std::fs::write(ruta, texto).map_err(|e| format!("no puedo escribir {}: {e}", ruta.display()))
    }
}

/// Deshace todo lo anotado. Devuelve los fallos (no se detiene en el primero).
fn deshacer(r: &Registro) -> Vec<String> {
    let mut errores = Vec::new();
    for (orig, copia) in &r.copias {
        if let Err(e) = std::fs::copy(copia, orig) {
            errores.push(format!("no puedo restaurar {}: {e}", orig.display()));
        } else {
            let _ = std::fs::remove_file(copia);
        }
    }
    for f in &r.creados {
        if f.exists()
            && let Err(e) = std::fs::remove_file(f)
        {
            errores.push(format!("no puedo borrar {}: {e}", f.display()));
        }
    }
    for d in r.carpetas.iter().rev() {
        let _ = std::fs::remove_dir(d); // solo si está vacía
    }
    if r.mime_cambiado
        && let Some(prev) = &r.mime_previo
        && let Err(e) = ejecutar("xdg-mime", &["default", prev, "inode/directory"])
    {
        errores.push(e);
    }
    let _ = std::fs::remove_dir(copias());
    errores
}

// ── Contenido de los ficheros ──────────────────────────────────────

fn texto_portal() -> String {
    let uso = escritorio();
    format!("[portal]\nDBusName={}\nInterfaces={CLAVE_FILECHOOSER}\nUseIn={}\n", portal::NOMBRE_PORTAL, if uso.is_empty() { "*".to_string() } else { uso.replace(':', ";") })
}

fn texto_servicio(nombre: &str, exe: &Path) -> String {
    format!("[D-BUS Service]\nName={nombre}\nExec={} --portal\n", exe.display())
}

/// Dónde está la preferencia que se aplica hoy (la que se copia como base).
fn base_conf(d: &str) -> Option<PathBuf> {
    let mut dirs = vec![glib::user_config_dir()];
    dirs.push(PathBuf::from("/etc/xdg"));
    dirs.extend(glib::system_config_dirs());
    let mut datos = vec![glib::user_data_dir()];
    datos.extend(glib::system_data_dirs());
    let mut candidatos = Vec::new();
    for c in dirs.iter().chain(datos.iter()) {
        let c = c.join("xdg-desktop-portal");
        candidatos.push(c.join(format!("{d}-portals.conf")));
        candidatos.push(c.join("portals.conf"));
    }
    // Orden de xdg-desktop-portal: por cada directorio, primero `<escritorio>-portals.conf` y luego `portals.conf`.
    candidatos.into_iter().find(|p| p.is_file())
}

/// `portals.conf` con la línea del FileChooser puesta en `[preferred]`, conservando lo demás.
fn conf_con_teseo(base: &str) -> String {
    let linea = format!("{CLAVE_FILECHOOSER}={PREFERENCIA}");
    let mut salida: Vec<String> = Vec::new();
    let mut en_pref = false;
    let mut puesta = false;
    let mut hay_pref = false;
    for l in base.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            if en_pref && !puesta {
                salida.push(linea.clone());
                puesta = true;
            }
            en_pref = t == "[preferred]";
            hay_pref |= en_pref;
        } else if en_pref && t.split('=').next().map(str::trim) == Some(CLAVE_FILECHOOSER) {
            if !puesta {
                salida.push(linea.clone());
                puesta = true;
            }
            continue;
        }
        salida.push(l.to_string());
    }
    if !puesta {
        if !hay_pref {
            salida.push("[preferred]".into());
            salida.push("default=*".into());
        }
        salida.push(linea);
    }
    salida.join("\n") + "\n"
}

// ── Activar / desactivar ───────────────────────────────────────────

fn aplicar(r: &mut Registro) -> Result<(), String> {
    let exe = binario();
    let d = escritorio_minusculas().ok_or("No sé en qué escritorio estoy (XDG_CURRENT_DESKTOP vacío)")?;
    let conf = ruta_conf().ok_or("sin escritorio")?;

    // 1. Backend del portal.
    r.escribir(&ruta_portal(), &texto_portal())?;
    // 2. Preferencia: copia la actual y pone a Teseo (con el portal gtk de respaldo) en el FileChooser.
    let base = if conf.is_file() { std::fs::read_to_string(&conf).unwrap_or_default() } else { base_conf(&d).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default() };
    r.escribir(&conf, &conf_con_teseo(&base))?;
    // 3. Activación por D-Bus: el backend y «Mostrar en la carpeta».
    r.escribir(&ruta_servicio(portal::NOMBRE_PORTAL), &texto_servicio(portal::NOMBRE_PORTAL, &exe))?;
    r.escribir(&ruta_servicio(portal::NOMBRE_FM), &texto_servicio(portal::NOMBRE_FM, &exe))?;
    // 4. Carpetas: Teseo.
    let previo = mime_actual();
    if previo.as_deref() != Some("teseo.desktop") {
        r.mime_previo = previo;
        ejecutar("xdg-mime", &["default", "teseo.desktop", "inode/directory"])?;
        r.mime_cambiado = true;
        r.guardar()?;
    }
    // 5. El portal lee su configuración al arrancar.
    reiniciar_portal()
}

/// Activa. Si algo falla, lo deshace todo y devuelve el motivo.
pub fn activar() -> Result<(), String> {
    if activo() {
        return Ok(());
    }
    if manifiesto().exists() {
        // Resto de un intento anterior: se limpia primero.
        desactivar_sin_reiniciar();
    }
    let mut r = Registro::default();
    if let Err(e) = r.guardar().and_then(|_| aplicar(&mut r)) {
        let errores = deshacer(&r);
        let _ = std::fs::remove_file(manifiesto());
        let _ = reiniciar_portal();
        return Err(if errores.is_empty() { e } else { format!("{e} (y al revertir: {})", errores.join("; ")) });
    }
    Ok(())
}

fn desactivar_sin_reiniciar() -> Vec<String> {
    let r = std::fs::read_to_string(manifiesto()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).map(|v| Registro::de_json(&v)).unwrap_or_default();
    let errores = deshacer(&r);
    if errores.is_empty() {
        let _ = std::fs::remove_file(manifiesto());
    }
    errores
}

/// Desactiva: deja todo como estaba antes de activar.
pub fn desactivar() -> Result<(), String> {
    let errores = desactivar_sin_reiniciar();
    let reinicio = reiniciar_portal();
    if !errores.is_empty() {
        return Err(errores.join("; "));
    }
    reinicio
}
