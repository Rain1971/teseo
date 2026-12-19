//! Modelo de archivos: entradas de una carpeta (local o remota), orden,
//! formatos de tamaño y fecha, iconos y operaciones locales.

use std::cmp::Ordering;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use gtk::{gio, glib};

/// Una entrada de una carpeta.
#[derive(Clone, Debug)]
pub struct Entrada {
    pub nombre: String,
    /// Ruta completa (local o en el servidor).
    pub ruta: String,
    pub dir: bool,
    pub enlace: bool,
    pub tam: u64,
    /// Segundos desde 1970.
    pub mtime: i64,
    pub modo: u32,
    /// `true` si viene de un servidor SFTP.
    pub remota: bool,
}

impl Entrada {
    pub fn oculta(&self) -> bool {
        self.nombre.starts_with('.')
    }

    pub fn extension(&self) -> String {
        if self.dir {
            return String::new();
        }
        Path::new(&self.nombre)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    }

    /// Tipo MIME aproximado (por el nombre; rápido).
    pub fn tipo(&self) -> String {
        if self.dir {
            return "inode/directory".into();
        }
        let (ct, _) = gio::content_type_guess(Some(&self.nombre), None::<&[u8]>);
        gio::content_type_get_mime_type(&ct).map(|m| m.to_string()).unwrap_or_else(|| ct.to_string())
    }

    pub fn icono(&self) -> gio::Icon {
        if self.dir {
            return gio::ThemedIcon::new(icono_carpeta(&self.ruta)).upcast();
        }
        let (ct, _) = gio::content_type_guess(Some(&self.nombre), None::<&[u8]>);
        gio::content_type_get_icon(&ct)
    }

    pub fn ejecutable(&self) -> bool {
        !self.dir && self.modo & 0o111 != 0
    }
}

use gtk::prelude::*;

/// Icono de carpeta: las carpetas especiales llevan el suyo (Papirus).
pub fn icono_carpeta(ruta: &str) -> &'static str {
    let casa = casa_ref();
    let p = Path::new(ruta);
    if p == casa {
        return "user-home";
    }
    if p.parent() == Some(casa)
        && let Some(n) = p.file_name().map(|n| n.to_string_lossy().to_lowercase())
    {
        return match n.as_str() {
            "descargas" | "downloads" => "folder-download",
            "documentos" | "documents" => "folder-documents",
            "imágenes" | "imagenes" | "pictures" => "folder-pictures",
            "música" | "musica" | "music" => "folder-music",
            "vídeos" | "videos" => "folder-videos",
            "escritorio" | "desktop" => "user-desktop",
            "público" | "public" => "folder-publicshare",
            "plantillas" | "templates" => "folder-templates",
            "proyectos" | "rust" | "code" => "folder-development",
            ".ssh" => "folder-locked",
            _ => "folder",
        };
    }
    if ruta == "/" { "drive-harddisk" } else { "folder" }
}

static CASA: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn casa_ref() -> &'static Path {
    CASA.get_or_init(glib::home_dir).as_path()
}

pub fn casa() -> PathBuf {
    casa_ref().to_path_buf()
}

/// Ruta para mostrar: `~` en vez de la carpeta personal.
pub fn bonita(ruta: &str) -> String {
    let c = casa_ref().to_string_lossy();
    if ruta == c {
        "~".into()
    } else if let Some(r) = ruta.strip_prefix(&*c).and_then(|s| s.strip_prefix('/')) {
        format!("~/{r}")
    } else {
        ruta.to_string()
    }
}

/// Lee una carpeta local (pensado para un hilo aparte).
pub fn listar_local(dir: &Path) -> Result<Vec<Entrada>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| texto_error(&e))?;
    let mut v = Vec::new();
    for e in rd.flatten() {
        let ruta = e.path();
        let nombre = e.file_name().to_string_lossy().into_owned();
        let lmeta = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let enlace = lmeta.file_type().is_symlink();
        // Para los enlaces se usan los datos del destino (si existe).
        let meta = if enlace { std::fs::metadata(&ruta).unwrap_or(lmeta) } else { lmeta };
        v.push(Entrada {
            nombre,
            ruta: ruta.to_string_lossy().into_owned(),
            dir: meta.is_dir(),
            enlace,
            tam: meta.len(),
            mtime: meta.mtime(),
            modo: meta.permissions().mode(),
            remota: false,
        });
    }
    Ok(v)
}

