//! Servidores SFTP (SSH) en Rust puro con `russh` y `russh-sftp`.
//!
//! Todo lo de red corre en un runtime de tokio propio; la interfaz espera
//! los resultados con [`en_rt`] sin bloquearse. La clave del servidor se
//! comprueba contra `~/.ssh/known_hosts` con las reglas de OpenSSH: si
//! cambió se rechaza siempre y si es nueva se pregunta al usuario
//! (mostrando la huella) **antes** de mandar la contraseña.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use russh::client;
use russh::keys::{Algorithm, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::archivos::Entrada;
use crate::known_hosts::{self, EstadoHost};

static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .thread_name("teseo-red")
            .enable_all()
            .build()
            .expect("runtime de tokio")
    })
}

/// Ejecuta `fut` en el runtime de red y espera el resultado desde GTK.
pub async fn en_rt<T: Send + 'static>(fut: impl Future<Output = T> + Send + 'static) -> T {
    let (tx, rx) = async_channel::bounded(1);
    rt().spawn(async move {
        let _ = tx.send(fut.await).await;
    });
    rx.recv().await.expect("tarea de red interrumpida")
}

// ── Servidores guardados ────────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct Servidor {
    pub nombre: String,
    pub host: String,
    #[serde(default = "puerto_ssh")]
    pub puerto: u16,
    pub usuario: String,
    /// Carpeta inicial ("" = carpeta personal).
    #[serde(default)]
    pub ruta: String,
    /// Color del servidor en la barra lateral.
    #[serde(default)]
    pub color: String,
}

fn puerto_ssh() -> u16 {
    22
}

impl Servidor {
    pub fn clave_llavero(&self) -> String {
        format!("{}@{}:{}", self.usuario, self.host, self.puerto)
    }
    pub fn titulo(&self) -> String {
        if self.nombre.is_empty() { self.host.clone() } else { self.nombre.clone() }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct ArchivoServidores {
    #[serde(default, rename = "servidor")]
    servidores: Vec<Servidor>,
}

fn ruta_servidores() -> PathBuf {
    crate::config::dir().join("servidores.toml")
}

pub fn cargar_servidores() -> Vec<Servidor> {
    std::fs::read_to_string(ruta_servidores())
        .ok()
        .and_then(|t| toml::from_str::<ArchivoServidores>(&t).ok())
        .map(|a| a.servidores)
        .unwrap_or_default()
}

pub fn guardar_servidores(v: &[Servidor]) {
    let a = ArchivoServidores { servidores: v.to_vec() };
    if let Ok(t) = toml::to_string_pretty(&a) {
        crate::config::escribir_privado(&ruta_servidores(), &t);
    }
}

// ── Conexión ────────────────────────────────────────────────────────

/// Pregunta al usuario si confía en un servidor nuevo.
pub struct PreguntaHost {
    pub host: String,
    pub huella: String,
    pub responder: async_channel::Sender<bool>,
}

struct Manejador {
    host: String,
    puerto: u16,
    preguntar: async_channel::Sender<PreguntaHost>,
    veredicto: Arc<Mutex<Option<String>>>,
}

impl client::Handler for Manejador {
    type Error = russh::Error;

    async fn check_server_key(&mut self, clave: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = clave else {
            *self.veredicto.lock().unwrap() = Some("El servidor usa certificados SSH de host, que aún no se admiten".into());
            return Ok(false);
        };
        let Some(kh) = known_hosts::ruta_por_defecto() else { return Ok(false) };
        let estado = known_hosts::comprobar_archivo(&kh, &self.host, self.puerto, key).unwrap_or(EstadoHost::Desconocido);
        match estado {
            EstadoHost::Conocido => Ok(true),
            EstadoHost::Desconocido => {
                let (tx, rx) = async_channel::bounded(1);
                let p = PreguntaHost { host: known_hosts::nombre_host(&self.host, self.puerto), huella: known_hosts::huella(key), responder: tx };
                if self.preguntar.send(p).await.is_err() {
                    return Ok(false);
                }
                if rx.recv().await.unwrap_or(false) {
                    if let Err(e) = known_hosts::anotar(&kh, &self.host, self.puerto, key) {
                        eprintln!("teseo: {e}");
                    }
                    Ok(true)
                } else {
                    *self.veredicto.lock().unwrap() = Some("Conexión cancelada: no se aceptó la clave del servidor".into());
                    Ok(false)
                }
            }
            EstadoHost::Cambiado { linea } | EstadoHost::OtroAlgoritmo { linea, .. } => {
                *self.veredicto.lock().unwrap() = Some(format!(
                    "¡La clave del servidor ha CAMBIADO! Podría ser una suplantación. Revisa la línea {} de ~/.ssh/known_hosts",
                    linea + 1
                ));
                Ok(false)
            }
            EstadoHost::Revocado { .. } => {
                *self.veredicto.lock().unwrap() = Some("La clave del servidor está revocada en known_hosts".into());
                Ok(false)
            }
        }
    }
}

pub struct Conexion {
    pub srv: Servidor,
    ssh: client::Handle<Manejador>,
    pub sftp: SftpSession,
    pub casa: String,
}

impl std::fmt::Debug for Conexion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Conexion({})", self.srv.clave_llavero())
    }
}

