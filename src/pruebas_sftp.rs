//! Prueba de extremo a extremo del cliente SFTP contra un servidor
//! SSH/SFTP de prueba (russh + russh-sftp) que sirve una carpeta temporal.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File as Entrada, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status, StatusCode, Version,
};

const CLAVE_HOST: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACA44UpnUGJbHe3xuiapi6J63A0ArQy/HCZlOf7zrTg5IgAAAJin2rQap9q0
GgAAAAtzc2gtZWQyNTUxOQAAACA44UpnUGJbHe3xuiapi6J63A0ArQy/HCZlOf7zrTg5Ig
AAAECGbp5xRUG+UVjujT/Eif1c9ZdxAgT3/0FSUFwyeMcAGjjhSmdQYlsd7fG6JqmLonrc
DQCtDL8cJmU5/vOtODkiAAAAD3NlcnZpZG9yLXBydWViYQECAwQFBg==
-----END OPENSSH PRIVATE KEY-----
";


const USUARIO: &str = "rafa";
const CONTRASENA: &str = "secreta";

/// Arranca el servidor en un puerto libre y devuelve (puerto, carpeta raíz).
fn arrancar(dir: &Path) -> u16 {
    let raiz = dir.join("raiz");
    fs::create_dir_all(&raiz).unwrap();
    let host = russh::keys::decode_secret_key(CLAVE_HOST, None).unwrap();
    let config = Arc::new(russh::server::Config {
        keys: vec![host],
        auth_rejection_time: Duration::ZERO,
        auth_rejection_time_initial: Some(Duration::ZERO),
        ..Default::default()
    });
    let rt = super::rt();
    let escucha = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let puerto = escucha.local_addr().unwrap().port();
    rt.spawn(async move {
        while let Ok((socket, _)) = escucha.accept().await {
            let sesion = SesionSsh { canales: HashMap::new(), raiz: raiz.clone() };
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(s) = russh::server::run_stream(config, socket, sesion).await {
                    let _ = s.await;
                }
            });
        }
    });
    puerto
}

#[test]
fn ida_y_vuelta_por_sftp() {
    let dir = std::env::temp_dir().join(format!("teseo-prueba-sftp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // known_hosts y claves del usuario real fuera de juego.
    unsafe {
        std::env::set_var("HOME", &dir);
        std::env::remove_var("SSH_AUTH_SOCK");
    }
    let puerto = arrancar(&dir);
    let srv = super::Servidor { nombre: "Prueba".into(), host: "127.0.0.1".into(), puerto, usuario: USUARIO.into(), ruta: String::new(), color: String::new() };

    // Árbol local que se sube.
    let local = dir.join("local");
    fs::create_dir_all(local.join("sub")).unwrap();
    fs::write(local.join("a.txt"), "hola teseo").unwrap();
    fs::write(local.join("sub").join("b.bin"), vec![7u8; 700_000]).unwrap();

    let rt = super::rt();
    rt.block_on(async {
        // Servidor nuevo: se pregunta por su huella y se acepta.
        let (tx, rx) = async_channel::unbounded::<super::PreguntaHost>();
        tokio::spawn(async move {
            while let Ok(p) = rx.recv().await {
                assert!(p.huella.starts_with("SHA256:"));
                let _ = p.responder.send(true).await;
            }
        });
        // Contraseña mala: error claro.
        let malo = super::conectar(srv.clone(), Some("mala".into()), tx.clone()).await;
        assert!(malo.unwrap_err().contains("incorrectos"));

        let c = super::conectar(srv.clone(), Some(CONTRASENA.into()), tx.clone()).await.expect("conecta");
        assert_eq!(c.casa, "/");
        let total = std::sync::atomic::AtomicU64::new(0);
        let prog = |n: u64, _: &str| {
            total.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        };
        c.subir(&local, "/subida", &prog, &|| false).await.expect("sube");
        assert_eq!(total.load(std::sync::atomic::Ordering::Relaxed), 700_010);
        let v = c.listar("/subida").await.unwrap();
        let mut nombres: Vec<_> = v.iter().map(|e| (e.nombre.clone(), e.dir)).collect();
        nombres.sort();
        assert_eq!(nombres, vec![("a.txt".into(), false), ("sub".into(), true)]);
        assert_eq!(c.medir("/subida").await, 700_010);

        c.renombrar("/subida/a.txt", "/subida/c.txt").await.unwrap();
        c.crear_carpeta("/subida/vacia").await.unwrap();
        let bajada = dir.join("bajada");
        c.bajar("/subida", &bajada, &|_, _| {}, &|| false).await.expect("baja");
        assert_eq!(fs::read_to_string(bajada.join("c.txt")).unwrap(), "hola teseo");
        assert_eq!(fs::read(bajada.join("sub").join("b.bin")).unwrap().len(), 700_000);
        assert!(bajada.join("vacia").is_dir());

        c.borrar("/subida").await.expect("borra");
        assert!(c.listar("/").await.unwrap().is_empty());
        c.cerrar().await;

        // La huella quedó anotada: la segunda vez no se pregunta.
        let (tx2, rx2) = async_channel::unbounded::<super::PreguntaHost>();
        drop(rx2);
        let c2 = super::conectar(srv.clone(), Some(CONTRASENA.into()), tx2).await.expect("conecta sin preguntar");
        c2.cerrar().await;
    });
    let _ = fs::remove_dir_all(&dir);
}

struct SesionSsh {
    canales: HashMap<ChannelId, Channel<Msg>>,
    raiz: PathBuf,
}

fn rechazo() -> Auth {
    Auth::Reject { proceed_with_methods: None, partial_success: false }
}

impl russh::server::Handler for SesionSsh {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == USUARIO && password == CONTRASENA { Auth::Accept } else { rechazo() })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.canales.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match (name, self.canales.remove(&channel_id)) {
            ("sftp", Some(canal)) => {
                session.channel_success(channel_id)?;
                let sftp = SftpPrueba {
                    raiz: self.raiz.clone(),
                    archivos: HashMap::new(),
                    carpetas: HashMap::new(),
                    siguiente: 0,
                };
                russh_sftp::server::run(canal.into_stream(), sftp).await;
            }
            _ => session.channel_failure(channel_id)?,
        }
        Ok(())
    }
}