pub fn texto_error(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "No tienes permiso para abrir esta carpeta".into(),
        std::io::ErrorKind::NotFound => "La carpeta ya no existe".into(),
        _ => e.to_string(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Orden {
    #[default]
    Nombre,
    Tam,
    Fecha,
    Tipo,
}

impl Orden {
    pub const TODOS: [Orden; 4] = [Orden::Nombre, Orden::Fecha, Orden::Tam, Orden::Tipo];

    pub fn nombre(self) -> &'static str {
        match self {
            Orden::Nombre => "Nombre",
            Orden::Tam => "Tamaño",
            Orden::Fecha => "Modificado",
            Orden::Tipo => "Tipo",
        }
    }

    /// Dirección «natural» al elegir el campo: lo más reciente y lo más grande, primero.
    pub fn descendente_natural(self) -> bool {
        matches!(self, Orden::Fecha | Orden::Tam)
    }

    /// Texto de la dirección (`desc` = orden inverso) según el campo.
    pub fn texto_direccion(self, desc: bool) -> &'static str {
        match (self, desc) {
            (Orden::Nombre | Orden::Tipo, false) => "A → Z",
            (Orden::Nombre | Orden::Tipo, true) => "Z → A",
            (Orden::Fecha, true) => "Más reciente primero",
            (Orden::Fecha, false) => "Más antiguo primero",
            (Orden::Tam, true) => "Más grande primero",
            (Orden::Tam, false) => "Más pequeño primero",
        }
    }
}

/// Comparación natural ("foto2" < "foto10"), sin distinguir mayúsculas.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut sa, mut sb) = (a, b);
    loop {
        match (sa.chars().next(), sb.chars().next()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let na_len = sa.bytes().take_while(|c| c.is_ascii_digit()).count();
                let nb_len = sb.bytes().take_while(|c| c.is_ascii_digit()).count();
                let (na, ra) = sa.split_at(na_len);
                let (nb, rb) = sb.split_at(nb_len);
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
                sa = ra;
                sb = rb;
            }
            (Some(ca), Some(cb)) => {
                let (la, lb) = (ca.to_lowercase().next().unwrap_or(ca), cb.to_lowercase().next().unwrap_or(cb));
                let o = quitar_tilde(la).cmp(&quitar_tilde(lb));
                if o != Ordering::Equal {
                    return o;
                }
                sa = &sa[ca.len_utf8()..];
                sb = &sb[cb.len_utf8()..];
            }
        }
    }
}

fn quitar_tilde(c: char) -> char {
    match c {
        'á' | 'à' | 'ä' | 'â' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        _ => c,
    }
}

fn comparar_tipo(a: &Entrada, b: &Entrada) -> Ordering {
    let ea = if a.dir { None } else { Path::new(&a.nombre).extension() };
    let eb = if b.dir { None } else { Path::new(&b.nombre).extension() };
    match (ea, eb) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(xa), Some(xb)) => match (xa.to_str(), xb.to_str()) {
            (Some(x), Some(y)) if x.is_ascii() && y.is_ascii() => x
                .bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(y.bytes().map(|c| c.to_ascii_lowercase())),
            (Some(x), Some(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
            _ => a.extension().cmp(&b.extension()),
        },
    }
}

pub fn ordenar(v: &mut [Entrada], orden: Orden, inverso: bool, carpetas_primero: bool) {
    v.sort_by(|a, b| {
        if carpetas_primero {
            let d = b.dir.cmp(&a.dir);
            if d != Ordering::Equal {
                return d;
            }
        }
        let o = match orden {
            Orden::Nombre => natural(&a.nombre, &b.nombre),
            Orden::Tam => a.tam.cmp(&b.tam).then_with(|| natural(&a.nombre, &b.nombre)),
            Orden::Fecha => a.mtime.cmp(&b.mtime).then_with(|| natural(&a.nombre, &b.nombre)),
            Orden::Tipo => comparar_tipo(a, b).then_with(|| natural(&a.nombre, &b.nombre)),
        };
        if inverso { o.reverse() } else { o }
    });
}