/// Conecta (dentro del runtime): agente SSH, claves de `~/.ssh` y, por último, la contraseña.
pub async fn conectar(srv: Servidor, contrasena: Option<String>, preguntar: async_channel::Sender<PreguntaHost>) -> Result<Arc<Conexion>, String> {
    // Preferir el tipo de clave que ya tenemos anotado de este servidor
    // (si no, OpenSSH avisaría de "otro algoritmo" aunque sea el mismo).
    let mut preferidos = russh::Preferred::default();
    if let Some(kh) = known_hosts::ruta_por_defecto()
        && let Ok(t) = std::fs::read_to_string(kh)
    {
        let anotados = known_hosts::algoritmos_anotados(&t, &srv.host, srv.puerto);
        if !anotados.is_empty() {
            preferidos.key = std::borrow::Cow::Owned(known_hosts::ordenar_preferidos(&preferidos.key, &anotados));
        }
    }
    let config = Arc::new(client::Config {
        preferred: preferidos,
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 4,
        nodelay: true,
        window_size: 8 * 1024 * 1024,
        ..Default::default()
    });
    let veredicto = Arc::new(Mutex::new(None));
    let m = Manejador { host: srv.host.clone(), puerto: srv.puerto, preguntar, veredicto: veredicto.clone() };
    let r = tokio::time::timeout(Duration::from_secs(120), client::connect(config, (srv.host.clone(), srv.puerto), m)).await;
    let mut ssh = match r {
        Err(_) => return Err(format!("{} no responde", srv.host)),
        Ok(Err(e)) => {
            if let Some(v) = veredicto.lock().unwrap().take() {
                return Err(v);
            }
            return Err(format!("No se pudo conectar con {}: {e}", srv.host));
        }
        Ok(Ok(h)) => h,
    };
    autenticar(&srv, &mut ssh, contrasena.as_deref()).await?;
    let canal = ssh.channel_open_session().await.map_err(|e| e.to_string())?;
    canal
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| format!("{} no ofrece SFTP: {e}", srv.host))?;
    let sftp = SftpSession::new(canal.into_stream()).await.map_err(|e| format!("No se pudo iniciar SFTP: {e}"))?;
    let casa = sftp.canonicalize(".").await.unwrap_or_else(|_| "/".into());
    Ok(Arc::new(Conexion { srv, ssh, sftp, casa }))
}

