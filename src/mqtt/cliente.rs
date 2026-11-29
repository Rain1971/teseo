//! Cliente MQTT en su propio hilo (runtime tokio de un solo hilo).
//! Los eventos llegan a GTK en lotes por un `async_channel`, como mucho cada
//! ~25 ms, para no ahogar el hilo de la interfaz aunque el broker escupa miles
//! de mensajes por segundo.
use super::config::{Broker, Suscripcion};
use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS, TlsConfiguration, Transport};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub enum Evento {
    Conectando,
    Conectado,
    /// Error de conexión; el hilo seguirá reintentando.
    Error(String),
    Mensaje(Mensaje),
    Terminado,
}

#[derive(Clone)]
pub struct Mensaje {
    pub tema: String,
    pub payload: Vec<u8>,
    pub qos: u8,
    pub retenido: bool,
    /// Segundos Unix con decimales
    pub t: f64,
    /// Campos numéricos y resumen de una línea, calculados en el hilo MQTT
    pub campos: Vec<(String, f64)>,
    pub resumen: String,
}

pub fn ahora() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn qos(n: u8) -> QoS {
    match n {
        1 => QoS::AtLeastOnce,
        2 => QoS::ExactlyOnce,
        _ => QoS::AtMostOnce,
    }
}

/// Asa de una conexión viva, propiedad del hilo de GTK.
pub struct Conexion {
    cliente: AsyncClient,
    parar: async_channel::Sender<()>,
    subs: Arc<Mutex<Vec<Suscripcion>>>,
}

impl Conexion {
    pub fn publicar(&self, tema: &str, payload: Vec<u8>, q: u8, retener: bool) -> Result<(), String> {
        self.cliente.try_publish(tema, qos(q), retener, payload).map_err(|e| e.to_string())
    }
    pub fn suscribir(&self, s: &Suscripcion) {
        if let Ok(mut v) = self.subs.lock() {
            v.retain(|x| x.filtro != s.filtro);
            v.push(s.clone());
        }
        let _ = self.cliente.try_subscribe(s.filtro.clone(), qos(s.qos));
    }
    pub fn desuscribir(&self, filtro: &str) {
        if let Ok(mut v) = self.subs.lock() {
            v.retain(|x| x.filtro != filtro);
        }
        let _ = self.cliente.try_unsubscribe(filtro.to_string());
    }
    pub fn cerrar(&self) {
        let _ = self.cliente.try_disconnect();
        let _ = self.parar.try_send(());
    }
}