pub fn tam_humano(b: u64) -> String {
    const U: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if b < 1024 {
        return format!("{b} B");
    }
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    let s = if v < 10.0 { format!("{v:.1}") } else { format!("{v:.0}") };
    format!("{} {}", s.replace('.', ","), U[i])
}

thread_local! {
    static HOY_CACHE: std::cell::Cell<Option<(std::time::Instant, i32, i32)>> = const { std::cell::Cell::new(None) };
}

fn hoy_ymd() -> Option<(i32, i32)> {
    let ahora = std::time::Instant::now();
    if let Some((t0, y, doy)) = HOY_CACHE.with(|c| c.get())
        && ahora.duration_since(t0) < std::time::Duration::from_secs(30)
    {
        return Some((y, doy));
    }
    let dt = glib::DateTime::now_local().ok()?;
    let par = (dt.year(), dt.day_of_year());
    HOY_CACHE.with(|c| c.set(Some((ahora, par.0, par.1))));
    Some(par)
}

/// Fecha corta: "hoy 14:05", "ayer 09:12", "12 mar", "12 mar 2023".
pub fn fecha_corta(t: i64) -> String {
    let Ok(d) = glib::DateTime::from_unix_local(t) else { return String::new() };
    let Some((ahora_year, ahora_doy)) = hoy_ymd() else { return String::new() };
    const MES: [&str; 12] = ["ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic"];
    let hm = format!("{:02}:{:02}", d.hour(), d.minute());
    let dias = (ahora_year as i64 * 400 + ahora_doy as i64) - (d.year() as i64 * 400 + d.day_of_year() as i64);
    if d.year() == ahora_year && dias == 0 {
        format!("hoy {hm}")
    } else if d.year() == ahora_year && dias == 1 {
        format!("ayer {hm}")
    } else if d.year() == ahora_year {
        format!("{} {}", d.day_of_month(), MES[(d.month() - 1) as usize])
    } else {
        format!("{} {} {}", d.day_of_month(), MES[(d.month() - 1) as usize], d.year())
    }
}

pub fn fecha_larga(t: i64) -> String {
    glib::DateTime::from_unix_local(t)
        .ok()
        .and_then(|d| d.format("%e %b %Y, %H:%M").ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Nombre libre en `dir` partiendo de `nombre` ("foto (2).jpg").
pub fn nombre_libre(dir: &Path, nombre: &str) -> PathBuf {
    let p = dir.join(nombre);
    if !p.exists() && p.symlink_metadata().is_err() {
        return p;
    }
    let (base, ext) = partir_extension(nombre);
    for i in 2.. {
        let n = if ext.is_empty() { format!("{base} ({i})") } else { format!("{base} ({i}).{ext}") };
        let p = dir.join(n);
        if p.symlink_metadata().is_err() {
            return p;
        }
    }
    unreachable!()
}

pub fn partir_extension(nombre: &str) -> (String, String) {
    for compuesta in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst"] {
        if let Some(b) = nombre.strip_suffix(compuesta)
            && !b.is_empty()
        {
            return (b.into(), compuesta[1..].into());
        }
    }
    match nombre.rfind('.') {
        Some(i) if i > 0 => (nombre[..i].into(), nombre[i + 1..].into()),
        _ => (nombre.into(), String::new()),
    }
}

/// Tamaño total y número de archivos de una lista de rutas locales.
pub fn medir(rutas: &[PathBuf]) -> (u64, u64) {
    let mut tam = 0;
    let mut n = 0;
    let mut pila: Vec<PathBuf> = rutas.to_vec();
    while let Some(p) = pila.pop() {
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        if m.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                pila.extend(rd.flatten().map(|e| e.path()));
            }
        } else {
            tam += m.len();
            n += 1;
        }
    }
    (tam, n)
}