async fn autenticar(srv: &Servidor, ssh: &mut client::Handle<Manejador>, contrasena: Option<&str>) -> Result<(), String> {
    use russh::keys::agent::AgentIdentity;
    use russh::keys::agent::client::AgentClient;
    let u = srv.usuario.as_str();
    let hash_rsa = ssh.best_supported_rsa_hash().await.ok().flatten().flatten();
    // La contraseña primero si el usuario la dio: es lo que espera.
    if let Some(c) = contrasena
        && !c.is_empty()
    {
        if let Ok(r) = ssh.authenticate_password(u, c).await
            && r.success()
        {
            return Ok(());
        }
    }
    if std::env::var_os("SSH_AUTH_SOCK").is_some()
        && let Ok(mut ag) = AgentClient::connect_env().await
        && let Ok(ids) = ag.request_identities().await
    {
        for id in ids {
            let AgentIdentity::PublicKey { key, .. } = id else { continue };
            let h = if matches!(key.algorithm(), Algorithm::Rsa { .. }) { hash_rsa } else { None };
            if let Ok(r) = ssh.authenticate_publickey_with(u, key, h, &mut ag).await
                && r.success()
            {
                return Ok(());
            }
        }
    }
    let casa = crate::archivos::casa();
    for n in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let Ok(t) = std::fs::read_to_string(casa.join(".ssh").join(n)) else { continue };
        let Ok(k) = russh::keys::decode_secret_key(&t, None) else { continue };
        let h = if matches!(k.algorithm(), Algorithm::Rsa { .. }) { hash_rsa } else { None };
        if let Ok(r) = ssh.authenticate_publickey(u, PrivateKeyWithHashAlg::new(Arc::new(k), h)).await
            && r.success()
        {
            return Ok(());
        }
    }
    Err(if contrasena.is_some_and(|c| !c.is_empty()) {
        format!("Usuario o contraseña incorrectos en {}", srv.host)
    } else {
        "El servidor pide contraseña".into()
    })
}

pub fn unir(base: &str, nombre: &str) -> String {
    if base.ends_with('/') { format!("{base}{nombre}") } else { format!("{base}/{nombre}") }
}

pub fn padre(ruta: &str) -> Option<String> {
    if ruta == "/" || ruta.is_empty() {
        return None;
    }
    let r = ruta.trim_end_matches('/');
    match r.rfind('/') {
        Some(0) => Some("/".into()),
        Some(i) => Some(r[..i].into()),
        None => None,
    }
}

const TROZO: usize = 256 * 1024;

impl Conexion {
    pub async fn listar(&self, ruta: &str) -> Result<Vec<Entrada>, String> {
        let rd = self.sftp.read_dir(ruta).await.map_err(|e| e.to_string())?;
        let mut v = Vec::new();
        for e in rd {
            let nombre = e.file_name();
            if nombre == "." || nombre == ".." {
                continue;
            }
            let m = e.metadata();
            let completa = unir(ruta, &nombre);
            let enlace = m.is_symlink();
            let (dir, tam) = if enlace {
                match self.sftp.metadata(completa.as_str()).await {
                    Ok(d) => (d.is_dir(), d.len()),
                    Err(_) => (false, 0),
                }
            } else {
                (m.is_dir(), m.len())
            };
            v.push(Entrada {
                nombre,
                ruta: completa,
                dir,
                enlace,
                tam,
                mtime: m.mtime.unwrap_or(0) as i64,
                modo: m.permissions.unwrap_or(0),
                remota: true,
            });
        }
        Ok(v)
    }

    pub async fn crear_carpeta(&self, ruta: &str) -> Result<(), String> {
        self.sftp.create_dir(ruta).await.map_err(|e| e.to_string())
    }

    pub async fn renombrar(&self, de: &str, a: &str) -> Result<(), String> {
        self.sftp.rename(de, a).await.map_err(|e| e.to_string())
    }

    /// Borra un archivo o una carpeta entera.
    pub async fn borrar(&self, ruta: &str) -> Result<(), String> {
        let m = self.sftp.symlink_metadata(ruta).await.map_err(|e| e.to_string())?;
        if m.is_dir() {
            let hijos = self.listar(ruta).await?;
            for h in hijos {
                Box::pin(self.borrar(&h.ruta)).await?;
            }
            self.sftp.remove_dir(ruta).await.map_err(|e| e.to_string())
        } else {
            self.sftp.remove_file(ruta).await.map_err(|e| e.to_string())
        }
    }