impl Drop for Conexion {
    fn drop(&mut self) {
        self.cerrar();
    }
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    let mut raices = rustls::RootCertStore::empty();
    let certs = rustls_native_certs::load_native_certs();
    for c in certs.certs {
        let _ = raices.add(c);
    }
    if raices.is_empty() {
        return Err("No se encontraron certificados raíz del sistema".into());
    }
    let proveedor = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(proveedor)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(raices)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

fn describir(e: &rumqttc::ConnectionError) -> String {
    use rumqttc::ConnectionError as E;
    match e {
        E::ConnectionRefused(c) => format!("El broker rechazó la conexión ({c:?})"),
        E::Io(io) => match io.kind() {
            std::io::ErrorKind::ConnectionRefused => "Conexión rechazada: ¿está el broker en marcha?".into(),
            std::io::ErrorKind::TimedOut => "Tiempo de espera agotado".into(),
            _ => format!("Error de red: {io}"),
        },
        E::NetworkTimeout => "Tiempo de espera de red agotado".into(),
        E::FlushTimeout => "Tiempo de espera agotado al enviar".into(),
        E::Tls(t) => format!("Error TLS: {t}"),
        other => other.to_string(),
    }
}

/// Lanza la conexión en un hilo nuevo y devuelve el asa y el receptor de lotes.
pub fn conectar(b: &Broker) -> Result<(Conexion, async_channel::Receiver<Vec<Evento>>), String> {
    let id = if b.client_id.trim().is_empty() {
        format!("teseo-{:08x}", (ahora() * 1000.0) as u64 & 0xffff_ffff ^ std::process::id() as u64)
    } else {
        b.client_id.trim().to_string()
    };
    let mut op = MqttOptions::new(id, b.host.trim(), b.puerto);
    op.set_keep_alive(Duration::from_secs(b.keepalive.max(5)));
    op.set_max_packet_size(4 * 1024 * 1024, 1024 * 1024);
    op.set_clean_session(true);
    if !b.usuario.is_empty() {
        op.set_credentials(b.usuario.clone(), b.clave.clone());
    }
    if b.tls {
        op.set_transport(Transport::tls_with_config(TlsConfiguration::Rustls(tls_config()?)));
    }
    let (cliente, mut bucle) = AsyncClient::new(op, 256);
    let (tx, rx) = async_channel::unbounded::<Vec<Evento>>();
    let (parar_tx, parar_rx) = async_channel::bounded::<()>(2);
    let subs = Arc::new(Mutex::new(b.suscripciones.clone()));
    let subs_h = subs.clone();
    let cli_h = cliente.clone();

    std::thread::Builder::new()
        .name("teseo-mqtt".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send_blocking(vec![Evento::Error(e.to_string()), Evento::Terminado]);
                    return;
                }
            };
            rt.block_on(async move {
                let (ltx, mut lrx) = tokio::sync::mpsc::unbounded_channel::<Evento>();
                // Agrupador: junta eventos durante 25 ms y los manda de una vez
                let tx2 = tx.clone();
                let agrupador = tokio::spawn(async move {
                    while let Some(ev) = lrx.recv().await {
                        let mut lote = vec![ev];
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        while let Ok(e) = lrx.try_recv() {
                            lote.push(e);
                        }
                        if tx2.send(lote).await.is_err() {
                            break;
                        }
                    }
                });
                let _ = ltx.send(Evento::Conectando);
                let mut espera = 1u64;
                let sondeo = async {
                    loop {
                        match bucle.poll().await {
                            Ok(Event::Incoming(Packet::ConnAck(_))) => {
                                espera = 1;
                                let _ = ltx.send(Evento::Conectado);
                                let lista = subs_h.lock().map(|v| v.clone()).unwrap_or_default();
                                for s in lista {
                                    let _ = cli_h.subscribe(s.filtro.clone(), qos(s.qos)).await;
                                }
                            }
                            Ok(Event::Incoming(Packet::Publish(p))) => {
                                let (campos, resumen) = super::datos::analizar_rapido(&p.payload);
                                let _ = ltx.send(Evento::Mensaje(Mensaje {
                                    tema: p.topic,
                                    payload: p.payload.to_vec(),
                                    qos: p.qos as u8,
                                    retenido: p.retain,
                                    t: ahora(),
                                    campos,
                                    resumen,
                                }));
                            }
                            Ok(Event::Outgoing(rumqttc::Outgoing::Disconnect)) => {
                                // Cierre pedido por el usuario
                                break;
                            }
                            Ok(_) => {}
                            Err(e) => {
                                let _ = ltx.send(Evento::Error(describir(&e)));
                                // Reintento con espera creciente (1, 2, 4… 15 s)
                                tokio::time::sleep(Duration::from_secs(espera)).await;
                                espera = (espera * 2).min(15);
                                let _ = ltx.send(Evento::Conectando);
                            }
                        }
                    }
                };
                tokio::select! {
                    _ = sondeo => {}
                    _ = parar_rx.recv() => {}
                }
                let _ = ltx.send(Evento::Terminado);
                drop(ltx);
                let _ = agrupador.await;
            });
        })
        .map_err(|e| e.to_string())?;

    Ok((Conexion { cliente, parar: parar_tx, subs }, rx))
}