/// Copia recursiva local con aviso de progreso (bytes copiados).
pub fn copiar_local(origen: &Path, destino: &Path, progreso: &mut dyn FnMut(u64, &str), cancelar: &dyn Fn() -> bool) -> Result<(), String> {
    let m = std::fs::symlink_metadata(origen).map_err(|e| format!("{}: {e}", origen.display()))?;
    if cancelar() {
        return Err("Cancelado".into());
    }
    if m.file_type().is_symlink() {
        let t = std::fs::read_link(origen).map_err(|e| e.to_string())?;
        std::os::unix::fs::symlink(t, destino).map_err(|e| e.to_string())?;
    } else if m.is_dir() {
        if destino.starts_with(origen) {
            return Err("No se puede copiar una carpeta dentro de sí misma".into());
        }
        std::fs::create_dir_all(destino).map_err(|e| format!("{}: {e}", destino.display()))?;
        for e in std::fs::read_dir(origen).map_err(|e| e.to_string())?.flatten() {
            copiar_local(&e.path(), &destino.join(e.file_name()), progreso, cancelar)?;
        }
        let _ = std::fs::set_permissions(destino, m.permissions());
    } else {
        use std::io::{Read, Write};
        let nombre = origen.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut f = std::fs::File::open(origen).map_err(|e| format!("{}: {e}", origen.display()))?;
        let mut g = std::fs::File::create(destino).map_err(|e| format!("{}: {e}", destino.display()))?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            if cancelar() {
                drop(g);
                let _ = std::fs::remove_file(destino);
                return Err("Cancelado".into());
            }
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            g.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", destino.display()))?;
            progreso(n as u64, &nombre);
        }
        let _ = std::fs::set_permissions(destino, m.permissions());
        if let Ok(t) = m.modified() {
            let _ = g.set_modified(t);
        }
    }
    Ok(())
}

/// Mueve: si es el mismo sistema de archivos basta con renombrar.
pub fn mover_local(origen: &Path, destino: &Path, progreso: &mut dyn FnMut(u64, &str), cancelar: &dyn Fn() -> bool) -> Result<(), String> {
    match std::fs::rename(origen, destino) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            copiar_local(origen, destino, progreso, cancelar)?;
            borrar_local(origen)
        }
        Err(e) => Err(format!("{}: {e}", origen.display())),
    }
}

pub fn borrar_local(p: &Path) -> Result<(), String> {
    let m = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
    if m.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }.map_err(|e| format!("{}: {e}", p.display()))
}

/// Envía a la papelera con GIO.
pub fn a_papelera(p: &Path) -> Result<(), String> {
    gio::File::for_path(p).trash(gio::Cancellable::NONE).map_err(|e| e.message().to_string())
}