    /// Tamaño total de un árbol remoto.
    pub async fn medir(&self, ruta: &str) -> u64 {
        let Ok(m) = self.sftp.symlink_metadata(ruta).await else { return 0 };
        if m.is_dir() {
            let mut t = 0;
            if let Ok(h) = self.listar(ruta).await {
                for e in h {
                    t += if e.dir && !e.enlace { Box::pin(self.medir(&e.ruta)).await } else { e.tam };
                }
            }
            t
        } else {
            m.len()
        }
    }

    /// Descarga (recursiva) `remoto` en `local`.
    pub async fn bajar(&self, remoto: &str, local: &Path, prog: &(dyn Fn(u64, &str) + Send + Sync), cancelar: &(dyn Fn() -> bool + Send + Sync)) -> Result<(), String> {
        if cancelar() {
            return Err("Cancelado".into());
        }
        let m = self.sftp.metadata(remoto).await.map_err(|e| format!("{remoto}: {e}"))?;
        if m.is_dir() {
            tokio::fs::create_dir_all(local).await.map_err(|e| format!("{}: {e}", local.display()))?;
            for e in self.listar(remoto).await? {
                Box::pin(self.bajar(&e.ruta, &local.join(&e.nombre), prog, cancelar)).await?;
            }
            return Ok(());
        }
        let nombre = local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut f = self.sftp.open(remoto).await.map_err(|e| format!("{remoto}: {e}"))?;
        let mut g = tokio::fs::File::create(local).await.map_err(|e| format!("{}: {e}", local.display()))?;
        let mut buf = vec![0u8; TROZO];
        loop {
            if cancelar() {
                drop(g);
                let _ = tokio::fs::remove_file(local).await;
                return Err("Cancelado".into());
            }
            let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            g.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
            prog(n as u64, &nombre);
        }
        g.flush().await.map_err(|e| e.to_string())?;
        if let Some(p) = m.permissions {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(local, std::fs::Permissions::from_mode(p & 0o7777)).await;
        }
        Ok(())
    }

    /// Sube (recursiva) `local` a `remoto`.
    pub async fn subir(&self, local: &Path, remoto: &str, prog: &(dyn Fn(u64, &str) + Send + Sync), cancelar: &(dyn Fn() -> bool + Send + Sync)) -> Result<(), String> {
        if cancelar() {
            return Err("Cancelado".into());
        }
        let m = tokio::fs::symlink_metadata(local).await.map_err(|e| format!("{}: {e}", local.display()))?;
        if m.is_dir() {
            if self.sftp.metadata(remoto).await.is_err() {
                self.sftp.create_dir(remoto).await.map_err(|e| format!("{remoto}: {e}"))?;
            }
            let mut rd = tokio::fs::read_dir(local).await.map_err(|e| e.to_string())?;
            while let Ok(Some(e)) = rd.next_entry().await {
                let n = e.file_name().to_string_lossy().into_owned();
                Box::pin(self.subir(&e.path(), &unir(remoto, &n), prog, cancelar)).await?;
            }
            return Ok(());
        }
        if m.file_type().is_symlink() {
            // Se sube el contenido al que apunta.
            if tokio::fs::metadata(local).await.map(|d| d.is_dir()).unwrap_or(false) {
                return Ok(());
            }
        }
        let nombre = local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut f = tokio::fs::File::open(local).await.map_err(|e| format!("{}: {e}", local.display()))?;
        let flags = OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE;
        let mut g = self.sftp.open_with_flags(remoto, flags).await.map_err(|e| format!("{remoto}: {e}"))?;
        let mut buf = vec![0u8; TROZO];
        loop {
            if cancelar() {
                drop(g);
                let _ = self.sftp.remove_file(remoto).await;
                return Err("Cancelado".into());
            }
            let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            g.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
            prog(n as u64, &nombre);
        }
        g.shutdown().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    pub async fn cerrar(&self) {
        let _ = self.sftp.close().await;
        let _ = self.ssh.disconnect(russh::Disconnect::ByApplication, "", "es").await;
    }
}

#[cfg(test)]
#[path = "pruebas_sftp.rs"]
mod pruebas;
