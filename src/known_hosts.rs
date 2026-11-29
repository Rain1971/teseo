//! Lectura y anotación de `~/.ssh/known_hosts` con las mismas reglas que
//! OpenSSH: nombres separados por comas, `[host]:puerto` para puertos
//! distintos del 22, comodines `*` y `?`, negaciones `!patrón`, nombres
//! cifrados (`|1|sal|hmac`) y las marcas `@revoked` y `@cert-authority`.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
type Result<T> = std::result::Result<T, String>;

/// Errores como texto (Teseo los muestra tal cual).
struct Error;
#[allow(non_snake_case)]
impl Error {
    fn io(m: String, e: std::io::Error) -> String {
        format!("{m}: {e}")
    }
    fn Format(m: String) -> String {
        m
    }
}
use hmac::{Hmac, Mac};
use russh::keys::{Algorithm, HashAlg, PublicKey};
use sha1::Sha1;

/// Resultado de buscar la clave de un servidor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EstadoHost {
    /// La clave está anotada para este servidor.
    Conocido,
    /// El servidor no figura con ninguna clave de ese algoritmo.
    Desconocido,
    /// El servidor figura con otra clave del mismo algoritmo: posible
    /// suplantación.
    Cambiado { linea: usize },
    /// La clave está marcada como revocada.
    Revocado { linea: usize },
    /// El servidor no figura con ninguna clave de este algoritmo, pero sí
    /// con una de otro: también puede ser una suplantación (quien está en
    /// medio ofrece solo el tipo de clave que tiene). OpenSSH avisa igual.
    OtroAlgoritmo { linea: usize, algoritmo: String },
}

/// Nombre con el que se anota un servidor.
pub fn nombre_host(host: &str, puerto: u16) -> String {
    if puerto == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{puerto}")
    }
}

/// Huella SHA-256 al estilo de OpenSSH (`SHA256:…`).
pub fn huella(clave: &PublicKey) -> String {
    clave.fingerprint(HashAlg::Sha256).to_string()
}

/// Ruta habitual: `~/.ssh/known_hosts`.
pub fn ruta_por_defecto() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ssh").join("known_hosts"))
}

/// Comprueba `clave` para `host:puerto` frente al contenido de un
/// `known_hosts`.
pub fn comprobar(contenido: &str, host: &str, puerto: u16, clave: &PublicKey) -> EstadoHost {
    let nombre = nombre_host(host, puerto);
    let mut conocido = false;
    let mut cambiado = None;
    let mut otro_algoritmo: Option<(usize, String)> = None;
    for (i, linea) in contenido.lines().enumerate() {
        let n = i + 1;
        let linea = linea.trim();
        if linea.is_empty() || linea.starts_with('#') {
            continue;
        }
        let mut campos = linea.split_whitespace();
        let Some(mut primero) = campos.next() else { continue };
        let mut revocada = false;
        if primero.starts_with('@') {
            match primero {
                "@revoked" => revocada = true,
                // Las autoridades de certificación no se usan aquí.
                _ => continue,
            }
            let Some(p) = campos.next() else { continue };
            primero = p;
        }
        let (Some(alg), Some(b64)) = (campos.next(), campos.next()) else { continue };
        if !coincide_lista(&nombre, primero) {
            continue;
        }
        let Ok(anotada) = PublicKey::from_openssh(&format!("{alg} {b64}")) else {
            continue;
        };
        if revocada {
            if anotada.key_data() == clave.key_data() {
                return EstadoHost::Revocado { linea: n };
            }
            continue;
        }
        if anotada.key_data() == clave.key_data() {
            conocido = true;
        } else if familia(&anotada.algorithm()) == familia(&clave.algorithm()) {
            if cambiado.is_none() {
                cambiado = Some(n);
            }
        } else if otro_algoritmo.is_none() {
            otro_algoritmo = Some((n, anotada.algorithm().as_str().to_string()));
        }
    }
    if conocido {
        EstadoHost::Conocido
    } else if let Some(linea) = cambiado {
        EstadoHost::Cambiado { linea }
    } else if let Some((linea, algoritmo)) = otro_algoritmo {
        EstadoHost::OtroAlgoritmo { linea, algoritmo }
    } else {
        EstadoHost::Desconocido
    }
}