/// Espacio libre y total del sistema de archivos que contiene `p`.
pub fn espacio(p: &Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    let c = CString::new(p.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let bs = s.f_frsize as u64;
    Some((s.f_bavail as u64 * bs, s.f_blocks as u64 * bs))
}

/// Abre con la aplicación predeterminada.
pub fn abrir(ruta: &str) {
    let f = gio::File::for_path(ruta);
    if let Err(e) = gio::AppInfo::launch_default_for_uri(&f.uri(), gio::AppLaunchContext::NONE) {
        crate::ui::aviso_error(&format!("No se pudo abrir: {}", e.message()));
    }
}

/// Lanza un programa sin esperar.
/// Terminales que se prueban, por orden: kitty (el de Hyprland) y los de GNOME, KDE, Xfce…
const TERMINALES: &[&str] = &["kitty", "ptyxis", "gnome-terminal", "kgx", "konsole", "xfce4-terminal", "alacritty", "wezterm", "foot", "x-terminal-emulator"];

/// Argumentos para abrir el terminal `t` en `dir` y, si se da, ejecutar `orden` en él.
fn args_terminal(t: &str, dir: Option<&Path>, orden: &[&str]) -> Vec<String> {
    let d = dir.map(|d| d.to_string_lossy().into_owned());
    let mut a: Vec<String> = Vec::new();
    let o = || orden.iter().map(|s| s.to_string());
    match t {
        "kitty" => {
            if let Some(d) = d {
                a.extend(["--directory".into(), d]);
            }
            a.extend(o());
        }
        "ptyxis" | "gnome-terminal" | "kgx" => {
            if t == "ptyxis" {
                a.push("--new-window".into());
            }
            if let Some(d) = d {
                a.push(format!("--working-directory={d}"));
            }
            if !orden.is_empty() {
                a.push("--".into());
                a.extend(o());
            }
        }
        "konsole" => {
            if let Some(d) = d {
                a.extend(["--workdir".into(), d]);
            }
            if !orden.is_empty() {
                a.push("-e".into());
                a.extend(o());
            }
        }
        "xfce4-terminal" => {
            if let Some(d) = d {
                a.push(format!("--working-directory={d}"));
            }
            if !orden.is_empty() {
                a.push("-x".into());
                a.extend(o());
            }
        }
        "alacritty" => {
            if let Some(d) = d {
                a.extend(["--working-directory".into(), d]);
            }
            if !orden.is_empty() {
                a.push("-e".into());
                a.extend(o());
            }
        }
        "wezterm" => {
            a.push("start".into());
            if let Some(d) = d {
                a.extend(["--cwd".into(), d]);
            }
            if !orden.is_empty() {
                a.push("--".into());
                a.extend(o());
            }
        }
        "foot" => {
            if let Some(d) = d {
                a.extend(["-D".into(), d]);
            }
            a.extend(o());
        }
        // x-terminal-emulator, $TERMINAL u otro: la carpeta va como directorio de trabajo.
        _ => {
            if !orden.is_empty() {
                a.push("-e".into());
                a.extend(o());
            }
        }
    }
    a
}

/// Abre un terminal en `dir` (y ejecuta `orden` si no está vacía) con el primero que haya:
/// `$TERMINAL`, kitty o el del escritorio. Devuelve su nombre, o `None` si no hay ninguno.
pub fn abrir_terminal(dir: Option<&Path>, orden: &[&str]) -> Option<String> {
    let propio = std::env::var("TERMINAL").ok().filter(|t| !t.trim().is_empty());
    let candidatos = propio.iter().map(String::as_str).chain(TERMINALES.iter().copied());
    for t in candidatos {
        if !existe_programa(t) {
            continue;
        }
        let nombre = Path::new(t).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| t.to_string());
        let mut c = std::process::Command::new(t);
        c.args(args_terminal(&nombre, dir, orden));
        if let Some(d) = dir {
            c.current_dir(d);
        }
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if let Ok(mut h) = c.spawn() {
            std::thread::spawn(move || {
                let _ = h.wait();
            });
            return Some(nombre);
        }
    }
    None
}