struct SftpPrueba {
    raiz: PathBuf,
    archivos: HashMap<Vec<u8>, fs::File>,
    carpetas: HashMap<Vec<u8>, Option<Vec<Entrada>>>,
    siguiente: u64,
}

fn codigo(e: std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "es".into() }
}

impl SftpPrueba {
    fn ruta(&self, p: &str) -> Result<PathBuf, StatusCode> {
        let mut out = self.raiz.clone();
        for parte in p.split('/') {
            match parte {
                "" | "." => {}
                ".." => return Err(StatusCode::PermissionDenied),
                otra => out.push(otra),
            }
        }
        Ok(out)
    }

    fn corte(&self) -> Result<(), StatusCode> {
        Ok(())
    }

    fn asa(&mut self, prefijo: &str) -> Vec<u8> {
        self.siguiente += 1;
        format!("{prefijo}{}", self.siguiente).into_bytes()
    }

    fn atributos(p: &Path) -> Result<FileAttributes, StatusCode> {
        fs::metadata(p).map(|m| FileAttributes::from(&m)).map_err(codigo)
    }
}

impl russh_sftp::server::Handler for SftpPrueba {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _v: u32, _e: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let limpia = if path == "." || path.is_empty() { "/".to_string() } else { path };
        Ok(Name { id, files: vec![Entrada::dummy(limpia)] })
    }

    async fn open(&mut self, id: u32, filename: SftpString, pflags: OpenFlags, _a: FileAttributes) -> Result<Handle, Self::Error> {
        self.corte()?;
        let ruta = self.ruta(&filename)?;
        let mut o = fs::OpenOptions::new();
        o.read(pflags.contains(OpenFlags::READ)).write(pflags.contains(OpenFlags::WRITE));
        if pflags.contains(OpenFlags::CREATE) {
            if pflags.contains(OpenFlags::EXCLUDE) {
                o.create_new(true);
            } else {
                o.create(true);
            }
        }
        if pflags.contains(OpenFlags::TRUNCATE) {
            o.truncate(true);
        }
        let f = o.open(&ruta).map_err(codigo)?;
        let asa = self.asa("f");
        self.archivos.insert(asa.clone(), f);
        Ok(Handle { id, handle: SftpHandle::from(asa) })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.archivos.remove(handle.as_bytes());
        self.carpetas.remove(handle.as_bytes());
        Ok(ok(id))
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, Self::Error> {
        let f = self.archivos.get_mut(handle.as_bytes()).ok_or(StatusCode::Failure)?;
        f.seek(SeekFrom::Start(offset)).map_err(codigo)?;
        let mut buf = vec![0u8; len as usize];
        let mut n = 0;
        while n < buf.len() {
            let r = f.read(&mut buf[n..]).map_err(codigo)?;
            if r == 0 {
                break;
            }
            n += r;
        }
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
        let f = self.archivos.get_mut(handle.as_bytes()).ok_or(StatusCode::Failure)?;
        f.seek(SeekFrom::Start(offset)).map_err(codigo)?;
        f.write_all(&data).map_err(codigo)?;
        Ok(ok(id))
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        self.corte()?;
        Ok(Attrs { id, attrs: Self::atributos(&self.ruta(&path)?)? })
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        Ok(Attrs { id, attrs: Self::atributos(&self.ruta(&path)?)? })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let f = self.archivos.get(handle.as_bytes()).ok_or(StatusCode::Failure)?;
        let m = f.metadata().map_err(codigo)?;
        Ok(Attrs { id, attrs: FileAttributes::from(&m) })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let ruta = self.ruta(&path)?;
        let mut v = Vec::new();
        for e in fs::read_dir(&ruta).map_err(codigo)? {
            let e = e.map_err(codigo)?;
            let m = e.metadata().map_err(codigo)?;
            v.push(Entrada::new(e.file_name().to_string_lossy().to_string(), FileAttributes::from(&m)));
        }
        let asa = self.asa("d");
        self.carpetas.insert(asa.clone(), Some(v));
        Ok(Handle { id, handle: SftpHandle::from(asa) })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        match self.carpetas.get_mut(handle.as_bytes()) {
            Some(e) => match e.take() {
                Some(files) => Ok(Name { id, files }),
                None => Err(StatusCode::Eof),
            },
            None => Err(StatusCode::Failure),
        }
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        self.corte()?;
        fs::remove_file(self.ruta(&filename)?).map_err(codigo)?;
        Ok(ok(id))
    }

    async fn mkdir(&mut self, id: u32, path: SftpString, _a: FileAttributes) -> Result<Status, Self::Error> {
        fs::create_dir(self.ruta(&path)?).map_err(codigo)?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        fs::remove_dir(self.ruta(&path)?).map_err(codigo)?;
        Ok(ok(id))
    }

    async fn rename(&mut self, id: u32, oldpath: SftpString, newpath: SftpString) -> Result<Status, Self::Error> {
        let (a, b) = (self.ruta(&oldpath)?, self.ruta(&newpath)?);
        // Como OpenSSH: el renombrado estándar no sobrescribe.
        if b.exists() {
            return Err(StatusCode::Failure);
        }
        fs::rename(a, b).map_err(codigo)?;
        Ok(ok(id))
    }
}

