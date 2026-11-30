//! Papelera como la de Nautilus, según la especificación de freedesktop.org
//! (la misma que usan `gio trash`, Nautilus y Dolphin).
//!
//! Cada papelera es una carpeta con `files/` (lo borrado) e `info/` (un
//! `.trashinfo` por elemento con la ruta original y la fecha). Está la de casa
//! (`~/.local/share/Trash`) y, en cada disco montado, `.Trash-<uid>` o
//! `.Trash/<uid>`, cuyas rutas son relativas a la raíz de ese disco.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::archivos::{self, Entrada};

/// Un elemento de la papelera.
#[derive(Clone, Debug, PartialEq)]
pub struct Elemento {
    /// Dónde está ahora (`…/files/nombre`).
    pub archivo: PathBuf,
    /// Su `.trashinfo`.
    pub info: PathBuf,
    /// Dónde estaba.
    pub original: PathBuf,
    /// Cuándo se borró (segundos desde 1970; 0 si no se sabe).
    pub borrado: i64,
}

/// Papelera de casa.
pub fn de_casa() -> PathBuf {
    glib::user_data_dir().join("Trash")
}

/// Papeleras que existen: la de casa y las de los discos montados. Usa GIO, así que
/// se llama desde el hilo principal; solo mira los montajes que ya están montados
/// (no despierta unidades de red automontables).
pub fn carpetas() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let casa = de_casa();
    if valida(&casa, false) {
        v.push(casa);
    }
    let uid = unsafe { libc::getuid() };
    for m in gio::VolumeMonitor::get().mounts() {
        let raiz = m.root();
        if raiz.uri_scheme().as_deref() != Some("file") {
            continue;
        }
        let Some(r) = raiz.path() else { continue };
        for c in [r.join(format!(".Trash-{uid}")), r.join(".Trash").join(uid.to_string())] {
            if !v.contains(&c) && valida(&c, true) {
                v.push(c);
            }
        }
    }
    v
}

/// Carpeta real (no un enlace simbólico) y, si se pide, del usuario.
fn dir_propio(p: &Path, propio: bool) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && (!propio || m.uid() == unsafe { libc::getuid() }))
}

/// ¿Se puede confiar en esta papelera? Nunca se sigue un enlace simbólico (si `files`
/// apuntara a otra carpeta, vaciar la papelera la borraría). En las de los discos,
/// como dice la especificación, la carpeta tiene que ser del usuario y `.Trash`,
/// compartida, debe tener el bit pegajoso.
fn valida(t: &Path, de_disco: bool) -> bool {
    if !dir_propio(&t.join("files"), de_disco) || !dir_propio(&t.join("info"), de_disco) {
        return false;
    }
    if !de_disco {
        return true;
    }
    if !dir_propio(t, true) {
        return false;
    }
    match t.parent() {
        Some(padre) if padre.file_name().is_some_and(|n| n == ".Trash") => {
            std::fs::symlink_metadata(padre).is_ok_and(|m| m.is_dir() && m.permissions().mode() & 0o1000 != 0)
        }
        _ => true,
    }
}

/// Un nombre de elemento válido: una sola parte normal (ni vacío, ni `.`, ni `..`, ni con `/`).
fn nombre_valido(n: &str) -> bool {
    let mut c = Path::new(n).components();
    matches!((c.next(), c.next()), (Some(Component::Normal(x)), None) if x == n)
}

/// Raíz del disco a la que son relativas las rutas de una papelera (None para la de casa).
fn raiz_de(papelera: &Path) -> Option<PathBuf> {
    let nombre = papelera.file_name()?.to_string_lossy().into_owned();
    if nombre.starts_with(".Trash-") {
        return papelera.parent().map(Path::to_path_buf);
    }
    let padre = papelera.parent()?;
    if padre.file_name()? == ".Trash" {
        return padre.parent().map(Path::to_path_buf);
    }
    None
}

/// Lee un `.trashinfo`: (ruta original, fecha de borrado).
fn leer_info(info: &Path, raiz: Option<&Path>) -> Option<(PathBuf, i64)> {
    let texto = std::fs::read_to_string(info).ok()?;
    let mut ruta = None;
    let mut fecha = 0;
    for l in texto.lines() {
        if let Some(p) = l.strip_prefix("Path=") {
            let p = glib::Uri::unescape_string(p.trim(), None::<&str>).map(|s| s.to_string()).unwrap_or_else(|| p.trim().to_string());
            let p = PathBuf::from(p);
            // Nada de «..»: una información manipulada no puede restaurar fuera de su sitio.
            if p.components().any(|c| c == Component::ParentDir) {
                return None;
            }
            ruta = Some(match raiz {
                Some(r) if p.is_relative() => r.join(p),
                _ if p.is_absolute() => p,
                _ => return None,
            });
        } else if let Some(d) = l.strip_prefix("DeletionDate=") {
            fecha = glib::DateTime::from_iso8601(d.trim(), Some(&glib::TimeZone::local())).map(|t| t.to_unix()).unwrap_or(0);
        }
    }
    Some((ruta?, fecha))
}

