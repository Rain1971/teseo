//! Configuración persistente: brokers, suscripciones, baldosas del panel e
//! historial de publicaciones. Vive en `~/.config/teseo/mqtt.toml` (modo 0600,
//! porque guarda contraseñas).
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Suscripcion {
    pub filtro: String,
    #[serde(default)]
    pub qos: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Broker {
    pub nombre: String,
    pub host: String,
    pub puerto: u16,
    pub tls: bool,
    pub usuario: String,
    pub clave: String,
    pub client_id: String,
    pub keepalive: u64,
    pub suscripciones: Vec<Suscripcion>,
}

impl Default for Broker {
    fn default() -> Self {
        Broker {
            nombre: "Nuevo broker".into(),
            host: "localhost".into(),
            puerto: 1883,
            tls: false,
            usuario: String::new(),
            clave: String::new(),
            client_id: String::new(),
            keepalive: 30,
            suscripciones: vec![Suscripcion { filtro: "#".into(), qos: 0 }],
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TipoBaldosa {
    #[default]
    Numero,
    Medidor,
    Interruptor,
    Texto,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Baldosa {
    /// Broker al que pertenece (por nombre).
    pub broker: String,
    pub tema: String,
    /// Campo JSON (ruta con puntos); vacío = el payload entero.
    pub campo: String,
    pub titulo: String,
    pub tipo: TipoBaldosa,
    pub unidad: String,
    pub min: f64,
    pub max: f64,
    /// Tema de órdenes para el interruptor (vacío = el mismo tema).
    pub tema_orden: String,
    pub on: String,
    pub off: String,
}

impl Default for Baldosa {
    fn default() -> Self {
        Baldosa {
            broker: String::new(),
            tema: String::new(),
            campo: String::new(),
            titulo: String::new(),
            tipo: TipoBaldosa::Numero,
            unidad: String::new(),
            min: 0.0,
            max: 100.0,
            tema_orden: String::new(),
            on: "ON".into(),
            off: "OFF".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Publicacion {
    pub tema: String,
    pub payload: String,
    pub qos: u8,
    pub retener: bool,
    pub json: bool,
}

impl Default for Publicacion {
    fn default() -> Self {
        Publicacion { tema: String::new(), payload: String::new(), qos: 0, retener: false, json: false }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    /// Último broker usado (por nombre), para reconectar con un clic.
    pub ultimo: String,
    pub brokers: Vec<Broker>,
    pub baldosas: Vec<Baldosa>,
    pub publicaciones: Vec<Publicacion>,
}

pub fn ruta() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("teseo").join("mqtt.toml")
}

impl Config {
    pub fn cargar() -> Config {
        let mut c: Config = std::fs::read_to_string(ruta()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default();
        if c.brokers.is_empty() {
            // Primer arranque: un broker público de pruebas para ver datos en un clic
            c.brokers.push(Broker {
                nombre: "Mosquitto (pruebas)".into(),
                host: "test.mosquitto.org".into(),
                suscripciones: vec![Suscripcion { filtro: "teseo/#".into(), qos: 0 }],
                ..Broker::default()
            });
        }
        c
    }

    pub fn guardar(&self) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let r = ruta();
        if let Some(d) = r.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let txt = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        // Escritura atómica: temporal 0600 y renombrado
        let tmp = r.with_extension("toml.tmp");
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(txt.as_bytes()).map_err(|e| e.to_string())?;
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
        drop(f);
        std::fs::rename(&tmp, &r).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn broker(&self, nombre: &str) -> Option<&Broker> {
        self.brokers.iter().find(|b| b.nombre == nombre)
    }
}