/// Tipo de clave sin la función resumen de la firma (las RSA se anotan como
/// `ssh-rsa` aunque se negocien como `rsa-sha2-256` o `rsa-sha2-512`).
fn familia(a: &Algorithm) -> String {
    match a {
        Algorithm::Rsa { .. } => "ssh-rsa".to_string(),
        otro => otro.as_str().to_string(),
    }
}

/// Tipos de clave (sin repetir) con los que figura `host:puerto` en el
/// contenido de un `known_hosts`, en el orden en que aparecen.
pub fn algoritmos_anotados(contenido: &str, host: &str, puerto: u16) -> Vec<Algorithm> {
    let nombre = nombre_host(host, puerto);
    let mut out: Vec<Algorithm> = Vec::new();
    for linea in contenido.lines() {
        let linea = linea.trim();
        if linea.is_empty() || linea.starts_with('#') || linea.starts_with('@') {
            continue;
        }
        let mut campos = linea.split_whitespace();
        let (Some(nombres), Some(alg), Some(b64)) = (campos.next(), campos.next(), campos.next()) else {
            continue;
        };
        if !coincide_lista(&nombre, nombres) {
            continue;
        }
        if let Ok(k) = PublicKey::from_openssh(&format!("{alg} {b64}")) {
            let a = k.algorithm();
            if !out.iter().any(|x| familia(x) == familia(&a)) {
                out.push(a);
            }
        }
    }
    out
}

/// Ordena `por_defecto` poniendo delante los algoritmos de clave de servidor
/// ya anotados para ese servidor, como hace OpenSSH, para que el servidor
/// legítimo presente la clave que ya se conoce.
pub fn ordenar_preferidos(por_defecto: &[Algorithm], anotados: &[Algorithm]) -> Vec<Algorithm> {
    let es_anotado = |a: &Algorithm| anotados.iter().any(|x| familia(x) == familia(a));
    let mut out: Vec<Algorithm> = por_defecto.iter().filter(|a| es_anotado(a)).cloned().collect();
    out.extend(por_defecto.iter().filter(|a| !es_anotado(a)).cloned());
    out
}

/// Como [`comprobar`], leyendo el archivo (si no existe, nada es conocido).
pub fn comprobar_archivo(ruta: &Path, host: &str, puerto: u16, clave: &PublicKey) -> Result<EstadoHost> {
    match std::fs::read(ruta) {
        Ok(b) => Ok(comprobar(&String::from_utf8_lossy(&b), host, puerto, clave)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(EstadoHost::Desconocido),
        Err(e) => Err(Error::io(format!("no se pudo leer {}", ruta.display()), e)),
    }
}

/// Añade una línea al final de `known_hosts` (lo crea con permisos 0600 si
/// no existe). Nunca reescribe lo que ya hay.
pub fn anotar(ruta: &Path, host: &str, puerto: u16, clave: &PublicKey) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let ctx = || format!("no se pudo anotar la clave del servidor en {}", ruta.display());
    if let Some(dir) = ruta.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|e| Error::io(ctx(), e))?;
    }
    let texto = clave
        .to_openssh()
        .map_err(|e| Error::Format(format!("clave de servidor no válida: {e}")))?;
    // Sin el comentario: solo algoritmo y clave.
    let mut partes = texto.split_whitespace();
    let (Some(alg), Some(b64)) = (partes.next(), partes.next()) else {
        return Err(Error::Format("clave de servidor no válida".into()));
    };
    let mut f = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .open(ruta)
        .map_err(|e| Error::io(ctx(), e))?;
    let mut salto = String::new();
    let len = f.metadata().map_err(|e| Error::io(ctx(), e))?.len();
    if len > 0 {
        let mut ultimo = [0u8; 1];
        f.seek(SeekFrom::End(-1)).map_err(|e| Error::io(ctx(), e))?;
        f.read_exact(&mut ultimo).map_err(|e| Error::io(ctx(), e))?;
        if ultimo[0] != b'\n' {
            salto.push('\n');
        }
    }
    let linea = format!("{salto}{} {alg} {b64}\n", nombre_host(host, puerto));
    f.write_all(linea.as_bytes()).map_err(|e| Error::io(ctx(), e))?;
    f.sync_all().map_err(|e| Error::io(ctx(), e))?;
    Ok(())
}