/// El elemento de la papelera que está en `archivo` (`…/files/nombre`).
pub fn elemento(archivo: &Path) -> Option<Elemento> {
    let files = archivo.parent()?;
    if files.file_name()? != "files" {
        return None;
    }
    let papelera = files.parent()?;
    let nombre = archivo.file_name()?.to_string_lossy().into_owned();
    if !nombre_valido(&nombre) {
        return None;
    }
    let info = papelera.join("info").join(format!("{nombre}.trashinfo"));
    let (original, borrado) = leer_info(&info, raiz_de(papelera).as_deref())?;
    Some(Elemento { archivo: archivo.to_path_buf(), info, original, borrado })
}

/// Todo lo que hay en esas papeleras. El nombre es el original y la fecha, la del
/// borrado; la ruta es donde está ahora, así se puede abrir, ver o copiar.
pub fn listar(papeleras: &[PathBuf]) -> Vec<Entrada> {
    let mut v = Vec::new();
    for t in papeleras {
        let Ok(dir) = std::fs::read_dir(t.join("info")) else { continue };
        let raiz = raiz_de(t);
        for f in dir.flatten() {
            let n = f.file_name().to_string_lossy().into_owned();
            let Some(base) = n.strip_suffix(".trashinfo") else { continue };
            if !nombre_valido(base) {
                continue;
            }
            let archivo = t.join("files").join(base);
            // Un .trashinfo sin su archivo (sacado a mano de la papelera) no se muestra.
            let Ok(m) = std::fs::symlink_metadata(&archivo) else { continue };
            let Some((original, borrado)) = leer_info(&f.path(), raiz.as_deref()) else { continue };
            v.push(Entrada {
                nombre: original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| base.to_string()),
                ruta: archivo.to_string_lossy().into_owned(),
                dir: m.is_dir(),
                enlace: m.file_type().is_symlink(),
                tam: m.len(),
                mtime: if borrado > 0 { borrado } else { m.mtime() },
                modo: m.permissions().mode(),
                remota: false,
            });
        }
    }
    v
}

/// ¿Es `ruta` un elemento de primer nivel de una papelera?
pub fn esta_en_papelera(ruta: &Path) -> bool {
    ruta.file_name().is_some_and(|n| nombre_valido(&n.to_string_lossy()))
        && ruta.parent().is_some_and(|f| f.file_name().is_some_and(|n| n == "files") && dir_propio(f, false) && f.parent().is_some_and(|t| dir_propio(&t.join("info"), false)))
}

/// Devuelve el elemento a su sitio y dice dónde ha quedado. Si allí ya hay algo con
/// ese nombre no se pisa: se restaura con otro nombre libre. Crea la carpeta de
/// destino si ya no existe.
pub fn restaurar(archivo: &Path) -> Result<PathBuf, String> {
    let e = elemento(archivo).ok_or_else(|| format!("{}: no tiene la información de la papelera", archivo.display()))?;
    let carpeta = e.original.parent().ok_or("Ruta original no válida")?.to_path_buf();
    std::fs::create_dir_all(&carpeta).map_err(|err| format!("{}: {err}", carpeta.display()))?;
    let nombre = e.original.file_name().ok_or("Ruta original no válida")?.to_string_lossy().into_owned();
    let mut destino = if std::fs::symlink_metadata(&e.original).is_ok() { archivos::nombre_libre(&carpeta, &nombre) } else { e.original.clone() };
    // Renombrar sin pisar nunca: si justo aparece algo con ese nombre, se busca otro.
    for _ in 0..20 {
        match renombrar_sin_pisar(&e.archivo, &destino) {
            Ok(()) => {
                let _ = std::fs::remove_file(&e.info);
                return Ok(destino);
            }
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => destino = archivos::nombre_libre(&carpeta, &nombre),
            Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
                archivos::mover_local(&e.archivo, &destino, &mut |_, _| {}, &|| false)?;
                let _ = std::fs::remove_file(&e.info);
                return Ok(destino);
            }
            Err(err) => return Err(format!("{}: {err}", destino.display())),
        }
    }
    Err(format!("{}: no hay un nombre libre", carpeta.display()))
}