pub fn existe_programa(p: &str) -> bool {
    glib::find_program_in_path(p).is_some()
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn argumentos_de_terminal() {
        let d = Path::new("/tmp/una carpeta");
        assert_eq!(args_terminal("kitty", Some(d), &[]), ["--directory", "/tmp/una carpeta"]);
        assert_eq!(args_terminal("kitty", None, &["ssh", "h"]), ["ssh", "h"]);
        assert_eq!(args_terminal("gnome-terminal", Some(d), &["ssh", "h"]), ["--working-directory=/tmp/una carpeta", "--", "ssh", "h"]);
        assert_eq!(args_terminal("ptyxis", Some(d), &[]), ["--new-window", "--working-directory=/tmp/una carpeta"]);
        assert_eq!(args_terminal("konsole", None, &["ssh", "h"]), ["-e", "ssh", "h"]);
        assert_eq!(args_terminal("wezterm", Some(d), &[]), ["start", "--cwd", "/tmp/una carpeta"]);
        assert_eq!(args_terminal("x-terminal-emulator", Some(d), &["ssh", "h"]), ["-e", "ssh", "h"]);
        assert!(args_terminal("x-terminal-emulator", Some(d), &[]).is_empty());
    }

    #[test]
    fn orden_natural() {
        let mut v = vec!["foto10.jpg", "Foto2.jpg", "árbol", "zeta", "foto1.jpg"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["árbol", "foto1.jpg", "Foto2.jpg", "foto10.jpg", "zeta"]);
        assert_eq!(natural("item2", "item2"), Ordering::Equal);
        assert_eq!(natural("item002", "item2"), "item002".cmp("item2"));
        assert_eq!(natural("item2", "item10"), Ordering::Less);
    }

    #[test]
    fn ordenar_por_tipo() {
        let mk = |n: &str, dir: bool| Entrada {
            nombre: n.into(),
            ruta: format!("/tmp/{n}"),
            dir,
            enlace: false,
            tam: 0,
            mtime: 0,
            modo: 0o644,
            remota: false,
        };
        let mut v = vec![mk("b.txt", false), mk("a.RS", false), mk("c", false), mk("z", true)];
        ordenar(&mut v, Orden::Tipo, false, true);
        let nombres: Vec<&str> = v.iter().map(|e| e.nombre.as_str()).collect();
        assert_eq!(nombres, ["z", "c", "a.RS", "b.txt"]);
    }

    #[test]
    fn carpetas_primero_o_mezcladas_ordenadas_con_todo() {
        let mk = |n: &str, dir: bool, mtime: i64| Entrada {
            nombre: n.into(),
            ruta: format!("/tmp/{n}"),
            dir,
            enlace: false,
            tam: 0,
            mtime,
            modo: 0o644,
            remota: false,
        };
        let base = vec![mk("b", false, 10), mk("c", true, 5), mk("a", false, 30), mk("d", true, 20)];
        let nombres = |v: &[Entrada]| v.iter().map(|e| e.nombre.clone()).collect::<Vec<_>>().join("");

        // Carpetas primero, y dentro de cada grupo lo más reciente delante.
        let mut v = base.clone();
        ordenar(&mut v, Orden::Fecha, true, true);
        assert_eq!(nombres(&v), "dcab");
        // Mezcladas: solo cuenta la fecha.
        let mut v = base.clone();
        ordenar(&mut v, Orden::Fecha, true, false);
        assert_eq!(nombres(&v), "adbc");
        // Alfabético inverso, sin separar carpetas.
        let mut v = base.clone();
        ordenar(&mut v, Orden::Nombre, true, false);
        assert_eq!(nombres(&v), "dcba");
    }

    #[test]
    fn extensiones_y_nombres_libres() {
        assert_eq!(partir_extension("copia.tar.gz"), ("copia".into(), "tar.gz".into()));
        assert_eq!(partir_extension(".bashrc"), (".bashrc".into(), String::new()));
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), "").unwrap();
        std::fs::write(d.path().join("a (2).txt"), "").unwrap();
        assert_eq!(nombre_libre(d.path(), "a.txt"), d.path().join("a (3).txt"));
        assert_eq!(nombre_libre(d.path(), "b.txt"), d.path().join("b.txt"));
    }

    #[test]
    fn copiar_mover_y_medir() {
        let d = tempfile::tempdir().unwrap();
        let o = d.path().join("origen");
        std::fs::create_dir_all(o.join("sub")).unwrap();
        std::fs::write(o.join("x"), vec![1u8; 3000]).unwrap();
        std::fs::write(o.join("sub").join("y"), vec![2u8; 5000]).unwrap();
        assert_eq!(medir(std::slice::from_ref(&o)), (8000, 2));
        let mut n = 0;
        copiar_local(&o, &d.path().join("copia"), &mut |b, _| n += b, &|| false).unwrap();
        assert_eq!(n, 8000);
        assert_eq!(std::fs::read(d.path().join("copia/sub/y")).unwrap().len(), 5000);
        // Dentro de sí misma, no.
        assert!(copiar_local(&o, &o.join("sub/dentro"), &mut |_, _| {}, &|| false).is_err());
        mover_local(&d.path().join("copia"), &d.path().join("movida"), &mut |_, _| {}, &|| false).unwrap();
        assert!(!d.path().join("copia").exists() && d.path().join("movida/x").exists());
        // Cancelar a medias no deja el archivo a medio copiar.
        assert!(copiar_local(&o.join("x"), &d.path().join("z"), &mut |_, _| {}, &|| true).is_err());
        assert!(!d.path().join("z").exists());
    }

    #[test]
    fn tamanos() {
        assert_eq!(tam_humano(512), "512 B");
        assert_eq!(tam_humano(1536), "1,5 KB");
        assert_eq!(tam_humano(50 * 1024 * 1024), "50 MB");
    }
}