/// Lista de patrones separados por comas: coincide si alguno positivo
/// coincide y ninguno negado lo hace.
fn coincide_lista(nombre: &str, lista: &str) -> bool {
    let mut si = false;
    for patron in lista.split(',') {
        if let Some(neg) = patron.strip_prefix('!') {
            if comodin(neg, nombre) {
                return false;
            }
        } else if patron.starts_with("|1|") {
            if coincide_cifrado(nombre, patron) {
                si = true;
            }
        } else if comodin(patron, nombre) {
            si = true;
        }
    }
    si
}

fn coincide_cifrado(nombre: &str, patron: &str) -> bool {
    let mut partes = patron.splitn(4, '|').skip(2);
    let (Some(sal), Some(hash)) = (partes.next(), partes.next()) else { return false };
    let b64 = base64::engine::general_purpose::STANDARD;
    let (Ok(sal), Ok(hash)) = (b64.decode(sal), b64.decode(hash)) else { return false };
    let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(&sal) else { return false };
    mac.update(nombre.as_bytes());
    mac.verify_slice(&hash).is_ok()
}

/// Comodines `*` y `?` sin distinguir mayúsculas (como OpenSSH).
fn comodin(patron: &str, texto: &str) -> bool {
    let p: Vec<char> = patron.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = texto.to_ascii_lowercase().chars().collect();
    let (mut i, mut j) = (0, 0);
    let mut estrella: Option<(usize, usize)> = None;
    while j < t.len() {
        if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            estrella = Some((i, j));
            i += 1;
        } else if let Some((ei, ej)) = estrella {
            i = ei + 1;
            j = ej + 1;
            estrella = Some((ei, ej + 1));
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        i += 1;
    }
    i == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const ED_B: &str = "AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";
    const ED_C: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";

    fn clave(b64: &str) -> PublicKey {
        PublicKey::from_openssh(&format!("ssh-ed25519 {b64}")).unwrap()
    }

    #[test]
    fn comodines() {
        assert!(comodin("*.local", "nas.local"));
        assert!(comodin("nas?", "nas1"));
        assert!(!comodin("nas?", "nas12"));
        assert!(comodin("*", "x"));
        assert!(comodin("N*S", "nas"));
        assert!(!comodin("*.local", "nas.lan"));
        assert!(comodin("[nas]:2222", "[nas]:2222"));
    }

    #[test]
    fn estados() {
        let kh = format!(
            "# comentario\n\
             nas.local,192.168.1.10 ssh-ed25519 {ED_A}\n\
             [nas.local]:2222 ssh-ed25519 {ED_B} comentario\n\
             *.casa,!router.casa ssh-ed25519 {ED_C}\n\
             @revoked viejo.casa ssh-ed25519 {ED_C}\n\
             @cert-authority *.empresa ssh-ed25519 {ED_A}\n\
             nas.local ssh-rsa basura-que-no-se-puede-leer\n"
        );
        assert_eq!(comprobar(&kh, "nas.local", 22, &clave(ED_A)), EstadoHost::Conocido);
        assert_eq!(comprobar(&kh, "192.168.1.10", 22, &clave(ED_A)), EstadoHost::Conocido);
        assert_eq!(comprobar(&kh, "nas.local", 22, &clave(ED_B)), EstadoHost::Cambiado { linea: 2 });
        assert_eq!(comprobar(&kh, "nas.local", 2222, &clave(ED_B)), EstadoHost::Conocido);
        assert_eq!(comprobar(&kh, "nas.local", 2222, &clave(ED_A)), EstadoHost::Cambiado { linea: 3 });
        assert_eq!(comprobar(&kh, "otro", 22, &clave(ED_A)), EstadoHost::Desconocido);
        assert_eq!(comprobar(&kh, "tele.casa", 22, &clave(ED_C)), EstadoHost::Conocido);
        assert_eq!(comprobar(&kh, "router.casa", 22, &clave(ED_C)), EstadoHost::Desconocido);
        assert_eq!(comprobar(&kh, "viejo.casa", 22, &clave(ED_C)), EstadoHost::Revocado { linea: 5 });
        assert_eq!(comprobar(&kh, "x.empresa", 22, &clave(ED_A)), EstadoHost::Desconocido);
    }

    const ECDSA: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBDx8782mMljIr7iXXumVDWzXoOLRYyuAzov2mS8tLTlqj6Jqps386yFyv5n81bM/LRoc8PAMI/dVvna+lVhi4m4=";

    #[test]
    fn otro_algoritmo_no_pasa_por_desconocido() {
        let kh = format!("nas.local ssh-ed25519 {ED_A}\n");
        let ecdsa = PublicKey::from_openssh(&format!("ecdsa-sha2-nistp256 {ECDSA}")).unwrap();
        assert_eq!(
            comprobar(&kh, "nas.local", 22, &ecdsa),
            EstadoHost::OtroAlgoritmo { linea: 1, algoritmo: "ssh-ed25519".into() }
        );
        // Si también figura con esa otra clave, es conocido.
        let kh2 = format!("{kh}nas.local ecdsa-sha2-nistp256 {ECDSA}\n");
        assert_eq!(comprobar(&kh2, "nas.local", 22, &ecdsa), EstadoHost::Conocido);
        // Otro servidor sigue siendo desconocido.
        assert_eq!(comprobar(&kh, "otro", 22, &ecdsa), EstadoHost::Desconocido);
        // Una clave distinta del mismo tipo sigue siendo «cambiada».
        assert_eq!(comprobar(&kh, "nas.local", 22, &clave(ED_B)), EstadoHost::Cambiado { linea: 1 });
    }

    #[test]
    fn preferidos_segun_lo_anotado() {
        let kh = format!("nas.local ecdsa-sha2-nistp256 {ECDSA}\nnas.local ssh-ed25519 {ED_A}\n");
        let anotados = algoritmos_anotados(&kh, "nas.local", 22);
        assert_eq!(anotados.len(), 2);
        assert!(algoritmos_anotados(&kh, "otro", 22).is_empty());
        let defecto = russh::Preferred::DEFAULT.key.to_vec();
        let orden = ordenar_preferidos(&defecto, &anotados);
        assert_eq!(orden.len(), defecto.len());
        let pos = |a: &str| orden.iter().position(|x| x.as_str() == a);
        let ultimo_anotado = pos("ecdsa-sha2-nistp256").max(pos("ssh-ed25519")).unwrap();
        for (i, a) in orden.iter().enumerate() {
            if !anotados.iter().any(|x| familia(x) == familia(a)) {
                assert!(i > ultimo_anotado, "{a:?} va antes que los anotados");
            }
        }
    }

    #[test]
    fn nombres_cifrados() {
        // Línea cifrada de example.com (misma que usa OpenSSH con «ssh-keygen -H»).
        let kh = format!("|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= ssh-ed25519 {ED_B}\n");
        assert_eq!(comprobar(&kh, "example.com", 22, &clave(ED_B)), EstadoHost::Conocido);
        assert_eq!(comprobar(&kh, "example.org", 22, &clave(ED_B)), EstadoHost::Desconocido);
        assert_eq!(comprobar(&kh, "example.com", 22, &clave(ED_A)), EstadoHost::Cambiado { linea: 1 });
    }

    #[test]
    fn anotar_y_releer() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("ssh").join("known_hosts");
        assert_eq!(comprobar_archivo(&ruta, "nas", 2222, &clave(ED_A)).unwrap(), EstadoHost::Desconocido);
        anotar(&ruta, "nas", 2222, &clave(ED_A)).unwrap();
        // Una línea previa sin salto final no se estropea.
        std::fs::write(dir.path().join("kh2"), format!("otro ssh-ed25519 {ED_C}")).unwrap();
        anotar(&dir.path().join("kh2"), "nas", 22, &clave(ED_B)).unwrap();
        let t = std::fs::read_to_string(dir.path().join("kh2")).unwrap();
        assert_eq!(t, format!("otro ssh-ed25519 {ED_C}\nnas ssh-ed25519 {ED_B}\n"));
        assert_eq!(comprobar_archivo(&ruta, "nas", 2222, &clave(ED_A)).unwrap(), EstadoHost::Conocido);
        assert_eq!(comprobar_archivo(&ruta, "nas", 22, &clave(ED_A)).unwrap(), EstadoHost::Desconocido);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&ruta).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(huella(&clave(ED_A)).starts_with("SHA256:"));
    }
}