fn renombrar_sin_pisar(de: &Path, a: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let (d, h) = (CString::new(de.as_os_str().as_bytes())?, CString::new(a.as_os_str().as_bytes())?);
    let r = unsafe { libc::renameat2(libc::AT_FDCWD, d.as_ptr(), libc::AT_FDCWD, h.as_ptr(), libc::RENAME_NOREPLACE) };
    if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Borra un elemento para siempre (el archivo y su información).
pub fn borrar(archivo: &Path) -> Result<(), String> {
    if !esta_en_papelera(archivo) {
        return Err(format!("{}: no está en la papelera", archivo.display()));
    }
    archivos::borrar_local(archivo)?;
    if let Some(e) = elemento_sin_leer(archivo) {
        let _ = std::fs::remove_file(e);
    }
    Ok(())
}

/// Ruta del `.trashinfo` de un archivo de la papelera (aunque no se pueda leer).
fn elemento_sin_leer(archivo: &Path) -> Option<PathBuf> {
    let files = archivo.parent()?;
    let nombre = archivo.file_name()?.to_string_lossy().into_owned();
    Some(files.parent()?.join("info").join(format!("{nombre}.trashinfo")))
}

/// Vacía las papeleras. Devuelve cuántos elementos se han borrado.
pub fn vaciar(papeleras: &[PathBuf]) -> Result<usize, String> {
    let mut n = 0;
    let mut fallos = Vec::new();
    for t in papeleras {
        let de_disco = *t != de_casa();
        if !valida(t, de_disco) {
            continue;
        }
        if let Ok(dir) = std::fs::read_dir(t.join("files")) {
            for f in dir.flatten() {
                if !nombre_valido(&f.file_name().to_string_lossy()) {
                    continue;
                }
                match archivos::borrar_local(&f.path()) {
                    Ok(()) => n += 1,
                    Err(e) => fallos.push(e),
                }
            }
        }
        if let Ok(dir) = std::fs::read_dir(t.join("info")) {
            for f in dir.flatten() {
                let p = f.path();
                // Solo la información de lo que ya no está (lo que no se pudo borrar se queda).
                let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let Some(base) = n.strip_suffix(".trashinfo").filter(|b| nombre_valido(b)) else { continue };
                if std::fs::symlink_metadata(t.join("files").join(base)).is_err() {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        let _ = std::fs::remove_file(t.join("directorysizes"));
    }
    if fallos.is_empty() { Ok(n) } else { Err(format!("No se pudo borrar todo: {}", fallos[0])) }
}

/// Texto de ayuda para un elemento: dónde estaba y cuándo se borró.
pub fn descripcion(archivo: &Path) -> Option<String> {
    let e = elemento(archivo)?;
    let donde = e.original.parent().map(|p| archivos::bonita(&p.to_string_lossy())).unwrap_or_default();
    let cuando = if e.borrado > 0 { format!("\nBorrado: {}", archivos::fecha_larga(e.borrado)) } else { String::new() };
    Some(format!("Estaba en {donde}{cuando}"))
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn tirar(papelera: &Path, nombre: &str, original: &str, fecha: &str, dir: bool) -> PathBuf {
        std::fs::create_dir_all(papelera.join("files")).unwrap();
        std::fs::create_dir_all(papelera.join("info")).unwrap();
        let a = papelera.join("files").join(nombre);
        if dir {
            std::fs::create_dir_all(a.join("dentro")).unwrap();
            std::fs::write(a.join("dentro/x.txt"), "x").unwrap();
        } else {
            std::fs::write(&a, "hola").unwrap();
        }
        let ruta = glib::Uri::escape_string(original, Some("/"), false);
        std::fs::write(papelera.join("info").join(format!("{nombre}.trashinfo")), format!("[Trash Info]\nPath={ruta}\nDeletionDate={fecha}\n")).unwrap();
        a
    }

    #[test]
    fn lista_con_el_nombre_y_la_fecha_originales() {
        let t = tempfile::tempdir().unwrap();
        let casa = t.path().join("Trash");
        let destino = t.path().join("docs/Informe final.txt");
        tirar(&casa, "Informe final.2.txt", destino.to_str().unwrap(), "2026-11-30T10:00:00", false);
        tirar(&casa, "carpeta", t.path().join("carpeta").to_str().unwrap(), "2026-11-29T09:00:00", true);
        // Información sin archivo: no aparece.
        std::fs::write(casa.join("info/huerfano.trashinfo"), "[Trash Info]\nPath=/x/huerfano\n").unwrap();
        let mut v = listar(&[casa.clone()]);
        v.sort_by(|a, b| a.nombre.cmp(&b.nombre));
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].nombre, "Informe final.txt");
        assert!(v[0].ruta.ends_with("files/Informe final.2.txt"));
        let esperada = glib::DateTime::from_local(2026, 11, 30, 10, 0, 0.0).unwrap().to_unix();
        assert_eq!(v[0].mtime, esperada);
        assert!(v[1].dir);
        assert!(esta_en_papelera(Path::new(&v[0].ruta)));
        assert!(!esta_en_papelera(&destino));
        assert!(descripcion(Path::new(&v[0].ruta)).unwrap().starts_with("Estaba en "));
    }

    #[test]
    fn restaura_sin_pisar_y_creando_la_carpeta() {
        let t = tempfile::tempdir().unwrap();
        let casa = t.path().join("Trash");
        let original = t.path().join("no/existe/aun/nota.txt");
        let a = tirar(&casa, "nota.txt", original.to_str().unwrap(), "2026-11-30T10:00:00", false);
        assert_eq!(restaurar(&a).unwrap(), original);
        assert_eq!(std::fs::read_to_string(&original).unwrap(), "hola");
        assert!(!casa.join("info/nota.txt.trashinfo").exists());
        // Si ya hay algo con ese nombre, se restaura al lado con otro nombre.
        let b = tirar(&casa, "nota.txt", original.to_str().unwrap(), "2026-11-30T11:00:00", false);
        let otro = restaurar(&b).unwrap();
        assert_ne!(otro, original);
        assert_eq!(otro.parent(), original.parent());
        assert!(original.exists() && otro.exists());
    }

    #[test]
    fn rutas_relativas_de_la_papelera_de_un_disco() {
        let t = tempfile::tempdir().unwrap();
        let disco = t.path();
        let papelera = disco.join(".Trash-1000");
        let a = tirar(&papelera, "foto.png", "fotos/foto.png", "2026-11-30T10:00:00", false);
        assert_eq!(elemento(&a).unwrap().original, disco.join("fotos/foto.png"));
        let p2 = disco.join(".Trash/1000");
        let b = tirar(&p2, "otra.png", "fotos/otra.png", "2026-11-30T10:00:00", false);
        assert_eq!(elemento(&b).unwrap().original, disco.join("fotos/otra.png"));
    }

    #[test]
    fn no_se_fia_de_papeleras_ni_nombres_manipulados() {
        let t = tempfile::tempdir().unwrap();
        // Una papelera de disco cuyo files/ es un enlace a otra carpeta: no se usa.
        let victima = t.path().join("casa");
        std::fs::create_dir_all(&victima).unwrap();
        std::fs::write(victima.join("importante.txt"), "no borrar").unwrap();
        let mala = t.path().join(".Trash-1000");
        std::fs::create_dir_all(mala.join("info")).unwrap();
        std::os::unix::fs::symlink(&victima, mala.join("files")).unwrap();
        assert!(!valida(&mala, true));
        vaciar(&[mala.clone()]).unwrap();
        assert!(victima.join("importante.txt").exists());
        // Informaciones con nombres raros o rutas con «..»: ni se listan ni se borran.
        let casa = t.path().join("Trash");
        tirar(&casa, "bien.txt", "/tmp/bien.txt", "2026-11-30T10:00:00", false);
        for n in [".trashinfo", "..trashinfo", "...trashinfo"] {
            std::fs::write(casa.join("info").join(n), "[Trash Info]\nPath=/tmp/x\n").unwrap();
        }
        tirar(&casa, "fuera.txt", "../../fuera.txt", "2026-11-30T10:00:00", false);
        tirar(&casa, "relativa.txt", "sin/raiz.txt", "2026-11-30T10:00:00", false);
        let v = listar(&[casa.clone()]);
        assert_eq!(v.iter().map(|e| e.nombre.as_str()).collect::<Vec<_>>(), ["bien.txt"]);
        assert!(borrar(&casa.join("files/..")).is_err());
        assert!(borrar(&casa.join("files")).is_err());
        assert!(borrar(&victima.join("importante.txt")).is_err());
        assert!(restaurar(&casa.join("files/fuera.txt")).is_err());
        assert!(casa.join("files/bien.txt").exists());
    }

    #[test]
    fn borrar_y_vaciar() {
        let t = tempfile::tempdir().unwrap();
        let casa = t.path().join("Trash");
        let a = tirar(&casa, "uno.txt", "/tmp/uno.txt", "2026-11-30T10:00:00", false);
        tirar(&casa, "dos", "/tmp/dos", "2026-11-30T10:00:00", true);
        tirar(&casa, "tres.txt", "/tmp/tres.txt", "2026-11-30T10:00:00", false);
        std::fs::write(casa.join("directorysizes"), "x").unwrap();
        borrar(&a).unwrap();
        assert!(!a.exists() && !casa.join("info/uno.txt.trashinfo").exists());
        assert_eq!(listar(&[casa.clone()]).len(), 2);
        assert_eq!(vaciar(&[casa.clone()]).unwrap(), 2);
        assert!(listar(&[casa.clone()]).is_empty());
        assert_eq!(std::fs::read_dir(casa.join("files")).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(casa.join("info")).unwrap().count(), 0);
        assert!(!casa.join("directorysizes").exists());
    }
}
