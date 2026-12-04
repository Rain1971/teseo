//! Teseo · escáner de red visual.
//!
//! Frontal gráfico de nmap: objetivo y perfil con tarjetas, radar animado
//! mientras se escanea y mapa radial de la red al terminar. Si nmap no está
//! instalado se usa un motor interno en Rust puro (conexiones TCP no
//! bloqueantes, tabla ARP, DNS inverso y captura de banners).
//!
//! API pública: [`vista`] devuelve la vista completa y [`CSS`] su hoja de estilo
//! (todas las clases empiezan por `esc-`).

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{cairo, gdk, gio, glib, graphene, pango};
use serde::Serialize;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::f64::consts::{PI, TAU};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ══ Modelo ═══════════════════════════════════════════════════════════════════

#[derive(Clone, Debug, Default, Serialize)]
pub struct Script {
    pub id: String,
    pub salida: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Puerto {
    pub numero: u16,
    /// `tcp` o `udp`
    pub protocolo: String,
    /// Vocabulario de nmap: `open`, `filtered`, `closed`, `open|filtered`…
    pub estado: String,
    pub servicio: String,
    pub producto: String,
    pub version: String,
    pub extra: String,
    pub scripts: Vec<Script>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Equipo {
    pub ip: String,
    pub mac: String,
    pub fabricante: String,
    pub nombre: String,
    pub so: String,
    /// Precisión de la huella de SO (0 = deducido por heurística)
    pub so_precision: u8,
    pub estado: String,
    pub motivo: String,
    pub latencia_ms: Option<f64>,
    pub puertos: Vec<Puerto>,
    pub saltos: Vec<String>,
    pub scripts: Vec<Script>,
    pub este_equipo: bool,
    pub puerta_enlace: bool,
}

impl Equipo {
    fn abiertos(&self) -> impl Iterator<Item = &Puerto> {
        self.puertos.iter().filter(|p| p.estado == "open")
    }
    fn n_abiertos(&self) -> usize {
        self.abiertos().count()
    }
    fn tiene(&self, n: u16) -> bool {
        self.abiertos().any(|p| p.numero == n)
    }
}

#[derive(Serialize)]
struct Informe<'a> {
    objetivo: &'a str,
    comando: &'a str,
    motor: &'a str,
    inicio: &'a str,
    duracion_s: f64,
    equipos: &'a [Equipo],
}

/// Mensajes del hilo de escaneo hacia la interfaz
enum Evento {
    Fase(String),
    Progreso(f64),
    Equipo(Equipo),
    Puerto(String, Puerto),
    Fin { error: Option<String>, xml: Option<String>, cancelado: bool },
}

#[derive(Default)]
struct Control {
    cancelar: AtomicBool,
    pid: AtomicI32,
}

// ══ Utilidades ═══════════════════════════════════════════════════════════════

type C = (f64, f64, f64);
const LAVANDA: C = (0.706, 0.745, 0.996);
const MALVA: C = (0.796, 0.651, 0.969);
const AZUL: C = (0.537, 0.706, 0.980);
const CIELO: C = (0.537, 0.863, 0.922);
const TURQUESA: C = (0.580, 0.886, 0.835);
const VERDE: C = (0.651, 0.890, 0.631);
const AMARILLO: C = (0.976, 0.886, 0.686);
const MELOCOTON: C = (0.980, 0.702, 0.529);
const ROJO: C = (0.953, 0.545, 0.659);
const ROSA: C = (0.961, 0.761, 0.906);
const TEXTO: C = (0.902, 0.890, 0.961);
const GRIS: C = (0.66, 0.64, 0.76);
const OSCURO: C = (0.118, 0.106, 0.180);

const FUENTE: &str = "JetBrains Mono";
const FUENTE_ICONOS: &str = "MesloLGS NF";

fn ahora() -> f64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f64()
}
fn ease_out_back(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let (c1, c3) = (1.70158, 2.70158);
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}
fn ease_out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}
fn esc(s: &str) -> String {
    glib::markup_escape_text(s).to_string()
}
fn dec(v: f64, n: usize) -> String {
    format!("{v:.n$}").replace('.', ",")
}
fn fmt_dur(s: f64) -> String {
    if s < 60.0 {
        format!("{} s", dec(s, 1))
    } else {
        let t = s as u64;
        format!("{} min {:02} s", t / 60, t % 60)
    }
}
fn ip_num(s: &str) -> u32 {
    s.parse::<Ipv4Addr>().map(u32::from).unwrap_or(u32::MAX)
}
fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}
fn es_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}
/// Lanza un programa sin bloquear y recoge el proceso al terminar
fn lanzar_programa(prog: &str, args: &[&str]) -> bool {
    match Command::new(prog).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(mut h) => {
            std::thread::spawn(move || {
                let _ = h.wait();
            });
            true
        }
        Err(_) => false,
    }
}

fn servicio_de(p: u16) -> &'static str {
    match p {
        20 | 21 => "ftp",
        22 => "ssh",
        23 => "telnet",
        25 => "smtp",
        53 => "domain",
        67 | 68 => "dhcp",
        69 => "tftp",
        80 | 81 | 8000 | 8008 | 8080 | 8081 | 8888 => "http",
        88 => "kerberos",
        110 => "pop3",
        111 => "rpcbind",
        119 => "nntp",
        123 => "ntp",
        135 => "msrpc",
        137..=139 => "netbios-ssn",
        143 => "imap",
        161 => "snmp",
        179 => "bgp",
        389 => "ldap",
        443 | 8443 => "https",
        445 => "microsoft-ds",
        465 => "smtps",
        515 => "printer",
        548 => "afp",
        554 => "rtsp",
        587 => "submission",
        631 => "ipp",
        636 => "ldaps",
        873 => "rsync",
        993 => "imaps",
        995 => "pop3s",
        1080 => "socks",
        1194 => "openvpn",
        1433 => "ms-sql-s",
        1521 => "oracle",
        1723 => "pptp",
        1883 => "mqtt",
        1900 => "upnp",
        2049 => "nfs",
        2375 | 2376 => "docker",
        3000 => "ppp",
        3128 => "squid-http",
        3306 => "mysql",
        3389 => "ms-wbt-server",
        5000 => "upnp",
        5060 => "sip",
        5353 => "mdns",
        5432 => "postgresql",
        5900..=5903 => "vnc",
        6379 => "redis",
        6443 => "kubernetes",
        7000 => "afs3-fileserver",
        8006 => "proxmox",
        8009 => "ajp13",
        8123 => "home-assistant",
        9000 => "cslistener",
        9090 => "zeus-admin",
        9100 => "jetdirect",
        9200 => "elasticsearch",
        10000 => "webmin",
        11211 => "memcache",
        27017 => "mongodb",
        32400 => "plex",
        62078 => "iphone-sync",
        _ => "",
    }
}

/// Esquema web de un puerto, si lo es
fn esquema_web(p: &Puerto) -> Option<&'static str> {
    let s = p.servicio.to_lowercase();
    if p.estado != "open" {
        return None;
    }
    if s.contains("https") || s.contains("ssl/http") || matches!(p.numero, 443 | 8443) {
        Some("https")
    } else if s.contains("http") || matches!(p.numero, 80 | 81 | 8000 | 8008 | 8080 | 8081 | 8888) {
        Some("http")
    } else {
        None
    }
}

/// Color de un puerto según la familia del servicio
fn color_puerto(p: &Puerto) -> C {
    let s = p.servicio.to_lowercase();
    if esquema_web(p).is_some() {
        AZUL
    } else if matches!(p.numero, 22 | 23 | 3389 | 5900..=5903) || s.contains("ssh") || s.contains("vnc") || s.contains("telnet") {
        MALVA
    } else if matches!(p.numero, 21 | 139 | 445 | 548 | 2049 | 873) || s.contains("ftp") || s.contains("smb") || s.contains("netbios") {
        MELOCOTON
    } else if matches!(p.numero, 1433 | 1521 | 3306 | 5432 | 6379 | 9200 | 11211 | 27017) {
        AMARILLO
    } else if matches!(p.numero, 53 | 67 | 68 | 123 | 161 | 1900 | 5353) {
        TURQUESA
    } else {
        VERDE
    }
}

// ── Tipo de equipo ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Tipo {
    Escaner,
    Puerta,
    Windows,
    Linux,
    Apple,
    Movil,
    Impresora,
    Nas,
    Camara,
    Red,
    Desconocido,
}

fn tipo_de(e: &Equipo) -> Tipo {
    if e.este_equipo {
        return Tipo::Escaner;
    }
    if e.puerta_enlace {
        return Tipo::Puerta;
    }
    let so = e.so.to_lowercase();
    let fab = e.fabricante.to_lowercase();
    let banners: String = e.puertos.iter().map(|p| format!("{} {} {} ", p.producto, p.version, p.extra)).collect::<String>().to_lowercase();
    let hay = |l: &[&str], t: &str| l.iter().any(|x| t.contains(x));
    if so.contains("windows") || e.tiene(3389) || e.tiene(135) || banners.contains("microsoft") {
        Tipo::Windows
    } else if hay(&["ios", "mac os", "macos", "apple"], &so) || fab.contains("apple") || e.tiene(62078) {
        Tipo::Apple
    } else if e.tiene(9100) || e.tiene(631) || e.tiene(515) || hay(&["hewlett", "epson", "canon", "brother", "lexmark", "xerox", "kyocera", "ricoh"], &fab) {
        Tipo::Impresora
    } else if hay(&["synology", "qnap", "western digital", "asustor", "buffalo"], &fab) || so.contains("dsm") {
        Tipo::Nas
    } else if e.tiene(554) || hay(&["hikvision", "dahua", "axis comm", "reolink", "ezviz"], &fab) {
        Tipo::Camara
    } else if so.contains("android") || hay(&["samsung", "xiaomi", "oneplus", "oppo", "vivo mobile", "motorola mob", "realme", "google"], &fab) {
        Tipo::Movil
    } else if hay(&["linux", "unix", "bsd", "ubuntu", "debian"], &so) || hay(&["ubuntu", "debian", "raspbian", "openssh", "nginx", "apache"], &banners) || fab.contains("raspberry") {
        Tipo::Linux
    } else if hay(&["cisco", "tp-link", "tp link", "ubiquiti", "mikrotik", "routerboard", "netgear", "juniper", "aruba", "zyxel", "d-link", "avm", "huawei", "sagemcom", "zte", "arcadyan", "technicolor", "fortinet"], &fab) {
        Tipo::Red
    } else {
        Tipo::Desconocido
    }
}
fn color_tipo(t: Tipo) -> C {
    match t {
        Tipo::Escaner => MALVA,
        Tipo::Puerta => MELOCOTON,
        Tipo::Windows => AZUL,
        Tipo::Linux => AMARILLO,
        Tipo::Apple => LAVANDA,
        Tipo::Movil => ROSA,
        Tipo::Impresora => CIELO,
        Tipo::Nas => TURQUESA,
        Tipo::Camara => ROJO,
        Tipo::Red => VERDE,
        Tipo::Desconocido => GRIS,
    }
}
fn clase_tipo(t: Tipo) -> &'static str {
    match t {
        Tipo::Escaner => "esc-k-malva",
        Tipo::Puerta => "esc-k-melocoton",
        Tipo::Windows => "esc-k-azul",
        Tipo::Linux => "esc-k-amarillo",
        Tipo::Apple => "esc-k-lavanda",
        Tipo::Movil => "esc-k-rosa",
        Tipo::Impresora => "esc-k-cielo",
        Tipo::Nas => "esc-k-turquesa",
        Tipo::Camara => "esc-k-rojo",
        Tipo::Red => "esc-k-verde",
        Tipo::Desconocido => "esc-k-gris",
    }
}
fn glifo_tipo(t: Tipo) -> &'static str {
    match t {
        Tipo::Escaner => "\u{f108}",
        Tipo::Puerta => "\u{f0e8}",
        Tipo::Windows => "\u{f17a}",
        Tipo::Linux => "\u{f17c}",
        Tipo::Apple => "\u{f179}",
        Tipo::Movil => "\u{f10b}",
        Tipo::Impresora => "\u{f02f}",
        Tipo::Nas => "\u{f1c0}",
        Tipo::Camara => "\u{f03d}",
        Tipo::Red => "\u{f1eb}",
        Tipo::Desconocido => "\u{f2db}",
    }
}
fn nombre_tipo(t: Tipo) -> &'static str {
    match t {
        Tipo::Escaner => "Este equipo",
        Tipo::Puerta => "Puerta de enlace",
        Tipo::Windows => "Windows",
        Tipo::Linux => "Linux / Unix",
        Tipo::Apple => "Apple",
        Tipo::Movil => "Móvil",
        Tipo::Impresora => "Impresora",
        Tipo::Nas => "NAS",
        Tipo::Camara => "Cámara",
        Tipo::Red => "Equipo de red",
        Tipo::Desconocido => "Desconocido",
    }
}

/// SO deducido por heurística cuando no hay huella real
fn deducir_so(e: &Equipo) -> String {
    let b: String = e.puertos.iter().map(|p| format!("{} {} {} ", p.producto, p.version, p.extra)).collect::<String>().to_lowercase();
    let fab = e.fabricante.to_lowercase();
    for (clave, so) in [("ubuntu", "Linux (Ubuntu)"), ("debian", "Linux (Debian)"), ("raspbian", "Linux (Raspberry Pi OS)"), ("freebsd", "FreeBSD"), ("openbsd", "OpenBSD"), ("windows", "Windows"), ("microsoft", "Windows")] {
        if b.contains(clave) {
            return so.into();
        }
    }
    if e.tiene(3389) || e.tiene(135) {
        "Windows".into()
    } else if e.tiene(62078) {
        "iOS / iPadOS".into()
    } else if fab.contains("apple") && (e.tiene(548) || e.tiene(7000) || e.tiene(22)) {
        "macOS".into()
    } else if fab.contains("raspberry") {
        "Linux (Raspberry Pi)".into()
    } else if fab.contains("synology") {
        "Synology DSM (Linux)".into()
    } else if e.tiene(22) {
        "Linux / Unix".into()
    } else {
        String::new()
    }
}

// ══ Entorno: redes locales ═══════════════════════════════════════════════════

#[derive(Clone, Default, Debug)]
struct Entorno {
    /// (CIDR, interfaz)
    redes: Vec<(String, String)>,
    /// (IP, MAC, interfaz)
    locales: Vec<(Ipv4Addr, String, String)>,
    puerta: Option<(Ipv4Addr, String)>,
    equipo: String,
}

impl Entorno {
    fn local(&self, ip: &str) -> Option<&(Ipv4Addr, String, String)> {
        let ip = ip.parse::<Ipv4Addr>().ok()?;
        self.locales.iter().find(|l| l.0 == ip)
    }
    fn es_puerta(&self, ip: &str) -> bool {
        self.puerta.as_ref().is_some_and(|p| p.0.to_string() == ip)
    }
}

fn ip_json(args: &[&str]) -> serde_json::Value {
    Command::new("ip")
        .args(args)
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or(serde_json::Value::Null)
}

fn detectar_entorno() -> Entorno {
    let mut ent = Entorno { equipo: glib::host_name().to_string(), ..Default::default() };
    if let Some(ifs) = ip_json(&["-j", "addr"]).as_array() {
        for i in ifs {
            let nombre = i["ifname"].as_str().unwrap_or("").to_string();
            let flags: Vec<&str> = i["flags"].as_array().map(|f| f.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
            if flags.contains(&"LOOPBACK") || !flags.contains(&"UP") || !flags.contains(&"LOWER_UP") {
                continue;
            }
            let mac = i["address"].as_str().unwrap_or("").to_uppercase();
            for a in i["addr_info"].as_array().into_iter().flatten() {
                if a["family"].as_str() != Some("inet") {
                    continue;
                }
                let (Some(ip), Some(pref)) = (a["local"].as_str().and_then(|s| s.parse::<Ipv4Addr>().ok()), a["prefixlen"].as_u64()) else { continue };
                ent.locales.push((ip, mac.clone(), nombre.clone()));
                if (16..=30).contains(&pref) {
                    let masc = if pref == 0 { 0 } else { u32::MAX << (32 - pref) };
                    let red = Ipv4Addr::from(u32::from(ip) & masc);
                    let cidr = format!("{red}/{pref}");
                    if !ent.redes.iter().any(|r| r.0 == cidr) {
                        ent.redes.push((cidr, nombre.clone()));
                    }
                }
            }
        }
    }
    if let Some(rs) = ip_json(&["-j", "route"]).as_array() {
        for r in rs {
            if r["dst"].as_str() == Some("default") {
                if let Some(g) = r["gateway"].as_str().and_then(|s| s.parse().ok()) {
                    ent.puerta = Some((g, r["dev"].as_str().unwrap_or("").into()));
                    break;
                }
            }
        }
    }
    ent
}

fn hay_nmap() -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join("nmap").is_file()))
        .unwrap_or(false)
}

// ══ Perfiles y opciones ══════════════════════════════════════════════════════

struct Perfil {
    icono: &'static str,
    color: &'static str,
    nombre: &'static str,
    desc: &'static str,
    args: &'static [&'static str],
    root: bool,
    interno: bool,
}

const PERFILES: [Perfil; 9] = [
    Perfil { icono: "\u{f0e8}", color: "esc-c-verde", nombre: "Descubrir equipos", desc: "Barrido rápido: quién está conectado", args: &["-sn"], root: false, interno: true },
    Perfil { icono: "\u{f0e7}", color: "esc-c-amarillo", nombre: "Rápido", desc: "Los 100 puertos más habituales", args: &["--top-ports", "100"], root: false, interno: true },
    Perfil { icono: "\u{f0e4}", color: "esc-c-azul", nombre: "Completo", desc: "Top 1000 puertos y versiones", args: &["--top-ports", "1000", "-sV"], root: false, interno: true },
    Perfil { icono: "\u{f00a}", color: "esc-c-cielo", nombre: "Todos los puertos", desc: "Los 65 535 puertos TCP", args: &["-p-"], root: false, interno: true },
    Perfil { icono: "\u{f085}", color: "esc-c-turquesa", nombre: "Servicios y versiones", desc: "Identifica programa y versión a fondo", args: &["-sV", "--version-all"], root: false, interno: false },
    Perfil { icono: "\u{f2db}", color: "esc-c-lavanda", nombre: "Sistema operativo", desc: "Huella TCP/IP del sistema", args: &["-O", "--osscan-guess"], root: true, interno: false },
    Perfil { icono: "\u{f21b}", color: "esc-c-malva", nombre: "Sigiloso SYN", desc: "Medio saludo TCP, deja menos rastro", args: &["-sS"], root: true, interno: false },
    Perfil { icono: "\u{f188}", color: "esc-c-rojo", nombre: "Vulnerabilidades", desc: "Scripts NSE de la categoría vuln", args: &["-sV", "--script", "vuln"], root: false, interno: false },
    Perfil { icono: "\u{f0ec}", color: "esc-c-melocoton", nombre: "UDP habitual", desc: "Los 50 puertos UDP más comunes", args: &["-sU", "--top-ports", "50"], root: true, interno: false },
];

const TIEMPOS: [(&str, &str); 6] = [("T0", "Paranoico"), ("T1", "Sigiloso"), ("T2", "Educado"), ("T3", "Normal"), ("T4", "Agresivo"), ("T5", "Demente")];

#[derive(Clone, Debug)]
struct Opciones {
    perfil: usize,
    tiempo: u8,
    sin_ping: bool,
    versiones: bool,
    so: bool,
    traza: bool,
    puertos: String,
    scripts: String,
    objetivo: String,
}

fn quitar(a: &mut Vec<String>, op: &str, valores: usize) {
    while let Some(i) = a.iter().position(|x| x == op) {
        a.drain(i..(i + 1 + valores).min(a.len()));
    }
}

/// Argumentos de nmap (sin la salida XML) y si hacen falta privilegios
fn argumentos(o: &Opciones) -> (Vec<String>, bool) {
    let p = &PERFILES[o.perfil];
    let mut a: Vec<String> = p.args.iter().map(|s| s.to_string()).collect();
    let mut root = p.root;
    let puertos = o.puertos.replace(' ', "");
    if !puertos.is_empty() {
        // Los puertos indicados a mano sustituyen a los del perfil
        quitar(&mut a, "-sn", 0);
        quitar(&mut a, "-p-", 0);
        quitar(&mut a, "-F", 0);
        quitar(&mut a, "--top-ports", 1);
        a.push("-p".into());
        a.push(puertos);
    }
    let solo_ping = a.iter().any(|x| x == "-sn");
    a.push(format!("-T{}", o.tiempo));
    if o.sin_ping && !a.iter().any(|x| x == "-Pn") {
        a.push("-Pn".into());
    }
    if !solo_ping {
        if o.versiones && !a.iter().any(|x| x == "-sV") {
            a.push("-sV".into());
        }
        if o.so && !a.iter().any(|x| x == "-O") {
            a.push("-O".into());
            root = true;
        }
        let sc = o.scripts.replace(' ', "");
        if !sc.is_empty() {
            if let Some(i) = a.iter().position(|x| x == "--script") {
                a[i + 1] = format!("{},{sc}", a[i + 1]);
            } else {
                a.push("--script".into());
                a.push(sc);
            }
        }
    }
    if o.traza {
        a.push("--traceroute".into());
    }
    a.extend(o.objetivo.split_whitespace().map(String::from));
    (a, root)
}

fn citar(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:,=+@%".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn linea_comando(o: &Opciones) -> String {
    let (a, root) = argumentos(o);
    let mut s = String::from(if root && !es_root() { "pkexec nmap" } else { "nmap" });
    for x in &a {
        s.push(' ');
        s.push_str(&citar(x));
    }
    s
}

// ══ Motor nmap ═══════════════════════════════════════════════════════════════

fn atributo(linea: &str, nombre: &str) -> Option<String> {
    let clave = format!(" {nombre}=\"");
    let i = linea.find(&clave)? + clave.len();
    let f = linea[i..].find('"')?;
    Some(linea[i..i + f].to_string())
}

fn traducir_tarea(t: &str) -> String {
    let l = t.to_lowercase();
    let s = if l.contains("arp ping") {
        "Barrido ARP"
    } else if l.contains("ping scan") {
        "Descubriendo equipos"
    } else if l.contains("dns resolution") {
        "Resolviendo nombres"
    } else if l.contains("syn stealth") {
        "Escaneo SYN"
    } else if l.contains("connect scan") {
        "Escaneo de puertos"
    } else if l.contains("udp scan") {
        "Escaneo UDP"
    } else if l.contains("service scan") {
        "Detectando servicios"
    } else if l.contains("nse") || l.contains("script") {
        "Ejecutando scripts NSE"
    } else if l.contains("traceroute") {
        "Trazando rutas"
    } else if l.contains("os") {
        "Huella del sistema operativo"
    } else {
        return t.to_string();
    };
    s.to_string()
}

fn scripts_xml(n: roxmltree::Node) -> Vec<Script> {
    n.children()
        .filter(|c| c.has_tag_name("script"))
        .map(|c| Script { id: c.attribute("id").unwrap_or("").into(), salida: c.attribute("output").unwrap_or("").trim().into() })
        .collect()
}

/// Convierte un nodo `<host>` o `<hosthint>` de nmap en un equipo
fn equipo_xml(n: roxmltree::Node) -> Option<Equipo> {
    let mut e = Equipo::default();
    for c in n.children().filter(|c| c.is_element()) {
        match c.tag_name().name() {
            "status" => {
                e.estado = c.attribute("state").unwrap_or("").into();
                e.motivo = c.attribute("reason").unwrap_or("").into();
            }
            "address" => match c.attribute("addrtype") {
                Some("mac") => {
                    e.mac = c.attribute("addr").unwrap_or("").to_uppercase();
                    e.fabricante = c.attribute("vendor").unwrap_or("").into();
                }
                _ => e.ip = c.attribute("addr").unwrap_or("").into(),
            },
            "hostnames" => {
                if let Some(h) = c.children().find(|h| h.has_tag_name("hostname")) {
                    e.nombre = h.attribute("name").unwrap_or("").into();
                }
            }
            "ports" => {
                for p in c.children().filter(|p| p.has_tag_name("port")) {
                    let mut q = Puerto {
                        numero: p.attribute("portid").and_then(|x| x.parse().ok()).unwrap_or(0),
                        protocolo: p.attribute("protocol").unwrap_or("tcp").into(),
                        ..Default::default()
                    };
                    for d in p.children().filter(|d| d.is_element()) {
                        match d.tag_name().name() {
                            "state" => q.estado = d.attribute("state").unwrap_or("").into(),
                            "service" => {
                                q.servicio = d.attribute("name").unwrap_or("").into();
                                if d.attribute("tunnel") == Some("ssl") && q.servicio == "http" {
                                    q.servicio = "https".into();
                                }
                                q.producto = d.attribute("product").unwrap_or("").into();
                                q.version = d.attribute("version").unwrap_or("").into();
                                q.extra = d.attribute("extrainfo").unwrap_or("").into();
                            }
                            "script" => q.scripts.push(Script { id: d.attribute("id").unwrap_or("").into(), salida: d.attribute("output").unwrap_or("").trim().into() }),
                            _ => {}
                        }
                    }
                    e.puertos.push(q);
                }
            }
            "os" => {
                if let Some(m) = c.children().find(|m| m.has_tag_name("osmatch")) {
                    e.so = m.attribute("name").unwrap_or("").into();
                    e.so_precision = m.attribute("accuracy").and_then(|x| x.parse().ok()).unwrap_or(0);
                }
            }
            "times" => e.latencia_ms = c.attribute("srtt").and_then(|x| x.parse::<f64>().ok()).map(|x| x / 1000.0),
            "trace" => {
                e.saltos = c
                    .children()
                    .filter(|h| h.has_tag_name("hop"))
                    .map(|h| match h.attribute("host") {
                        Some(n) => format!("{} ({n})", h.attribute("ipaddr").unwrap_or("")),
                        None => h.attribute("ipaddr").unwrap_or("").to_string(),
                    })
                    .collect()
            }
            "hostscript" => e.scripts = scripts_xml(c),
            _ => {}
        }
    }
    (!e.ip.is_empty()).then_some(e)
}

fn motor_nmap(args: Vec<String>, root: bool, tx: async_channel::Sender<Evento>, ctl: Arc<Control>) {
    let con_pkexec = root && !es_root();
    let mut cmd = if con_pkexec {
        let mut c = Command::new("pkexec");
        c.arg("nmap");
        c
    } else {
        Command::new("nmap")
    };
    cmd.args(&args).args(["-oX", "-", "--stats-every", "1s"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut hijo = match cmd.spawn() {
        Ok(h) => h,
        Err(e) => {
            let _ = tx.send_blocking(Evento::Fin { error: Some(format!("No se pudo lanzar nmap: {e}")), xml: None, cancelado: false });
            return;
        }
    };
    ctl.pid.store(hijo.id() as i32, Ordering::SeqCst);
    let err = hijo.stderr.take();
    let hilo_err = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = err {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let _ = tx.send_blocking(Evento::Fase(if con_pkexec { "Esperando autorización…".into() } else { "Iniciando nmap…".into() }));
    let mut xml = String::new();
    let mut bloque: Option<String> = None;
    if let Some(salida) = hijo.stdout.take() {
        // Al salir del bucle se cierra la tubería: si nmap corre como root y no se
        // le puede enviar señal, muere por SIGPIPE en su siguiente informe (cada 1 s)
        for linea in BufReader::new(salida).lines() {
            if ctl.cancelar.load(Ordering::SeqCst) {
                break;
            }
            let Ok(l) = linea else { break };
            xml.push_str(&l);
            xml.push('\n');
            let t = l.trim_start();
            if t.starts_with("<taskprogress") {
                if let Some(p) = atributo(t, "percent").and_then(|p| p.parse::<f64>().ok()) {
                    let _ = tx.send_blocking(Evento::Progreso(p));
                }
                if let Some(task) = atributo(t, "task") {
                    let _ = tx.send_blocking(Evento::Fase(traducir_tarea(&task)));
                }
            } else if t.starts_with("<taskbegin") {
                if let Some(task) = atributo(t, "task") {
                    let _ = tx.send_blocking(Evento::Fase(traducir_tarea(&task)));
                }
            }
            if t.starts_with("<host ") || t.starts_with("<host>") || t.starts_with("<hosthint>") {
                bloque = Some(String::new());
            }
            if let Some(b) = bloque.as_mut() {
                b.push_str(&l);
                b.push('\n');
                if t.starts_with("</host>") || t.starts_with("</hosthint>") {
                    let b = bloque.take().unwrap_or_default();
                    if let Ok(d) = roxmltree::Document::parse(&b) {
                        if let Some(e) = equipo_xml(d.root_element()) {
                            let _ = tx.send_blocking(Evento::Equipo(e));
                        }
                    }
                }
            }
        }
    }
    let cancelado = ctl.cancelar.load(Ordering::SeqCst);
    if cancelado {
        unsafe {
            libc::kill(hijo.id() as i32, libc::SIGTERM);
        }
    }
    let estado = hijo.wait();
    let errtxt = hilo_err.join().unwrap_or_default();
    ctl.pid.store(0, Ordering::SeqCst);
    if cancelado {
        let _ = tx.send_blocking(Evento::Fin { error: None, xml: None, cancelado: true });
        return;
    }
    let opciones = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let fin = match roxmltree::Document::parse_with_options(&xml, opciones) {
        Ok(d) => {
            for h in d.descendants().filter(|n| n.has_tag_name("host")) {
                if let Some(e) = equipo_xml(h) {
                    let _ = tx.send_blocking(Evento::Equipo(e));
                }
            }
            Evento::Fin { error: None, xml: Some(xml.clone()), cancelado: false }
        }
        Err(_) => {
            let codigo = estado.ok().and_then(|s| s.code()).unwrap_or(-1);
            let msg = if con_pkexec && (codigo == 126 || codigo == 127) {
                "Autorización cancelada: este perfil necesita privilegios de administrador".to_string()
            } else if errtxt.trim().is_empty() {
                format!("nmap terminó sin resultados (código {codigo})")
            } else {
                errtxt.trim().lines().take(4).collect::<Vec<_>>().join("\n")
            };
            Evento::Fin { error: Some(msg), xml: None, cancelado: false }
        }
    };
    let _ = tx.send_blocking(fin);
}

// ══ Motor interno ════════════════════════════════════════════════════════════

const TOP100: [u16; 100] = [
    7, 9, 13, 21, 22, 23, 25, 26, 37, 53, 79, 80, 81, 88, 106, 110, 111, 113, 119, 135, 139, 143, 144, 179, 199, 389, 427, 443, 444, 445, 465, 513, 514, 515, 543, 544, 548, 554, 587, 631,
    646, 873, 990, 993, 995, 1025, 1026, 1027, 1028, 1029, 1110, 1433, 1720, 1723, 1755, 1900, 2000, 2001, 2049, 2121, 2717, 3000, 3128, 3306, 3389, 3986, 4899, 5000, 5009, 5051, 5060,
    5101, 5190, 5357, 5432, 5631, 5666, 5800, 5900, 6000, 6001, 6646, 7070, 8000, 8008, 8009, 8080, 8081, 8443, 8888, 9100, 9999, 10000, 32768, 49152, 49153, 49154, 49155, 49156, 49157,
];
const EXTRA1000: [u16; 96] = [
    1080, 1194, 1521, 1883, 2082, 2083, 2086, 2087, 2181, 2222, 2375, 2376, 3001, 3268, 3690, 4000, 4443, 4444, 4567, 4711, 4848, 5001, 5050, 5222, 5353, 5555, 5601, 5672, 5901, 5902, 5903,
    5984, 6379, 6443, 6667, 7000, 7001, 7443, 7777, 8001, 8002, 8003, 8004, 8005, 8006, 8007, 8010, 8082, 8083, 8084, 8085, 8086, 8087, 8088, 8089, 8090, 8123, 8181, 8200, 8291, 8333,
    8500, 8834, 8880, 9000, 9001, 9042, 9080, 9090, 9091, 9200, 9300, 9418, 9443, 10250, 11211, 15672, 16992, 17500, 18080, 20000, 25565, 27017, 28017, 32400, 32469, 50000, 50070,
    51413, 55443, 60000, 62078, 1234, 1241, 1311, 1900,
];
/// Puertos con los que se decide si un equipo está vivo
const DESCUBRIR: [u16; 8] = [80, 443, 22, 445, 139, 53, 8080, 62078];
const ESPERA_MS: [u64; 6] = [2500, 1500, 1000, 700, 400, 250];
const HILOS: [usize; 6] = [2, 4, 8, 32, 64, 96];
const LOTE: usize = 8;

struct PlanInterno {
    hosts: Vec<(Ipv4Addr, Option<String>)>,
    puertos: Vec<u16>,
    descubrir: bool,
    espera: Duration,
    hilos: usize,
    banners: bool,
    todos_estados: bool,
}

fn expandir_objetivos(s: &str) -> Result<Vec<(Ipv4Addr, Option<String>)>, String> {
    let mut v = vec![];
    let mut vistos = HashSet::new();
    let mut meter = |ip: Ipv4Addr, n: Option<String>, v: &mut Vec<(Ipv4Addr, Option<String>)>| {
        if vistos.insert(ip) {
            v.push((ip, n));
        }
    };
    for t in s.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()) {
        if let Some((base, pref)) = t.split_once('/') {
            let base: Ipv4Addr = base.parse().map_err(|_| format!("Dirección no válida: {t}"))?;
            let pref: u32 = pref.parse().ok().filter(|p| *p <= 32).ok_or(format!("Máscara no válida: {t}"))?;
            if pref < 16 {
                return Err(format!("{t} es demasiado grande para el motor interno (máximo /16)"));
            }
            let masc = if pref == 0 { 0 } else { u32::MAX << (32 - pref) };
            let red = u32::from(base) & masc;
            let ultimo = red | !masc;
            let (ini, fin) = if pref >= 31 { (red, ultimo) } else { (red + 1, ultimo - 1) };
            for n in ini..=fin {
                meter(Ipv4Addr::from(n), None, &mut v);
            }
        } else if let Some((a, b)) = t.split_once('-') {
            let a: Ipv4Addr = a.parse().map_err(|_| format!("Rango no válido: {t}"))?;
            let fin: u32 = if let Ok(ip) = b.parse::<Ipv4Addr>() {
                u32::from(ip)
            } else {
                let o: u8 = b.parse().map_err(|_| format!("Rango no válido: {t}"))?;
                (u32::from(a) & 0xFFFF_FF00) | o as u32
            };
            let ini = u32::from(a);
            if fin < ini || fin - ini > 65536 {
                return Err(format!("Rango no válido: {t}"));
            }
            for n in ini..=fin {
                meter(Ipv4Addr::from(n), None, &mut v);
            }
        } else if let Ok(ip) = t.parse::<Ipv4Addr>() {
            meter(ip, None, &mut v);
        } else {
            let ip = (t, 0u16)
                .to_socket_addrs()
                .ok()
                .and_then(|mut it| it.find_map(|a| match a {
                    SocketAddr::V4(a) => Some(*a.ip()),
                    _ => None,
                }))
                .ok_or(format!("No se pudo resolver «{t}»"))?;
            meter(ip, Some(t.to_string()), &mut v);
        }
    }
    if v.is_empty() {
        return Err("Indica un objetivo: IP, nombre, rango o red".into());
    }
    if v.len() > 65536 {
        return Err("Demasiados equipos para el motor interno".into());
    }
    Ok(v)
}

fn lista_puertos(s: &str) -> Result<Vec<u16>, String> {
    let mut v = vec![];
    for t in s.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let t = t.trim_start_matches("T:");
        if let Some((a, b)) = t.split_once('-') {
            let a: u16 = if a.is_empty() { 1 } else { a.parse().map_err(|_| format!("Puerto no válido: {t}"))? };
            let b: u16 = if b.is_empty() { 65535 } else { b.parse().map_err(|_| format!("Puerto no válido: {t}"))? };
            if a == 0 || b < a {
                return Err(format!("Rango de puertos no válido: {t}"));
            }
            v.extend(a..=b);
        } else {
            let p: u16 = t.parse().ok().filter(|p| *p > 0).ok_or(format!("Puerto no válido: {t}"))?;
            v.push(p);
        }
    }
    v.sort_unstable();
    v.dedup();
    Ok(v)
}

fn plan_interno(o: &Opciones) -> Result<PlanInterno, String> {
    let hosts = expandir_objetivos(&o.objetivo)?;
    let mut puertos: Vec<u16> = if !o.puertos.trim().is_empty() {
        lista_puertos(&o.puertos)?
    } else {
        match o.perfil {
            0 => vec![],
            1 => TOP100.to_vec(),
            2 => TOP100.iter().copied().chain(1..=1024).chain(EXTRA1000).collect(),
            _ => (1..=65535).collect(),
        }
    };
    if o.perfil != 2 || !o.puertos.trim().is_empty() {
        puertos.dedup();
    } else {
        // Orden de frecuencia: los habituales primero, sin repetidos
        let mut vistos = HashSet::new();
        puertos.retain(|p| vistos.insert(*p));
    }
    let t = o.tiempo.min(5) as usize;
    Ok(PlanInterno {
        todos_estados: puertos.len() <= 30 && hosts.len() <= 16,
        hosts,
        puertos,
        descubrir: !o.sin_ping,
        espera: Duration::from_millis(ESPERA_MS[t]),
        hilos: HILOS[t],
        banners: o.perfil == 2 || o.versiones,
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sonda {
    Abierto(f64),
    Cerrado(f64),
    Filtrado,
    Inalcanzable,
}

fn dir_v4(ip: Ipv4Addr, puerto: u16) -> libc::sockaddr_in {
    libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: puerto.to_be(),
        sin_addr: libc::in_addr { s_addr: u32::from(ip).to_be() },
        sin_zero: [0; 8],
    }
}

fn clasificar(e: i32, t: f64) -> Sonda {
    match e {
        libc::ECONNREFUSED => Sonda::Cerrado(t),
        libc::EHOSTUNREACH | libc::ENETUNREACH | libc::EHOSTDOWN => Sonda::Inalcanzable,
        _ => Sonda::Filtrado,
    }
}

fn cerrar_socket(fd: i32, abierto: bool) {
    unsafe {
        if abierto {
            // Cierre con RST: no deja conexiones en TIME_WAIT
            let l = libc::linger { l_onoff: 1, l_linger: 0 };
            libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_LINGER, &l as *const _ as *const libc::c_void, std::mem::size_of::<libc::linger>() as libc::socklen_t);
        }
        libc::close(fd);
    }
}

/// Conexión TCP no bloqueante a varios puertos a la vez, con un único plazo
fn sondear(ip: Ipv4Addr, puertos: &[u16], espera: Duration) -> Vec<Sonda> {
    let t0 = Instant::now();
    let ms = |t0: Instant| t0.elapsed().as_secs_f64() * 1000.0;
    let mut res = vec![Sonda::Filtrado; puertos.len()];
    let mut fds: Vec<libc::pollfd> = vec![];
    let mut idx: Vec<usize> = vec![];
    for (i, &p) in puertos.iter().enumerate() {
        unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0);
            if fd < 0 {
                continue;
            }
            let d = dir_v4(ip, p);
            let r = libc::connect(fd, &d as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t);
            if r == 0 {
                res[i] = Sonda::Abierto(ms(t0));
                cerrar_socket(fd, true);
                continue;
            }
            let e = errno();
            if e == libc::EINPROGRESS {
                fds.push(libc::pollfd { fd, events: libc::POLLOUT, revents: 0 });
                idx.push(i);
            } else {
                res[i] = clasificar(e, ms(t0));
                libc::close(fd);
            }
        }
    }
    let limite = t0 + espera;
    while !fds.is_empty() {
        let hoy = Instant::now();
        if hoy >= limite {
            break;
        }
        let resto = (limite - hoy).as_millis().max(1) as i32;
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, resto) };
        if n < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            break;
        }
        if n == 0 {
            break;
        }
        let mut k = 0;
        while k < fds.len() {
            if fds[k].revents != 0 {
                let fd = fds[k].fd;
                let mut e: i32 = 0;
                let mut l = std::mem::size_of::<i32>() as libc::socklen_t;
                unsafe {
                    libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_ERROR, &mut e as *mut _ as *mut libc::c_void, &mut l);
                }
                res[idx[k]] = if e == 0 { Sonda::Abierto(ms(t0)) } else { clasificar(e, ms(t0)) };
                cerrar_socket(fd, e == 0);
                fds.swap_remove(k);
                idx.swap_remove(k);
            } else {
                k += 1;
            }
        }
    }
    for f in fds {
        unsafe {
            libc::close(f.fd);
        }
    }
    res
}

/// Entradas completas de /proc/net/arp: IP → MAC
fn tabla_arp() -> HashMap<Ipv4Addr, String> {
    let mut m = HashMap::new();
    if let Ok(t) = std::fs::read_to_string("/proc/net/arp") {
        for l in t.lines().skip(1) {
            let c: Vec<&str> = l.split_whitespace().collect();
            if c.len() >= 4 && c[2] != "0x0" && c[3] != "00:00:00:00:00:00" {
                if let Ok(ip) = c[0].parse() {
                    m.insert(ip, c[3].to_uppercase());
                }
            }
        }
    }
    m
}

fn nombre_inverso(ip: Ipv4Addr) -> Option<String> {
    let d = dir_v4(ip, 0);
    let mut buf = [0 as libc::c_char; 256];
    let r = unsafe {
        libc::getnameinfo(
            &d as *const _ as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            buf.as_mut_ptr(),
            buf.len() as libc::socklen_t,
            std::ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    };
    if r != 0 {
        return None;
    }
    let s = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().trim_end_matches('.').to_string();
    (!s.is_empty() && s != ip.to_string()).then_some(s)
}

fn tabla_oui() -> &'static HashMap<String, String> {
    static T: OnceLock<HashMap<String, String>> = OnceLock::new();
    T.get_or_init(|| {
        let mut m = HashMap::new();
        if let Ok(t) = std::fs::read_to_string("/usr/share/nmap/nmap-mac-prefixes") {
            for l in t.lines().filter(|l| !l.starts_with('#')) {
                if let Some((p, n)) = l.split_once(' ') {
                    m.insert(p.to_uppercase(), n.trim().to_string());
                }
            }
        }
        if m.is_empty() {
            if let Ok(t) = std::fs::read_to_string("/usr/share/ieee-data/oui.txt") {
                for l in t.lines() {
                    if let Some((p, n)) = l.split_once("(hex)") {
                        m.insert(p.trim().replace('-', ""), n.trim().to_string());
                    }
                }
            }
        }
        m
    })
}

fn fabricante(mac: &str) -> String {
    let h: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_uppercase();
    if h.len() < 6 {
        return String::new();
    }
    if u8::from_str_radix(&h[0..2], 16).unwrap_or(0) & 0x02 != 0 {
        return "MAC privada (aleatoria)".into();
    }
    let mut n = tabla_oui().get(&h[..6]).cloned().unwrap_or_default();
    for suf in [" Incorporated", " Inc.", " Inc", " Corporation", " Corp.", " Co.,Ltd.", " Co., Ltd.", " Co.,Ltd", " Co., Ltd", " Ltd.", " Ltd", " LLC", " GmbH", " S.A.", " AG", ","] {
        if let Some(r) = n.strip_suffix(suf) {
            n = r.trim().to_string();
        }
    }
    n
}

fn es_http(p: u16) -> bool {
    matches!(p, 80 | 81 | 591 | 3000 | 5000 | 8000 | 8008 | 8080 | 8081 | 8082 | 8088 | 8090 | 8123 | 8888 | 9000 | 9090)
}

fn capturar_banner(ip: Ipv4Addr, p: u16, espera: Duration) -> Option<String> {
    if matches!(p, 443 | 8443 | 445 | 139 | 135 | 53 | 3389 | 993 | 995 | 465 | 636 | 5353 | 62078) {
        return None;
    }
    let mut s = TcpStream::connect_timeout(&SocketAddr::from((ip, p)), espera.max(Duration::from_millis(600))).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
    s.set_write_timeout(Some(Duration::from_millis(800))).ok()?;
    if es_http(p) {
        s.write_all(format!("HEAD / HTTP/1.0\r\nHost: {ip}\r\nUser-Agent: Teseo\r\n\r\n").as_bytes()).ok()?;
    }
    let mut buf = [0u8; 1024];
    let n = s.read(&mut buf).ok()?;
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n]).into_owned())
}

fn interpretar_banner(p: &mut Puerto, b: &str) {
    let limpio: String = b.chars().map(|c| if c == '\n' || (!c.is_control() && c != '\u{fffd}') { c } else { ' ' }).collect();
    let primera = limpio.lines().next().unwrap_or("").trim().to_string();
    if let Some(r) = primera.strip_prefix("SSH-") {
        p.servicio = "ssh".into();
        let r = r.split_once('-').map(|x| x.1).unwrap_or(r);
        let (prog, resto) = r.split_once(' ').unwrap_or((r, ""));
        let (prod, ver) = prog.split_once('_').unwrap_or((prog, ""));
        p.producto = prod.to_string();
        p.version = ver.to_string();
        p.extra = resto.trim().to_string();
    } else if primera.starts_with("HTTP/") {
        if !p.servicio.contains("http") {
            p.servicio = "http".into();
        }
        if let Some(sv) = limpio.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("server")).map(|(_, v)| v.trim().to_string())) {
            let (prod, ver) = sv.split_once('/').unwrap_or((&sv, ""));
            p.producto = prod.to_string();
            p.version = ver.split_whitespace().next().unwrap_or("").to_string();
            p.extra = ver.split_once(' ').map(|x| x.1.trim().to_string()).unwrap_or_default();
        }
    } else if let Some(r) = primera.strip_prefix("220") {
        p.producto = r.trim_start_matches(['-', ' ']).chars().take(60).collect();
    } else if primera.starts_with("RFB ") {
        p.servicio = "vnc".into();
        p.version = primera[4..].trim().into();
    } else if !primera.is_empty() {
        p.extra = primera.chars().take(60).collect();
    }
    let salida: String = limpio.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).take(6).collect::<Vec<_>>().join("\n");
    if !salida.is_empty() {
        p.scripts.retain(|s| s.id != "banner");
        p.scripts.push(Script { id: "banner".into(), salida });
    }
}

fn motor_interno(plan: PlanInterno, ent: Entorno, tx: async_channel::Sender<Evento>, ctl: Arc<Control>) {
    let total = plan.hosts.len();
    let mapa: Mutex<HashMap<Ipv4Addr, Equipo>> = Mutex::new(HashMap::new());
    let cancelado = || ctl.cancelar.load(Ordering::SeqCst);
    let enviar = |e: Evento| {
        let _ = tx.send_blocking(e);
    };
    let nombres: HashMap<Ipv4Addr, String> = plan.hosts.iter().filter_map(|(ip, n)| n.clone().map(|n| (*ip, n))).collect();
    let crear = |ip: Ipv4Addr, motivo: &str| -> Equipo {
        let s = ip.to_string();
        let mut e = Equipo { ip: s.clone(), estado: "up".into(), motivo: motivo.into(), ..Default::default() };
        if let Some(l) = ent.local(&s) {
            e.este_equipo = true;
            e.mac = l.1.clone();
            e.nombre = ent.equipo.clone();
        }
        if ip.is_loopback() {
            e.este_equipo = true;
            e.nombre = "localhost".into();
        }
        e.puerta_enlace = ent.es_puerta(&s);
        if let Some(n) = nombres.get(&ip) {
            e.nombre = n.clone();
        }
        e
    };
    let hay_puertos = !plan.puertos.is_empty();
    let peso_desc = if hay_puertos { 25.0 } else { 100.0 };

    // ── Fase 1: descubrimiento ──
    if plan.descubrir {
        enviar(Evento::Fase("Descubriendo equipos (TCP + ARP)".into()));
        let siguiente = AtomicUsize::new(0);
        let hechos = AtomicUsize::new(0);
        let paso = (total / 100).max(1);
        std::thread::scope(|sc| {
            for _ in 0..plan.hilos.min(total) {
                sc.spawn(|| {
                    loop {
                        if cancelado() {
                            break;
                        }
                        let i = siguiente.fetch_add(1, Ordering::SeqCst);
                        if i >= total {
                            break;
                        }
                        let ip = plan.hosts[i].0;
                        let r = if ent.local(&ip.to_string()).is_some() || ip.is_loopback() {
                            vec![Sonda::Cerrado(0.05)]
                        } else {
                            sondear(ip, &DESCUBRIR, plan.espera)
                        };
                        let lat = r.iter().filter_map(|s| match s {
                            Sonda::Abierto(t) | Sonda::Cerrado(t) => Some(*t),
                            _ => None,
                        }).fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.min(t))));
                        if let Some(l) = lat {
                            let mut e = crear(ip, if r.iter().any(|s| matches!(s, Sonda::Abierto(_))) { "syn-ack" } else { "conn-refused" });
                            e.latencia_ms = Some(l);
                            if e.mac.is_empty() {
                                if let Some(m) = tabla_arp().get(&ip) {
                                    e.mac = m.clone();
                                }
                            }
                            e.fabricante = fabricante(&e.mac);
                            if let Ok(mut m) = mapa.lock() {
                                m.insert(ip, e.clone());
                            }
                            enviar(Evento::Equipo(e.clone()));
                            if e.nombre.is_empty() {
                                if let Some(n) = nombre_inverso(ip) {
                                    if let Ok(mut m) = mapa.lock() {
                                        if let Some(x) = m.get_mut(&ip) {
                                            x.nombre = n;
                                            enviar(Evento::Equipo(x.clone()));
                                        }
                                    }
                                }
                            }
                        }
                        let h = hechos.fetch_add(1, Ordering::SeqCst) + 1;
                        if h % paso == 0 || h == total {
                            enviar(Evento::Progreso(h as f64 / total as f64 * peso_desc));
                        }
                    }
                });
            }
        });
        // Equipos que no contestan por TCP pero sí a ARP (móviles, equipos con cortafuegos)
        if !cancelado() {
            let objetivo: HashSet<Ipv4Addr> = plan.hosts.iter().map(|h| h.0).collect();
            let mut nuevos = vec![];
            for (ip, mac) in tabla_arp() {
                if objetivo.contains(&ip) && mapa.lock().map(|m| !m.contains_key(&ip)).unwrap_or(false) {
                    let mut e = crear(ip, "arp-response");
                    e.fabricante = fabricante(&mac);
                    e.mac = mac;
                    if let Ok(mut m) = mapa.lock() {
                        m.insert(ip, e.clone());
                    }
                    enviar(Evento::Equipo(e));
                    nuevos.push(ip);
                }
            }
            if !nuevos.is_empty() {
                enviar(Evento::Fase("Resolviendo nombres".into()));
                std::thread::scope(|sc| {
                    for trozo in nuevos.chunks(nuevos.len().div_ceil(16)) {
                        let mapa = &mapa;
                        let enviar = &enviar;
                        sc.spawn(move || {
                            for ip in trozo {
                                if let Some(n) = nombre_inverso(*ip) {
                                    if let Ok(mut m) = mapa.lock() {
                                        if let Some(x) = m.get_mut(ip) {
                                            if x.nombre.is_empty() {
                                                x.nombre = n;
                                                enviar(Evento::Equipo(x.clone()));
                                            }
                                        }
                                    }
                                }
                            }
                        });
                    }
                });
            }
        }
    }

    // ── Fase 2: puertos ──
    if hay_puertos && !cancelado() {
        let mut objetivos: Vec<Ipv4Addr> = if plan.descubrir { mapa.lock().map(|m| m.keys().copied().collect()).unwrap_or_default() } else { plan.hosts.iter().map(|h| h.0).collect() };
        if objetivos.is_empty() && total == 1 {
            // Un único equipo que no responde al sondeo: se escanea igualmente
            objetivos.push(plan.hosts[0].0);
        }
        objetivos.sort_by_key(|ip| u32::from(*ip));
        let nh = objetivos.len();
        let trozos: Vec<&[u16]> = plan.puertos.chunks(LOTE).collect();
        let trabajos = nh * trozos.len();
        enviar(Evento::Fase(format!("Escaneando {} puertos en {nh} equipo{}", plan.puertos.len(), if nh == 1 { "" } else { "s" })));
        let siguiente = AtomicUsize::new(0);
        let hechos = AtomicUsize::new(0);
        let paso = (trabajos / 200).max(1);
        let base = if plan.descubrir { peso_desc } else { 0.0 };
        std::thread::scope(|sc| {
            for _ in 0..plan.hilos.min(trabajos.max(1)) {
                sc.spawn(|| {
                    loop {
                        if cancelado() {
                            break;
                        }
                        let j = siguiente.fetch_add(1, Ordering::SeqCst);
                        if j >= trabajos {
                            break;
                        }
                        // Reparto entrelazado: todos los equipos avanzan a la vez
                        let ip = objetivos[j % nh];
                        let lote = trozos[j / nh];
                        let r = sondear(ip, lote, plan.espera);
                        for (k, s) in r.iter().enumerate() {
                            let estado = match s {
                                Sonda::Abierto(_) => "open",
                                Sonda::Cerrado(_) if plan.todos_estados => "closed",
                                Sonda::Filtrado if plan.todos_estados => "filtered",
                                _ => continue,
                            };
                            let num = lote[k];
                            let mut p = Puerto { numero: num, protocolo: "tcp".into(), estado: estado.into(), servicio: servicio_de(num).into(), ..Default::default() };
                            let nuevo_equipo = {
                                let Ok(mut m) = mapa.lock() else { continue };
                                let nuevo = !m.contains_key(&ip);
                                let e = m.entry(ip).or_insert_with(|| {
                                    let mut e = crear(ip, "user-set");
                                    if let Some(mac) = tabla_arp().get(&ip) {
                                        e.mac = mac.clone();
                                        e.fabricante = fabricante(mac);
                                    }
                                    e
                                });
                                e.puertos.retain(|q| q.numero != num);
                                e.puertos.push(p.clone());
                                nuevo.then(|| e.clone())
                            };
                            if let Some(e) = nuevo_equipo {
                                enviar(Evento::Equipo(e));
                            }
                            enviar(Evento::Puerto(ip.to_string(), p.clone()));
                            if estado == "open" && plan.banners && !cancelado() {
                                if let Some(b) = capturar_banner(ip, num, plan.espera) {
                                    interpretar_banner(&mut p, &b);
                                    if let Ok(mut m) = mapa.lock() {
                                        if let Some(e) = m.get_mut(&ip) {
                                            e.puertos.retain(|q| q.numero != num);
                                            e.puertos.push(p.clone());
                                        }
                                    }
                                    enviar(Evento::Puerto(ip.to_string(), p));
                                }
                            }
                        }
                        let h = hechos.fetch_add(1, Ordering::SeqCst) + 1;
                        if h % paso == 0 || h == trabajos {
                            enviar(Evento::Progreso(base + h as f64 / trabajos as f64 * (100.0 - base)));
                        }
                    }
                });
            }
        });
    }
    enviar(Evento::Fin { error: None, xml: None, cancelado: cancelado() });
}

// ══ Exportación ══════════════════════════════════════════════════════════════

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// XML con la misma estructura básica que el de nmap
fn generar_xml(equipos: &[Equipo], comando: &str, duracion: f64) -> String {
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let inicio = glib::DateTime::now_local().map(|d| d.to_unix()).unwrap_or(0);
    x.push_str(&format!("<nmaprun scanner=\"teseo\" args=\"{}\" start=\"{inicio}\" xmloutputversion=\"1.05\">\n", xml_esc(comando)));
    for e in equipos {
        x.push_str("<host>");
        x.push_str(&format!("<status state=\"{}\" reason=\"{}\"/>", xml_esc(&e.estado), xml_esc(&e.motivo)));
        x.push_str(&format!("<address addr=\"{}\" addrtype=\"ipv4\"/>", xml_esc(&e.ip)));
        if !e.mac.is_empty() {
            x.push_str(&format!("<address addr=\"{}\" addrtype=\"mac\" vendor=\"{}\"/>", xml_esc(&e.mac), xml_esc(&e.fabricante)));
        }
        x.push_str("<hostnames>");
        if !e.nombre.is_empty() {
            x.push_str(&format!("<hostname name=\"{}\" type=\"PTR\"/>", xml_esc(&e.nombre)));
        }
        x.push_str("</hostnames>\n<ports>");
        for p in &e.puertos {
            x.push_str(&format!(
                "<port protocol=\"{}\" portid=\"{}\"><state state=\"{}\"/><service name=\"{}\" product=\"{}\" version=\"{}\" extrainfo=\"{}\"/>",
                xml_esc(&p.protocolo),
                p.numero,
                xml_esc(&p.estado),
                xml_esc(&p.servicio),
                xml_esc(&p.producto),
                xml_esc(&p.version),
                xml_esc(&p.extra)
            ));
            for s in &p.scripts {
                x.push_str(&format!("<script id=\"{}\" output=\"{}\"/>", xml_esc(&s.id), xml_esc(&s.salida)));
            }
            x.push_str("</port>\n");
        }
        x.push_str("</ports>");
        if !e.so.is_empty() {
            x.push_str(&format!("<os><osmatch name=\"{}\" accuracy=\"{}\"/></os>", xml_esc(&e.so), e.so_precision));
        }
        if let Some(l) = e.latencia_ms {
            x.push_str(&format!("<times srtt=\"{}\"/>", (l * 1000.0) as u64));
        }
        x.push_str("</host>\n");
    }
    x.push_str(&format!("<runstats><finished elapsed=\"{duracion:.2}\"/><hosts up=\"{}\"/></runstats>\n</nmaprun>\n", equipos.len()));
    x
}

// ══ Mapa: radar y topología ══════════════════════════════════════════════════

const DUR_MOV: f64 = 0.9;
const DUR_NACER: f64 = 0.55;
const DUR_PULSO: f64 = 1.4;

struct Nodo {
    ip: String,
    etiqueta: String,
    nombre: String,
    mac: String,
    fabricante: String,
    so: String,
    tipo: Tipo,
    abiertos: Vec<(u16, String, C)>,
    filtrados: usize,
    centro: bool,
    nace: f64,
    desde: (f64, f64),
    hacia: (f64, f64),
    t_mov: f64,
    hov: f64,
    selv: f64,
}

impl Nodo {
    fn pos(&self, t: f64) -> (f64, f64) {
        let k = ease_out_back((t - self.t_mov) / DUR_MOV);
        (self.desde.0 + (self.hacia.0 - self.desde.0) * k, self.desde.1 + (self.hacia.1 - self.desde.1) * k)
    }
    fn radio(&self) -> f64 {
        let a = self.abiertos.len() as f64;
        (8.0 + 3.2 * a.sqrt()).min(24.0) * if self.centro { 1.3 } else { 1.0 }
    }
    fn mover(&mut self, hacia: (f64, f64), t: f64) {
        if (hacia.0 - self.hacia.0).abs() + (hacia.1 - self.hacia.1).abs() < 1e-4 {
            return;
        }
        self.desde = self.pos(t);
        self.hacia = hacia;
        self.t_mov = t;
    }
}

#[derive(Default)]
pub struct DatosMapa {
    nodos: Vec<Nodo>,
    radar: bool,
    radar_v: f64,
    t_barrido: f64,
    progreso: f64,
    raton: Option<(f64, f64)>,
    hover: Option<usize>,
    sel: Option<String>,
    ult: f64,
    terminado: bool,
}

fn hash_ip(s: &str) -> u64 {
    // FNV-1a
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Posición en el radar: ángulo por el último octeto (se reparte como una esfera de reloj)
fn pos_radar(ip: &str) -> (f64, f64) {
    let h = hash_ip(ip);
    let ult = ip.rsplit('.').next().and_then(|o| o.parse::<f64>().ok()).unwrap_or((h % 256) as f64);
    let ang = ult / 256.0 * TAU - PI / 2.0 + ((h >> 8) % 100) as f64 / 100.0 * 0.05;
    let r = 0.30 + 0.62 * (((h >> 20) % 1000) as f64 / 1000.0);
    (r * ang.cos(), r * ang.sin())
}

mod imp_mapa {
    use super::*;

    #[derive(Default)]
    pub struct Mapa {
        pub d: RefCell<DatosMapa>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
        pub al_elegir: RefCell<Option<Rc<dyn Fn(Option<String>)>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Mapa {
        const NAME: &'static str = "TeseoEscanerMapa";
        type Type = super::Mapa;
        type ParentType = gtk::Widget;
    }
    impl ObjectImpl for Mapa {}
    impl WidgetImpl for Mapa {
        fn snapshot(&self, s: &gtk::Snapshot) {
            super::dibujar_mapa(&self.obj(), s);
        }
    }
}

glib::wrapper! {
    pub struct Mapa(ObjectSubclass<imp_mapa::Mapa>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Mapa {
    fn nuevo() -> Self {
        let m: Mapa = glib::Object::new();
        m.set_hexpand(true);
        m.set_vexpand(true);
        m.set_size_request(380, 340);
        m.add_css_class("esc-mapa");
        let mov = gtk::EventControllerMotion::new();
        let w = m.downgrade();
        mov.connect_motion(move |_, x, y| {
            if let Some(m) = w.upgrade() {
                m.raton(Some((x, y)));
            }
        });
        let w = m.downgrade();
        mov.connect_leave(move |_| {
            if let Some(m) = w.upgrade() {
                m.raton(None);
            }
        });
        m.add_controller(mov);
        let clic = gtk::GestureClick::new();
        let w = m.downgrade();
        clic.connect_released(move |_, _, x, y| {
            let Some(m) = w.upgrade() else { return };
            let ip = {
                let d = m.imp().d.borrow();
                m.nodo_en(&d, x, y).map(|i| d.nodos[i].ip.clone())
            };
            m.seleccionar(ip.as_deref());
            let f = m.imp().al_elegir.borrow().clone();
            if let Some(f) = f {
                f(ip);
            }
        });
        m.add_controller(clic);
        m
    }

    fn al_elegir(&self, f: impl Fn(Option<String>) + 'static) {
        *self.imp().al_elegir.borrow_mut() = Some(Rc::new(f));
    }

    /// Centro y radios: círculo en modo radar, elipse que aprovecha el ancho en la topología
    fn geometria(&self, d: &DatosMapa) -> (f64, f64, f64, f64) {
        let (w, h) = (self.width() as f64, self.height() as f64);
        let r = (w.min(h) / 2.0 - 46.0).max(40.0);
        let rx = (w / 2.0 - 120.0).clamp(r, r * 2.1);
        let topo = 1.0 - d.radar_v;
        // En la topología se deja una franja arriba para la leyenda
        let r2 = r - 12.0 * topo;
        (w / 2.0, h / 2.0 + 12.0 * topo, r2 + (rx - r2) * topo, r2)
    }

    fn nodo_en(&self, d: &DatosMapa, x: f64, y: f64) -> Option<usize> {
        let (cx, cy, rx, ry) = self.geometria(d);
        let t = ahora();
        d.nodos.iter().enumerate().rev().find_map(|(i, n)| {
            let p = n.pos(t);
            let (nx, ny) = (cx + p.0 * rx, cy + p.1 * ry);
            (((nx - x).powi(2) + (ny - y).powi(2)).sqrt() <= n.radio() + 7.0).then_some(i)
        })
    }

    fn raton(&self, p: Option<(f64, f64)>) {
        let cambio = {
            let mut d = self.imp().d.borrow_mut();
            d.raton = p;
            let h = p.and_then(|(x, y)| self.nodo_en(&d, x, y));
            let cambio = h != d.hover;
            d.hover = h;
            cambio || h.is_some()
        };
        let sobre = self.imp().d.borrow().hover.is_some();
        self.set_cursor_from_name(Some(if sobre { "pointer" } else { "default" }));
        if cambio {
            self.asegurar_tick();
            self.queue_draw();
        }
    }

    fn reiniciar(&self) {
        let mut d = self.imp().d.borrow_mut();
        d.nodos.clear();
        d.hover = None;
        d.sel = None;
        d.radar = true;
        d.terminado = false;
        d.progreso = 0.0;
        d.t_barrido = ahora();
        drop(d);
        self.asegurar_tick();
    }

    fn poner_radar(&self, on: bool) {
        {
            let mut d = self.imp().d.borrow_mut();
            d.radar = on;
            if !on {
                d.terminado = true;
            }
        }
        self.asegurar_tick();
    }

    fn poner_progreso(&self, p: f64) {
        self.imp().d.borrow_mut().progreso = p;
    }

    fn seleccionar(&self, ip: Option<&str>) {
        self.imp().d.borrow_mut().sel = ip.map(String::from);
        self.asegurar_tick();
    }

    /// Vuelca los equipos en nodos y recalcula la disposición
    fn sincronizar(&self, equipos: &[Equipo]) {
        let t = ahora();
        let mut d = self.imp().d.borrow_mut();
        let ips: HashSet<&str> = equipos.iter().map(|e| e.ip.as_str()).collect();
        d.nodos.retain(|n| ips.contains(n.ip.as_str()));
        for e in equipos {
            let i = match d.nodos.iter().position(|n| n.ip == e.ip) {
                Some(i) => i,
                None => {
                    let p = if e.este_equipo && d.radar { (0.0, 0.0) } else { pos_radar(&e.ip) };
                    d.nodos.push(Nodo {
                        ip: e.ip.clone(),
                        etiqueta: String::new(),
                        nombre: String::new(),
                        mac: String::new(),
                        fabricante: String::new(),
                        so: String::new(),
                        tipo: Tipo::Desconocido,
                        abiertos: vec![],
                        filtrados: 0,
                        centro: false,
                        nace: t,
                        desde: p,
                        hacia: p,
                        t_mov: t - DUR_MOV,
                        hov: 0.0,
                        selv: 0.0,
                    });
                    d.nodos.len() - 1
                }
            };
            let n = &mut d.nodos[i];
            n.nombre = e.nombre.clone();
            n.etiqueta = if e.nombre.is_empty() { e.ip.clone() } else { e.nombre.split('.').next().unwrap_or(&e.nombre).chars().take(18).collect() };
            n.mac = e.mac.clone();
            n.fabricante = e.fabricante.clone();
            n.so = e.so.clone();
            n.tipo = tipo_de(e);
            let mut ab: Vec<(u16, String, C)> = e.abiertos().map(|p| (p.numero, p.servicio.clone(), color_puerto(p))).collect();
            ab.sort_by_key(|a| a.0);
            n.abiertos = ab;
            n.filtrados = e.puertos.iter().filter(|p| p.estado.contains("filtered")).count();
        }
        // Disposición
        if d.radar {
            for n in d.nodos.iter_mut() {
                n.centro = false;
                let p = if n.tipo == Tipo::Escaner && equipos.iter().any(|e| e.ip == n.ip && e.este_equipo) && !n.ip.starts_with("127.") {
                    (0.0, 0.0)
                } else {
                    pos_radar(&n.ip)
                };
                n.mover(p, t);
            }
        } else {
            let centro = d
                .nodos
                .iter()
                .position(|n| n.tipo == Tipo::Puerta)
                .or_else(|| d.nodos.iter().position(|n| n.tipo == Tipo::Escaner));
            let mut resto: Vec<usize> = (0..d.nodos.len()).filter(|i| Some(*i) != centro).collect();
            resto.sort_by_key(|i| ip_num(&d.nodos[*i].ip));
            let n = resto.len();
            let anillos: Vec<f64> = if n <= 16 {
                vec![0.72]
            } else if n <= 60 {
                vec![0.48, 0.88]
            } else {
                vec![0.36, 0.64, 0.92]
            };
            let suma: f64 = anillos.iter().sum();
            let mut cupos: Vec<usize> = anillos.iter().map(|r| ((r / suma) * n as f64).round() as usize).collect();
            let asignados: usize = cupos.iter().sum();
            if let Some(u) = cupos.last_mut() {
                *u = (*u + n).saturating_sub(asignados);
            }
            let mut k = 0;
            let mut destinos = vec![(0.0, 0.0); d.nodos.len()];
            for (a, (&r, &cupo)) in anillos.iter().zip(cupos.iter()).enumerate() {
                for j in 0..cupo {
                    if k >= n {
                        break;
                    }
                    let desfase = if a % 2 == 1 { 0.5 } else { 0.0 };
                    let ang = -PI / 2.0 + (j as f64 + desfase) / cupo.max(1) as f64 * TAU;
                    destinos[resto[k]] = (r * ang.cos(), r * ang.sin());
                    k += 1;
                }
            }
            for (i, nd) in d.nodos.iter_mut().enumerate() {
                nd.centro = Some(i) == centro;
                let dest = if nd.centro { (0.0, 0.0) } else { destinos[i] };
                nd.mover(dest, t);
            }
        }
        drop(d);
        self.asegurar_tick();
    }

    fn asegurar_tick(&self) {
        if self.imp().tick.borrow().is_some() {
            self.queue_draw();
            return;
        }
        self.imp().d.borrow_mut().ult = ahora();
        let id = self.add_tick_callback(|m, _| {
            let seguir = m.avanzar();
            m.queue_draw();
            if seguir {
                glib::ControlFlow::Continue
            } else {
                *m.imp().tick.borrow_mut() = None;
                glib::ControlFlow::Break
            }
        });
        *self.imp().tick.borrow_mut() = Some(id);
    }

    /// Avanza las animaciones; devuelve si queda algo en movimiento
    fn avanzar(&self) -> bool {
        let t = ahora();
        let mut d = self.imp().d.borrow_mut();
        let dt = (t - d.ult).clamp(0.0, 0.1);
        d.ult = t;
        let k = 1.0 - (-dt * 14.0).exp();
        let mut vivo = d.radar;
        let objetivo_radar = if d.radar { 1.0 } else { 0.0 };
        d.radar_v += (objetivo_radar - d.radar_v) * (1.0 - (-dt * 4.0).exp());
        if (d.radar_v - objetivo_radar).abs() > 0.004 {
            vivo = true;
        } else {
            d.radar_v = objetivo_radar;
        }
        let hover = d.hover;
        let sel = d.sel.clone();
        for (i, n) in d.nodos.iter_mut().enumerate() {
            let oh = if hover == Some(i) { 1.0 } else { 0.0 };
            let os = if sel.as_deref() == Some(n.ip.as_str()) { 1.0 } else { 0.0 };
            n.hov += (oh - n.hov) * k;
            n.selv += (os - n.selv) * k;
            if (n.hov - oh).abs() > 0.004 || (n.selv - os).abs() > 0.004 {
                vivo = true;
            } else {
                n.hov = oh;
                n.selv = os;
            }
            if t - n.nace < DUR_PULSO || t - n.t_mov < DUR_MOV {
                vivo = true;
            }
        }
        vivo
    }
}

fn ruta_redondeada(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn fuente(m: &Mapa, txt: &str, f: &str, ancho: Option<f64>) -> pango::Layout {
    let l = m.create_pango_layout(None);
    l.set_font_description(Some(&pango::FontDescription::from_string(f)));
    l.set_markup(txt);
    if let Some(a) = ancho {
        l.set_width((a * pango::SCALE as f64) as i32);
        l.set_ellipsize(pango::EllipsizeMode::End);
    }
    l
}

fn texto(s: &gtk::Snapshot, l: &pango::Layout, x: f64, y: f64, c: C, a: f64) {
    s.save();
    s.translate(&graphene::Point::new(x.round() as f32, y.round() as f32));
    s.append_layout(l, &gdk::RGBA::new(c.0 as f32, c.1 as f32, c.2 as f32, a as f32));
    s.restore();
}

/// Panel de cristal pintado a mano (sombra difusa, reflejo superior y borde)
fn cristal(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64, acento: C) {
    for i in 0..8 {
        let e = i as f64 * 2.0;
        ruta_redondeada(cr, x - e, y - e + 8.0, w + 2.0 * e, h + 2.0 * e, r + e);
        cr.set_source_rgba(0.0, 0.0, 0.02, 0.045);
        let _ = cr.fill();
    }
    ruta_redondeada(cr, x, y, w, h, r);
    cr.set_source_rgba(0.105, 0.09, 0.16, 0.90);
    let _ = cr.fill_preserve();
    let g = cairo::LinearGradient::new(0.0, y, 0.0, y + h);
    g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.12);
    g.add_color_stop_rgba(0.45, 1.0, 1.0, 1.0, 0.02);
    g.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.04);
    let _ = cr.set_source(&g);
    let _ = cr.fill_preserve();
    let rg = cairo::RadialGradient::new(x + w * 0.15, y, 0.0, x + w * 0.15, y, w * 0.7);
    rg.add_color_stop_rgba(0.0, acento.0, acento.1, acento.2, 0.16);
    rg.add_color_stop_rgba(1.0, acento.0, acento.1, acento.2, 0.0);
    let _ = cr.set_source(&rg);
    let _ = cr.fill_preserve();
    cr.set_line_width(1.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
    let _ = cr.stroke();
    // Brillo especular en el borde superior
    cr.move_to(x + r, y + 1.0);
    cr.line_to(x + w - r, y + 1.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.30);
    let _ = cr.stroke();
}

fn dibujar_mapa(m: &Mapa, s: &gtk::Snapshot) {
    let (ww, hh) = (m.width() as f64, m.height() as f64);
    if ww < 10.0 || hh < 10.0 {
        return;
    }
    let Ok(d) = m.imp().d.try_borrow() else { return };
    let t = ahora();
    let (cx, cy, rx, rmax) = m.geometria(&d);
    let rv = d.radar_v;
    let barrido = (t - d.t_barrido) * 1.5;
    let centro_ip = d.nodos.iter().find(|n| n.centro).map(|n| n.pos(t));

    let cr = s.append_cairo(&graphene::Rect::new(0.0, 0.0, ww as f32, hh as f32));
    // Fondo: halo central y anillos
    let halo = cairo::RadialGradient::new(cx, cy, 0.0, cx, cy, rmax * 1.25);
    halo.add_color_stop_rgba(0.0, TURQUESA.0, TURQUESA.1, TURQUESA.2, 0.08 + 0.06 * rv);
    halo.add_color_stop_rgba(0.6, MALVA.0, MALVA.1, MALVA.2, 0.035);
    halo.add_color_stop_rgba(1.0, MALVA.0, MALVA.1, MALVA.2, 0.0);
    let _ = cr.set_source(&halo);
    cr.arc(cx, cy, rmax * 1.25, 0.0, TAU);
    let _ = cr.fill();
    cr.set_line_width(1.0);
    let elipse = |cr: &cairo::Context, k: f64| {
        cr.save().ok();
        cr.translate(cx, cy);
        cr.scale(rx * k, rmax * k);
        cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
        cr.restore().ok();
    };
    for i in 1..=4 {
        elipse(&cr, i as f64 / 4.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, if i == 4 { 0.10 } else { 0.05 });
        if i % 2 == 1 {
            cr.set_dash(&[2.0, 6.0], 0.0);
        }
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
    }
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.04);
    cr.move_to(cx - rx, cy);
    cr.line_to(cx + rx, cy);
    cr.move_to(cx, cy - rmax);
    cr.line_to(cx, cy + rmax);
    let _ = cr.stroke();
    for k in 0..72 {
        let a = k as f64 / 72.0 * TAU;
        let largo = if k % 6 == 0 { 9.0 } else { 4.0 };
        cr.move_to(cx + a.cos() * (rmax + 4.0), cy + a.sin() * (rmax + 4.0));
        cr.line_to(cx + a.cos() * (rmax + 4.0 + largo), cy + a.sin() * (rmax + 4.0 + largo));
    }
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.10 * rv);
    let _ = cr.stroke();

    // Barrido del radar con estela que se desvanece
    if rv > 0.01 {
        let pasos = 56;
        let ancho = 0.022;
        for k in 0..pasos {
            let a1 = barrido - k as f64 * ancho;
            let a0 = a1 - ancho - 0.004;
            let alfa = 0.26 * (1.0 - k as f64 / pasos as f64).powi(2) * rv;
            cr.move_to(cx, cy);
            cr.arc(cx, cy, rmax, a0, a1);
            cr.close_path();
            cr.set_source_rgba(TURQUESA.0, TURQUESA.1, TURQUESA.2, alfa);
            let _ = cr.fill();
        }
        let (ex, ey) = (cx + barrido.cos() * rmax, cy + barrido.sin() * rmax);
        for (lw, a) in [(7.0, 0.10), (3.0, 0.25), (1.4, 0.9)] {
            cr.set_line_width(lw);
            cr.move_to(cx, cy);
            cr.line_to(ex, ey);
            cr.set_source_rgba(TURQUESA.0, TURQUESA.1, TURQUESA.2, a * rv);
            let _ = cr.stroke();
        }
        // Marca central del escáner
        let g = cairo::RadialGradient::new(cx, cy, 0.0, cx, cy, 16.0);
        g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.9 * rv);
        g.add_color_stop_rgba(0.3, TURQUESA.0, TURQUESA.1, TURQUESA.2, 0.7 * rv);
        g.add_color_stop_rgba(1.0, TURQUESA.0, TURQUESA.1, TURQUESA.2, 0.0);
        let _ = cr.set_source(&g);
        cr.arc(cx, cy, 16.0, 0.0, TAU);
        let _ = cr.fill();
    }

    // Enlaces de la topología
    let topo = 1.0 - rv;
    if topo > 0.01 {
        let c0 = centro_ip.map(|p| (cx + p.0 * rx, cy + p.1 * rmax)).unwrap_or((cx, cy));
        for n in d.nodos.iter().filter(|n| !n.centro) {
            let p = n.pos(t);
            let (x, y) = (cx + p.0 * rx, cy + p.1 * rmax);
            let c = color_tipo(n.tipo);
            let fuerte = n.hov.max(n.selv);
            let g = cairo::LinearGradient::new(c0.0, c0.1, x, y);
            g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, (0.05 + 0.25 * fuerte) * topo);
            g.add_color_stop_rgba(1.0, c.0, c.1, c.2, (0.22 + 0.5 * fuerte) * topo);
            let _ = cr.set_source(&g);
            cr.set_line_width(1.0 + 1.5 * fuerte);
            cr.move_to(c0.0, c0.1);
            // Curva suave hacia el nodo
            let (mx, my) = ((c0.0 + x) / 2.0, (c0.1 + y) / 2.0);
            let (nx, ny) = (-(y - c0.1) * 0.08, (x - c0.0) * 0.08);
            cr.curve_to(mx + nx, my + ny, mx + nx, my + ny, x, y);
            let _ = cr.stroke();
        }
        if centro_ip.is_none() && !d.nodos.is_empty() {
            let g = cairo::RadialGradient::new(cx, cy, 0.0, cx, cy, 14.0);
            g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.8 * topo);
            g.add_color_stop_rgba(0.4, MALVA.0, MALVA.1, MALVA.2, 0.6 * topo);
            g.add_color_stop_rgba(1.0, MALVA.0, MALVA.1, MALVA.2, 0.0);
            let _ = cr.set_source(&g);
            cr.arc(cx, cy, 14.0, 0.0, TAU);
            let _ = cr.fill();
        }
    }

    // Nodos
    let mut marcas: Vec<(usize, f64, f64, f64)> = vec![];
    for (i, n) in d.nodos.iter().enumerate() {
        let p = n.pos(t);
        let (x, y) = (cx + p.0 * rx, cy + p.1 * rmax);
        let pop = ease_out_back((t - n.nace) / DUR_NACER).max(0.0);
        let r = n.radio() * pop * (1.0 + 0.18 * n.hov + 0.08 * n.selv);
        let c = color_tipo(n.tipo);
        // Destello cuando pasa el barrido por encima
        let ang = p.1.atan2(p.0);
        let tras = (barrido - ang).rem_euclid(TAU);
        let luz = (-tras * 1.6).exp() * rv;
        let brillo = 0.30 + 0.45 * luz + 0.35 * n.hov + 0.2 * n.selv;
        let g = cairo::RadialGradient::new(x, y, r * 0.4, x, y, r * 3.2);
        g.add_color_stop_rgba(0.0, c.0, c.1, c.2, brillo);
        g.add_color_stop_rgba(1.0, c.0, c.1, c.2, 0.0);
        let _ = cr.set_source(&g);
        cr.arc(x, y, r * 3.2, 0.0, TAU);
        let _ = cr.fill();
        // Pulso de aparición
        let tp = t - n.nace;
        if tp < DUR_PULSO {
            let k = tp / DUR_PULSO;
            for (retraso, grosor) in [(0.0, 2.0), (0.18, 1.2)] {
                let kk = ((tp - retraso * DUR_PULSO) / DUR_PULSO).clamp(0.0, 1.0);
                if kk <= 0.0 {
                    continue;
                }
                cr.set_line_width(grosor);
                cr.arc(x, y, n.radio() + ease_out_cubic(kk) * 46.0, 0.0, TAU);
                cr.set_source_rgba(c.0, c.1, c.2, (1.0 - kk) * 0.75 * (1.0 - k * 0.3));
                let _ = cr.stroke();
            }
        }
        // Anillo de selección
        if n.selv > 0.01 {
            cr.set_line_width(2.0);
            cr.set_dash(&[5.0, 4.0], t * 0.0);
            cr.arc(x, y, r + 7.0 + 3.0 * (1.0 - n.selv), 0.0, TAU);
            cr.set_source_rgba(LAVANDA.0, LAVANDA.1, LAVANDA.2, 0.9 * n.selv);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
        if r > 0.5 {
            // Orbe de cristal
            let gb = cairo::RadialGradient::new(x - r * 0.35, y - r * 0.45, r * 0.1, x, y, r);
            gb.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.95);
            gb.add_color_stop_rgba(0.35, c.0, c.1, c.2, 0.95);
            gb.add_color_stop_rgba(1.0, c.0 * 0.6, c.1 * 0.6, c.2 * 0.7, 0.95);
            let _ = cr.set_source(&gb);
            cr.arc(x, y, r, 0.0, TAU);
            let _ = cr.fill_preserve();
            cr.set_line_width(1.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.55);
            let _ = cr.stroke();
            cr.save().ok();
            cr.translate(x, y - r * 0.45);
            cr.scale(1.0, 0.55);
            cr.arc(0.0, 0.0, r * 0.62, 0.0, TAU);
            cr.restore().ok();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.28);
            let _ = cr.fill();
            // Satélites: puertos abiertos
            let nsat = n.abiertos.len().min(28);
            let orbita = r + 7.0 + 5.0 * n.hov;
            for (k, (_, _, pc)) in n.abiertos.iter().take(nsat).enumerate() {
                let a = -PI / 2.0 + k as f64 / nsat as f64 * TAU + n.hov * 0.3;
                let (sx, sy) = (x + a.cos() * orbita, y + a.sin() * orbita);
                let sr = (2.4 + 0.9 * n.hov) * pop;
                cr.arc(sx, sy, sr * 2.2, 0.0, TAU);
                cr.set_source_rgba(pc.0, pc.1, pc.2, 0.18);
                let _ = cr.fill();
                cr.arc(sx, sy, sr, 0.0, TAU);
                cr.set_source_rgba(pc.0, pc.1, pc.2, 0.95);
                let _ = cr.fill();
            }
        }
        marcas.push((i, x, y, r));
    }
    drop(cr);

    // Textos: icono dentro del orbe y etiqueta debajo
    // Con muchos equipos solo se rotula el anillo exterior (hacia fuera) y lo señalado
    let muchos = d.nodos.len() > 28;
    for &(i, x, y, r) in &marcas {
        let n = &d.nodos[i];
        if r >= 9.0 {
            let l = fuente(m, &esc(glifo_tipo(n.tipo)), &format!("{FUENTE_ICONOS} {:.1}", (r * 0.85).max(7.0)), None);
            let (w, h) = l.pixel_size();
            texto(s, &l, x - w as f64 / 2.0, y - h as f64 / 2.0, OSCURO, 0.85);
        }
        if r <= 2.0 {
            continue;
        }
        let p = n.hacia;
        let dist = (p.0 * p.0 + p.1 * p.1).sqrt();
        let exterior = topo > 0.5 && dist > 0.8;
        let resaltado = n.hov > 0.05 || n.selv > 0.05 || n.centro;
        if muchos && !exterior && !resaltado {
            continue;
        }
        let a = (0.62 + 0.38 * n.hov.max(n.selv)) * if muchos && !resaltado { 0.85 } else { 1.0 };
        let l = fuente(m, &esc(&n.etiqueta), &format!("{FUENTE} Bold 8.5"), Some(150.0));
        let (w, h) = l.pixel_size();
        let (w, h) = (w as f64, h as f64);
        let orbita = r + if n.abiertos.is_empty() { 8.0 } else { 14.0 };
        if exterior && !resaltado {
            let ang = p.1.atan2(p.0);
            let (ax, ay) = (x + ang.cos() * orbita, y + ang.sin() * orbita);
            let lx = if ang.cos() >= 0.0 { ax } else { ax - w };
            texto(s, &l, lx, ay - h / 2.0, TEXTO, a);
        } else {
            texto(s, &l, x - w / 2.0, y + orbita, TEXTO, a);
        }
    }

    // Indicadores
    if rv > 0.02 {
        let l = fuente(m, &format!("<b>BARRIDO</b>  {} %", dec(d.progreso, 0)), &format!("{FUENTE} 9"), None);
        texto(s, &l, 18.0, 14.0, TURQUESA, 0.9 * rv);
        let l = fuente(m, &format!("{} equipos", d.nodos.len()), &format!("{FUENTE} 9"), None);
        texto(s, &l, 18.0, 32.0, TEXTO, 0.55 * rv);
    }
    if d.terminado && d.nodos.is_empty() {
        let l = fuente(m, "No se encontró ningún equipo activo", &format!("{FUENTE} Bold 11"), None);
        let (w, h) = l.pixel_size();
        texto(s, &l, cx - w as f64 / 2.0, cy - h as f64 / 2.0 + 34.0, TEXTO, 0.6);
    }
    // Leyenda de tipos presentes
    if topo > 0.02 && !d.nodos.is_empty() {
        let mut tipos: Vec<Tipo> = vec![];
        for n in &d.nodos {
            if !tipos.contains(&n.tipo) {
                tipos.push(n.tipo);
            }
        }
        // Fila (con salto de línea) en la parte superior
        let (mut x, mut y) = (18.0, 12.0);
        let mut puestos = vec![];
        for tp in &tipos {
            let l = fuente(m, nombre_tipo(*tp), &format!("{FUENTE} 8.5"), None);
            let w = l.pixel_size().0 as f64 + 30.0;
            if x + w > ww - 12.0 && x > 18.0 {
                x = 18.0;
                y += 17.0;
            }
            puestos.push((l, *tp, x, y));
            x += w;
        }
        let cr = s.append_cairo(&graphene::Rect::new(0.0, 0.0, ww as f32, hh as f32));
        for (_, tp, x, y) in &puestos {
            let c = color_tipo(*tp);
            cr.arc(x + 4.0, y + 8.0, 4.0, 0.0, TAU);
            cr.set_source_rgba(c.0, c.1, c.2, topo);
            let _ = cr.fill();
        }
        drop(cr);
        for (l, _, x, y) in &puestos {
            texto(s, l, x + 13.0, *y, TEXTO, 0.65 * topo);
        }
    }

    // Tooltip de cristal
    if let (Some(i), Some((mx, my))) = (d.hover, d.raton) {
        if let Some(n) = d.nodos.get(i) {
            let titulo = if n.nombre.is_empty() { n.ip.clone() } else { n.nombre.clone() };
            let mut cuerpo = format!("<span size='large' weight='bold'>{}</span>\n<span alpha='60%'>{} · {}</span>", esc(&titulo), esc(&n.ip), nombre_tipo(n.tipo));
            if !n.mac.is_empty() {
                cuerpo.push_str(&format!("\n<span alpha='60%'>MAC</span>  {}", esc(&n.mac)));
                if !n.fabricante.is_empty() {
                    cuerpo.push_str(&format!("\n<span alpha='60%'>Fab.</span> {}", esc(&n.fabricante)));
                }
            }
            if !n.so.is_empty() {
                cuerpo.push_str(&format!("\n<span alpha='60%'>SO</span>   {}", esc(&n.so)));
            }
            if n.abiertos.is_empty() {
                cuerpo.push_str("\n<span alpha='60%'>Sin puertos abiertos detectados</span>");
            } else {
                cuerpo.push_str(&format!("\n<span color='#a6e3a1' weight='bold'>{} abiertos</span>", n.abiertos.len()));
                for (num, sv, _) in n.abiertos.iter().take(6) {
                    cuerpo.push_str(&format!("\n  <span color='#a6e3a1'>●</span> {num:<5} {}", esc(sv)));
                }
                if n.abiertos.len() > 6 {
                    cuerpo.push_str(&format!("\n  <span alpha='60%'>y {} más…</span>", n.abiertos.len() - 6));
                }
            }
            let l = fuente(m, &cuerpo, &format!("{FUENTE} 9"), None);
            let (w, h) = l.pixel_size();
            let (bw, bh) = (w as f64 + 28.0, h as f64 + 22.0);
            let mut bx = mx + 18.0;
            let mut by = my + 14.0;
            if bx + bw > ww - 8.0 {
                bx = mx - bw - 14.0;
            }
            if by + bh > hh - 8.0 {
                by = (hh - bh - 8.0).max(8.0);
            }
            bx = bx.max(8.0);
            let cr = s.append_cairo(&graphene::Rect::new(0.0, 0.0, ww as f32, hh as f32));
            cristal(&cr, bx, by, bw, bh, 14.0, color_tipo(n.tipo));
            drop(cr);
            texto(s, &l, bx + 14.0, by + 11.0, TEXTO, 1.0);
        }
    }
}

// ══ Interfaz ═════════════════════════════════════════════════════════════════

fn etiqueta(t: &str, clases: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(t));
    for c in clases {
        l.add_css_class(c);
    }
    l
}
fn marcado(t: &str, clases: &[&str]) -> gtk::Label {
    let l = etiqueta("", clases);
    l.set_markup(t);
    l
}
fn icono(g: &str, clases: &[&str]) -> gtk::Label {
    let l = etiqueta(g, clases);
    l.add_css_class("esc-icono");
    l
}
fn caja(o: gtk::Orientation, sp: i32, clases: &[&str]) -> gtk::Box {
    let b = gtk::Box::new(o, sp);
    for c in clases {
        b.add_css_class(c);
    }
    b
}
fn hcaja(sp: i32, clases: &[&str]) -> gtk::Box {
    caja(gtk::Orientation::Horizontal, sp, clases)
}
fn vcaja(sp: i32, clases: &[&str]) -> gtk::Box {
    caja(gtk::Orientation::Vertical, sp, clases)
}
fn boton(g: &str, t: &str, clases: &[&str]) -> gtk::Button {
    let b = gtk::Button::new();
    let h = hcaja(8, &[]);
    if !g.is_empty() {
        h.append(&icono(g, &[]));
    }
    if !t.is_empty() {
        h.append(&etiqueta(t, &[]));
    }
    b.set_child(Some(&h));
    for c in clases {
        b.add_css_class(c);
    }
    b
}
fn hueco() -> gtk::Box {
    let b = hcaja(0, &[]);
    b.set_hexpand(true);
    b
}
fn cabecera_seccion(n: &str, titulo: &str, sub: &str) -> gtk::Box {
    let h = hcaja(10, &["esc-seccion"]);
    h.append(&etiqueta(n, &["esc-seccion-num"]));
    h.append(&etiqueta(titulo, &["esc-seccion-titulo"]));
    let s = etiqueta(sub, &["esc-seccion-sub"]);
    s.set_valign(gtk::Align::Baseline);
    h.append(&s);
    h
}
fn chip_opcion(g: &str, t: &str, bandera: &str) -> gtk::ToggleButton {
    let b = gtk::ToggleButton::new();
    b.add_css_class("esc-chip");
    b.add_css_class("esc-conmutador");
    let h = hcaja(8, &[]);
    h.append(&icono(g, &["esc-chip-icono"]));
    h.append(&etiqueta(t, &[]));
    if !bandera.is_empty() {
        h.append(&etiqueta(bandera, &["esc-bandera"]));
    }
    b.set_child(Some(&h));
    b
}
fn limpiar(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}
fn texto_estado(e: &str) -> &'static str {
    match e {
        "open" => "abierto",
        "closed" => "cerrado",
        "filtered" => "filtrado",
        "open|filtered" => "abierto|filtrado",
        "closed|filtered" => "cerrado|filtrado",
        "unfiltered" => "sin filtrar",
        _ => "desconocido",
    }
}
fn clase_estado(e: &str) -> &'static str {
    match e {
        "open" => "esc-abierto",
        "closed" => "esc-cerrado",
        _ => "esc-filtrado",
    }
}

/// Número grande que sube con animación
struct Contador {
    lbl: gtk::Label,
    valor: Cell<f64>,
    desde: Cell<f64>,
    hacia: Cell<f64>,
    t0: Cell<f64>,
    fmt: fn(f64) -> String,
    activo: Cell<bool>,
}

impl Contador {
    fn nuevo(titulo: &str, color: &str, glifo: &str, fmt: fn(f64) -> String) -> (Rc<Self>, gtk::Box) {
        let caja = vcaja(2, &["esc-cifra", color]);
        let cab = hcaja(6, &[]);
        cab.append(&icono(glifo, &["esc-cifra-icono"]));
        cab.append(&etiqueta(titulo, &["esc-cifra-titulo"]));
        let lbl = etiqueta(&fmt(0.0), &["esc-cifra-num"]);
        lbl.set_xalign(0.0);
        caja.append(&cab);
        caja.append(&lbl);
        caja.set_hexpand(true);
        (Rc::new(Contador { lbl, valor: Cell::new(0.0), desde: Cell::new(0.0), hacia: Cell::new(0.0), t0: Cell::new(0.0), fmt, activo: Cell::new(false) }), caja)
    }
    fn poner(self: &Rc<Self>, v: f64) {
        if (v - self.hacia.get()).abs() < 1e-9 {
            return;
        }
        self.desde.set(self.valor.get());
        self.hacia.set(v);
        self.t0.set(ahora());
        if self.activo.replace(true) {
            return;
        }
        let yo = self.clone();
        self.lbl.add_tick_callback(move |_, _| {
            let k = ((ahora() - yo.t0.get()) / 0.8).min(1.0);
            let v = yo.desde.get() + (yo.hacia.get() - yo.desde.get()) * ease_out_cubic(k);
            yo.valor.set(v);
            yo.lbl.set_text(&(yo.fmt)(v));
            if k >= 1.0 {
                yo.activo.set(false);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }
    fn fijar(&self, v: f64) {
        self.valor.set(v);
        self.desde.set(v);
        self.hacia.set(v);
        self.lbl.set_text(&(self.fmt)(v));
    }
}

fn fmt_entero(v: f64) -> String {
    format!("{:.0}", v.round())
}

struct Vista {
    ent: Entorno,
    nmap: bool,
    opc: RefCell<Opciones>,
    equipos: RefCell<Vec<Equipo>>,
    sel: RefCell<Option<String>>,
    firma_panel: RefCell<String>,
    escaneando: Cell<bool>,
    ctl: RefCell<Option<Arc<Control>>>,
    inicio: Cell<Option<Instant>>,
    duracion: Cell<f64>,
    fecha: RefCell<String>,
    xml: RefCell<Option<String>>,
    comando: RefCell<String>,
    objetivo: RefCell<String>,
    motor: Cell<&'static str>,
    tabla_programada: Cell<bool>,
    toast_gen: Cell<u32>,
    raiz: gtk::Overlay,
    pila: gtk::Stack,
    seg_config: gtk::ToggleButton,
    seg_result: gtk::ToggleButton,
    chips_red: Vec<(gtk::Button, String)>,
    entrada: gtk::Entry,
    tarjetas: Vec<gtk::Button>,
    tiempos: Vec<gtk::ToggleButton>,
    t_ping: gtk::ToggleButton,
    t_ver: gtk::ToggleButton,
    t_so: gtk::ToggleButton,
    t_traza: gtk::ToggleButton,
    e_puertos: gtk::Entry,
    e_scripts: gtk::Entry,
    lbl_cmd: gtk::Label,
    lbl_motor: gtk::Label,
    btn_copiar_cmd: gtk::Button,
    btn_escanear: gtk::Button,
    mapa: Mapa,
    pila_res: gtk::Stack,
    seg_mapa: gtk::ToggleButton,
    seg_tabla: gtk::ToggleButton,
    lista: gtk::ListBox,
    panel: gtk::Revealer,
    panel_caja: gtk::Box,
    c_equipos: Rc<Contador>,
    c_puertos: Rc<Contador>,
    c_servicios: Rc<Contador>,
    c_duracion: Rc<Contador>,
    caja_estado: gtk::Box,
    ico_fase: gtk::Label,
    barra: gtk::ProgressBar,
    lbl_fase: gtk::Label,
    btn_cancelar: gtk::Button,
    btn_repetir: gtk::Button,
    btn_json: gtk::Button,
    btn_xml: gtk::Button,
    btn_nuevo: gtk::Button,
    toast: gtk::Revealer,
    toast_lbl: gtk::Label,
}

/// Vista completa del escáner, lista para una página de `gtk::Stack`
pub fn vista() -> gtk::Widget {
    // La tabla de fabricantes se carga en segundo plano
    std::thread::spawn(|| {
        tabla_oui();
    });
    let v = Vista::construir(detectar_entorno(), hay_nmap());
    v.conectar();
    v.actualizar_comando();
    // La vista vive lo mismo que su widget raíz (los manejadores solo guardan referencias débiles)
    let vivo = RefCell::new(Some(v.clone()));
    v.raiz.connect_destroy(move |_| {
        if let Some(v) = vivo.borrow_mut().take() {
            if let Some(c) = v.ctl.borrow().as_ref() {
                c.cancelar.store(true, Ordering::SeqCst);
            }
        }
    });
    v.raiz.clone().upcast()
}

impl Vista {
    fn construir(ent: Entorno, nmap: bool) -> Rc<Vista> {
        let objetivo = ent.redes.first().map(|r| r.0.clone()).unwrap_or_else(|| "127.0.0.1".into());
        let opc = Opciones { perfil: 1, tiempo: 4, sin_ping: false, versiones: false, so: false, traza: false, puertos: String::new(), scripts: String::new(), objetivo };

        let raiz = gtk::Overlay::new();
        raiz.add_css_class("esc-vista");
        raiz.set_hexpand(true);
        raiz.set_vexpand(true);
        let principal = vcaja(14, &["esc-raiz"]);
        raiz.set_child(Some(&principal));

        // ── Cabecera ──
        let cab = hcaja(14, &["esc-cabecera"]);
        let logo = icono("\u{f05b}", &["esc-logo"]);
        logo.set_valign(gtk::Align::Center);
        cab.append(&logo);
        let tit = vcaja(2, &[]);
        let t1 = etiqueta("Escáner de red", &["esc-titulo"]);
        t1.set_xalign(0.0);
        let t2 = etiqueta("Descubre equipos, puertos y servicios de tu red", &["esc-sub"]);
        t2.set_xalign(0.0);
        tit.append(&t1);
        tit.append(&t2);
        tit.set_valign(gtk::Align::Center);
        cab.append(&tit);
        cab.append(&hueco());
        let seg = hcaja(0, &["esc-segmento"]);
        let seg_config = gtk::ToggleButton::new();
        seg_config.set_child(Some(&{
            let h = hcaja(8, &[]);
            h.append(&icono("\u{f1de}", &[]));
            h.append(&etiqueta("Configurar", &[]));
            h
        }));
        let seg_result = gtk::ToggleButton::new();
        seg_result.set_child(Some(&{
            let h = hcaja(8, &[]);
            h.append(&icono("\u{f080}", &[]));
            h.append(&etiqueta("Resultados", &[]));
            h
        }));
        seg_result.set_group(Some(&seg_config));
        seg_config.set_active(true);
        seg_result.set_sensitive(false);
        for b in [&seg_config, &seg_result] {
            b.add_css_class("esc-seg");
            seg.append(b);
        }
        seg.set_valign(gtk::Align::Center);
        cab.append(&seg);
        principal.append(&cab);

        // ── Aviso sin nmap ──
        if !nmap {
            let av = hcaja(10, &["esc-aviso"]);
            av.append(&icono("\u{f071}", &["esc-aviso-icono"]));
            let l = marcado(
                "<b>nmap no está instalado</b>: usando el motor interno (instálalo con <tt>sudo apt install nmap</tt> para todas las opciones)",
                &[],
            );
            l.set_wrap(true);
            l.set_xalign(0.0);
            l.set_hexpand(true);
            av.append(&l);
            let cp = boton("\u{f0c5}", "Copiar orden", &["esc-boton", "esc-boton-mini"]);
            cp.connect_clicked(|b| b.clipboard().set_text("sudo apt install nmap"));
            av.append(&cp);
            principal.append(&av);
        }

        let pila = gtk::Stack::new();
        pila.set_hhomogeneous(false);
        pila.set_vhomogeneous(false);
        pila.set_transition_type(gtk::StackTransitionType::SlideLeftRight);
        pila.set_transition_duration(320);
        pila.set_vexpand(true);
        principal.append(&pila);

        // ══ Página de configuración ══
        let pag_cfg = vcaja(14, &[]);
        let desliz = gtk::ScrolledWindow::new();
        desliz.set_hscrollbar_policy(gtk::PolicyType::Never);
        desliz.set_vexpand(true);
        let cont = vcaja(14, &["esc-contenido"]);
        desliz.set_child(Some(&cont));
        pag_cfg.append(&desliz);

        // 1 · Objetivo
        cont.append(&cabecera_seccion("1", "Objetivo", "una red detectada o lo que quieras escribir"));
        let flujo_red = gtk::FlowBox::new();
        flujo_red.set_selection_mode(gtk::SelectionMode::None);
        flujo_red.set_max_children_per_line(8);
        flujo_red.set_column_spacing(10);
        flujo_red.set_row_spacing(10);
        flujo_red.add_css_class("esc-flujo");
        flujo_red.set_halign(gtk::Align::Start);
        let mut chips_red = vec![];
        let mut meter_chip = |g: &str, valor: String, detalle: &str| {
            let b = gtk::Button::new();
            b.add_css_class("esc-chip");
            b.add_css_class("esc-red");
            let h = hcaja(10, &[]);
            h.append(&icono(g, &["esc-chip-icono"]));
            h.append(&marcado(&format!("<b>{}</b>  <span alpha='55%'>· {}</span>", esc(&valor), esc(detalle)), &[]));
            b.set_child(Some(&h));
            flujo_red.insert(&b, -1);
            chips_red.push((b, valor));
        };
        for (cidr, dev) in &ent.redes {
            meter_chip("\u{f0e8}", cidr.clone(), dev);
        }
        if let Some((g, _)) = &ent.puerta {
            meter_chip("\u{f0ac}", g.to_string(), "puerta de enlace");
        }
        meter_chip("\u{f108}", "127.0.0.1".into(), "este equipo");
        cont.append(&flujo_red);
        let entrada = gtk::Entry::new();
        entrada.add_css_class("esc-entrada");
        entrada.add_css_class("esc-entrada-grande");
        entrada.set_placeholder_text(Some("IP, nombre, rango (10.0.0.1-50) o red CIDR (192.168.1.0/24)"));
        entrada.set_text(&opc.objetivo);
        cont.append(&entrada);

        // 2 · Perfil
        cont.append(&cabecera_seccion("2", "Tipo de escaneo", "doble clic en una tarjeta para lanzarlo"));
        let flujo = gtk::FlowBox::new();
        flujo.set_selection_mode(gtk::SelectionMode::None);
        flujo.set_homogeneous(true);
        flujo.set_min_children_per_line(2);
        flujo.set_max_children_per_line(5);
        flujo.set_column_spacing(12);
        flujo.set_row_spacing(12);
        flujo.add_css_class("esc-flujo");
        let mut tarjetas = vec![];
        for p in PERFILES.iter() {
            let b = gtk::Button::new();
            b.add_css_class("esc-perfil");
            let v = vcaja(6, &[]);
            let arriba = hcaja(6, &[]);
            let ic = icono(p.icono, &["esc-perfil-icono", p.color]);
            arriba.append(&ic);
            arriba.append(&hueco());
            if p.root {
                let i = etiqueta("root", &["esc-insignia"]);
                i.set_valign(gtk::Align::Start);
                arriba.append(&i);
            }
            if !p.interno && !nmap {
                let i = etiqueta("nmap", &["esc-insignia", "esc-insignia-falta"]);
                i.set_valign(gtk::Align::Start);
                arriba.append(&i);
            }
            arriba.set_valign(gtk::Align::Start);
            v.append(&arriba);
            let n = etiqueta(p.nombre, &["esc-perfil-nombre"]);
            n.set_xalign(0.0);
            v.append(&n);
            let d = etiqueta(p.desc, &["esc-perfil-desc"]);
            d.set_xalign(0.0);
            d.set_wrap(true);
            d.set_lines(2);
            d.set_max_width_chars(22);
            d.set_ellipsize(pango::EllipsizeMode::End);
            d.set_vexpand(true);
            d.set_valign(gtk::Align::Start);
            v.append(&d);
            let a = etiqueta(&p.args.join(" "), &["esc-perfil-args"]);
            a.set_xalign(0.0);
            v.append(&a);
            b.set_child(Some(&v));
            b.set_size_request(190, 132);
            if !p.interno && !nmap {
                b.set_sensitive(false);
                b.set_tooltip_text(Some("Necesita nmap instalado"));
            }
            flujo.insert(&b, -1);
            tarjetas.push(b);
        }
        cont.append(&flujo);

        // 3 · Ajustes finos
        cont.append(&cabecera_seccion("3", "Ajustes finos", "opcional"));
        let ajustes = vcaja(14, &["esc-tarjeta", "esc-ajustes"]);
        let fila_t = hcaja(14, &[]);
        let lt = etiqueta("Velocidad", &["esc-campo"]);
        lt.set_size_request(96, -1);
        lt.set_xalign(0.0);
        fila_t.append(&lt);
        let seg_t = hcaja(0, &["esc-segmento", "esc-tiempos"]);
        let mut tiempos: Vec<gtk::ToggleButton> = vec![];
        for (i, (t, n)) in TIEMPOS.iter().enumerate() {
            let b = gtk::ToggleButton::new();
            b.add_css_class("esc-seg");
            let v = vcaja(0, &[]);
            v.append(&etiqueta(t, &["esc-tiempo-t"]));
            v.append(&etiqueta(n, &["esc-tiempo-n"]));
            b.set_child(Some(&v));
            if let Some(p) = tiempos.first() {
                b.set_group(Some(p));
            }
            b.set_active(i as u8 == opc.tiempo);
            seg_t.append(&b);
            tiempos.push(b);
        }
        fila_t.append(&seg_t);
        ajustes.append(&fila_t);
        let fila_o = hcaja(14, &[]);
        let lo = etiqueta("Opciones", &["esc-campo"]);
        lo.set_size_request(96, -1);
        lo.set_xalign(0.0);
        fila_o.append(&lo);
        let flujo_o = gtk::FlowBox::new();
        flujo_o.set_selection_mode(gtk::SelectionMode::None);
        flujo_o.set_max_children_per_line(6);
        flujo_o.set_column_spacing(8);
        flujo_o.set_row_spacing(8);
        flujo_o.set_hexpand(true);
        flujo_o.set_halign(gtk::Align::Start);
        flujo_o.add_css_class("esc-flujo");
        let t_ping = chip_opcion("\u{f070}", "Sin ping", "-Pn");
        let t_ver = chip_opcion("\u{f02b}", "Versiones", "-sV");
        let t_so = chip_opcion("\u{f2db}", "Sistema operativo", "-O");
        let t_traza = chip_opcion("\u{f126}", "Traceroute", "--traceroute");
        for t in [&t_ping, &t_ver, &t_so, &t_traza] {
            flujo_o.insert(t, -1);
        }
        if !nmap {
            for t in [&t_so, &t_traza] {
                t.set_sensitive(false);
                t.set_tooltip_text(Some("Necesita nmap instalado"));
            }
            t_ver.set_tooltip_text(Some("Con el motor interno: captura de banners"));
        }
        fila_o.append(&flujo_o);
        ajustes.append(&fila_o);
        let fila_e = hcaja(14, &[]);
        let lp = etiqueta("Puertos", &["esc-campo"]);
        lp.set_size_request(96, -1);
        lp.set_xalign(0.0);
        fila_e.append(&lp);
        let e_puertos = gtk::Entry::new();
        e_puertos.add_css_class("esc-entrada");
        e_puertos.set_placeholder_text(Some("p. ej. 22,80,443 o 1-1024 (sustituye a los del perfil)"));
        e_puertos.set_hexpand(true);
        fila_e.append(&e_puertos);
        let ls = etiqueta("Scripts", &["esc-campo"]);
        fila_e.append(&ls);
        let e_scripts = gtk::Entry::new();
        e_scripts.add_css_class("esc-entrada");
        e_scripts.set_placeholder_text(Some("NSE: default,safe…"));
        e_scripts.set_hexpand(true);
        if !nmap {
            e_scripts.set_sensitive(false);
        }
        fila_e.append(&e_scripts);
        ajustes.append(&fila_e);
        cont.append(&ajustes);

        // Barra de orden y botón de lanzar
        let barra_cmd = hcaja(14, &["esc-barra-cmd"]);
        barra_cmd.append(&icono("\u{f120}", &["esc-cmd-icono"]));
        let vc = vcaja(3, &[]);
        vc.set_hexpand(true);
        vc.set_valign(gtk::Align::Center);
        let lbl_cmd = etiqueta("", &["esc-comando"]);
        lbl_cmd.set_xalign(0.0);
        lbl_cmd.set_selectable(true);
        lbl_cmd.set_wrap(true);
        lbl_cmd.set_wrap_mode(pango::WrapMode::WordChar);
        let lbl_motor = etiqueta("", &["esc-motor"]);
        lbl_motor.set_xalign(0.0);
        vc.append(&lbl_cmd);
        vc.append(&lbl_motor);
        barra_cmd.append(&vc);
        let btn_copiar_cmd = boton("\u{f0c5}", "", &["esc-boton", "esc-boton-icono"]);
        btn_copiar_cmd.set_tooltip_text(Some("Copiar la orden"));
        btn_copiar_cmd.set_valign(gtk::Align::Center);
        barra_cmd.append(&btn_copiar_cmd);
        let btn_escanear = boton("\u{f04b}", "Escanear", &["esc-primario"]);
        btn_escanear.set_valign(gtk::Align::Center);
        barra_cmd.append(&btn_escanear);
        pag_cfg.append(&barra_cmd);
        pila.add_named(&pag_cfg, Some("config"));

        // ══ Página de resultados ══
        let pag_res = vcaja(12, &[]);
        let caja_estado = hcaja(14, &["esc-tarjeta", "esc-estado"]);
        let ico_fase = icono("\u{f110}", &["esc-fase-icono"]);
        caja_estado.append(&ico_fase);
        let vf = vcaja(6, &[]);
        vf.set_hexpand(true);
        vf.set_valign(gtk::Align::Center);
        let lbl_fase = etiqueta("Preparado", &["esc-fase"]);
        lbl_fase.set_xalign(0.0);
        lbl_fase.set_ellipsize(pango::EllipsizeMode::End);
        let barra = gtk::ProgressBar::new();
        barra.add_css_class("esc-progreso");
        vf.append(&lbl_fase);
        vf.append(&barra);
        caja_estado.append(&vf);
        let btn_cancelar = boton("\u{f04d}", "Cancelar", &["esc-boton", "esc-peligro"]);
        let btn_repetir = boton("\u{f01e}", "Repetir", &["esc-boton"]);
        let btn_json = boton("\u{f019}", "JSON", &["esc-boton"]);
        let btn_xml = boton("\u{f019}", "XML", &["esc-boton"]);
        let btn_nuevo = boton("\u{f067}", "Nuevo", &["esc-boton"]);
        btn_json.set_tooltip_text(Some("Exportar resultados en JSON"));
        btn_xml.set_tooltip_text(Some("Exportar resultados en XML (formato nmap)"));
        for b in [&btn_cancelar, &btn_repetir, &btn_json, &btn_xml, &btn_nuevo] {
            b.set_valign(gtk::Align::Center);
            caja_estado.append(b);
        }
        let seg_v = hcaja(0, &["esc-segmento"]);
        seg_v.set_valign(gtk::Align::Center);
        let seg_mapa = gtk::ToggleButton::new();
        seg_mapa.set_child(Some(&icono("\u{f192}", &[])));
        seg_mapa.set_tooltip_text(Some("Mapa"));
        let seg_tabla = gtk::ToggleButton::new();
        seg_tabla.set_child(Some(&icono("\u{f03a}", &[])));
        seg_tabla.set_tooltip_text(Some("Tabla"));
        seg_tabla.set_group(Some(&seg_mapa));
        seg_mapa.set_active(true);
        for b in [&seg_mapa, &seg_tabla] {
            b.add_css_class("esc-seg");
            seg_v.append(b);
        }
        caja_estado.append(&seg_v);
        pag_res.append(&caja_estado);

        let cifras = hcaja(12, &["esc-cifras"]);
        cifras.set_homogeneous(true);
        let (c_equipos, w1) = Contador::nuevo("Equipos activos", "esc-cifra-verde", "\u{f108}", fmt_entero);
        let (c_puertos, w2) = Contador::nuevo("Puertos abiertos", "esc-cifra-azul", "\u{f1e6}", fmt_entero);
        let (c_servicios, w3) = Contador::nuevo("Servicios distintos", "esc-cifra-malva", "\u{f085}", fmt_entero);
        let (c_duracion, w4) = Contador::nuevo("Duración", "esc-cifra-melocoton", "\u{f017}", fmt_dur);
        for w in [&w1, &w2, &w3, &w4] {
            cifras.append(w);
        }
        pag_res.append(&cifras);

        let cuerpo = hcaja(0, &[]);
        cuerpo.set_vexpand(true);
        let marco = vcaja(0, &["esc-tarjeta", "esc-lienzo"]);
        marco.set_hexpand(true);
        marco.set_overflow(gtk::Overflow::Hidden);
        let pila_res = gtk::Stack::new();
        pila_res.set_transition_type(gtk::StackTransitionType::Crossfade);
        pila_res.set_transition_duration(220);
        pila_res.set_vexpand(true);
        let mapa = Mapa::nuevo();
        pila_res.add_named(&mapa, Some("mapa"));
        let vt = vcaja(0, &[]);
        let cab_t = hcaja(12, &["esc-tabla-cab"]);
        for (t, ancho, exp) in [("", 34, false), ("IP", 130, false), ("Nombre", 0, true), ("Fabricante", 150, false), ("Sistema", 120, false), ("Puertos abiertos", 200, false)] {
            let l = etiqueta(t, &[]);
            l.set_xalign(0.0);
            l.set_size_request(ancho, -1);
            l.set_hexpand(exp);
            cab_t.append(&l);
        }
        vt.append(&cab_t);
        let lista = gtk::ListBox::new();
        lista.add_css_class("esc-lista");
        lista.set_selection_mode(gtk::SelectionMode::Single);
        let dt = gtk::ScrolledWindow::new();
        dt.set_hscrollbar_policy(gtk::PolicyType::Never);
        dt.set_vexpand(true);
        dt.set_child(Some(&lista));
        vt.append(&dt);
        pila_res.add_named(&vt, Some("tabla"));
        marco.append(&pila_res);
        cuerpo.append(&marco);

        let panel = gtk::Revealer::new();
        panel.set_transition_type(gtk::RevealerTransitionType::SlideLeft);
        panel.set_transition_duration(340);
        panel.set_reveal_child(false);
        let dp = gtk::ScrolledWindow::new();
        dp.set_hscrollbar_policy(gtk::PolicyType::Never);
        dp.set_size_request(370, -1);
        dp.set_margin_start(12);
        dp.add_css_class("esc-tarjeta");
        dp.add_css_class("esc-panel-marco");
        let panel_caja = vcaja(14, &["esc-panel"]);
        dp.set_child(Some(&panel_caja));
        panel.set_child(Some(&dp));
        cuerpo.append(&panel);
        pag_res.append(&cuerpo);
        pila.add_named(&pag_res, Some("resultados"));
        pila.set_visible_child_name("config");

        // Aviso flotante
        let toast = gtk::Revealer::new();
        toast.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        toast.set_transition_duration(260);
        toast.set_halign(gtk::Align::Center);
        toast.set_valign(gtk::Align::End);
        toast.set_margin_bottom(28);
        toast.set_can_target(false);
        let toast_lbl = etiqueta("", &["esc-toast"]);
        toast.set_child(Some(&toast_lbl));
        raiz.add_overlay(&toast);

        Rc::new(Vista {
            ent,
            nmap,
            opc: RefCell::new(opc),
            equipos: RefCell::new(vec![]),
            sel: RefCell::new(None),
            firma_panel: RefCell::new(String::new()),
            escaneando: Cell::new(false),
            ctl: RefCell::new(None),
            inicio: Cell::new(None),
            duracion: Cell::new(0.0),
            fecha: RefCell::new(String::new()),
            xml: RefCell::new(None),
            comando: RefCell::new(String::new()),
            objetivo: RefCell::new(String::new()),
            motor: Cell::new("interno"),
            tabla_programada: Cell::new(false),
            toast_gen: Cell::new(0),
            raiz,
            pila,
            seg_config,
            seg_result,
            chips_red,
            entrada,
            tarjetas,
            tiempos,
            t_ping,
            t_ver,
            t_so,
            t_traza,
            e_puertos,
            e_scripts,
            lbl_cmd,
            lbl_motor,
            btn_copiar_cmd,
            btn_escanear,
            mapa,
            pila_res,
            seg_mapa,
            seg_tabla,
            lista,
            panel,
            panel_caja,
            c_equipos,
            c_puertos,
            c_servicios,
            c_duracion,
            caja_estado,
            ico_fase,
            barra,
            lbl_fase,
            btn_cancelar,
            btn_repetir,
            btn_json,
            btn_xml,
            btn_nuevo,
            toast,
            toast_lbl,
        })
    }

    fn conectar(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        let con = move |f: &dyn Fn(&Rc<Vista>)| {
            if let Some(v) = w.upgrade() {
                f(&v);
            }
        };
        let con = Rc::new(con);
        macro_rules! al {
            ($sig:ident, $obj:expr, |$v:ident| $cuerpo:expr) => {{
                let c = con.clone();
                $obj.$sig(move |_| c(&|$v: &Rc<Vista>| $cuerpo));
            }};
        }

        al!(connect_toggled, self.seg_config, |v| if v.seg_config.is_active() { v.pila.set_visible_child_name("config") });
        al!(connect_toggled, self.seg_result, |v| if v.seg_result.is_active() { v.pila.set_visible_child_name("resultados") });
        for (b, valor) in &self.chips_red {
            let c = con.clone();
            let valor = valor.clone();
            b.connect_clicked(move |_| {
                let valor = valor.clone();
                c(&move |v: &Rc<Vista>| {
                    v.entrada.set_text(&valor);
                    v.entrada.set_position(-1);
                })
            });
        }
        al!(connect_changed, self.entrada, |v| {
            v.opc.borrow_mut().objetivo = v.entrada.text().trim().to_string();
            v.actualizar_comando();
        });
        al!(connect_activate, self.entrada, |v| v.lanzar());
        for (i, b) in self.tarjetas.iter().enumerate() {
            let c = con.clone();
            b.connect_clicked(move |_| {
                c(&move |v: &Rc<Vista>| {
                    v.opc.borrow_mut().perfil = i;
                    v.actualizar_comando();
                })
            });
            let doble = gtk::GestureClick::new();
            doble.set_propagation_phase(gtk::PropagationPhase::Capture);
            let c = con.clone();
            doble.connect_pressed(move |_, n, _, _| {
                if n == 2 {
                    c(&move |v: &Rc<Vista>| {
                        v.opc.borrow_mut().perfil = i;
                        v.actualizar_comando();
                        v.lanzar();
                    })
                }
            });
            b.add_controller(doble);
        }
        for (i, b) in self.tiempos.iter().enumerate() {
            let c = con.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    c(&move |v: &Rc<Vista>| {
                        v.opc.borrow_mut().tiempo = i as u8;
                        v.actualizar_comando();
                    })
                }
            });
        }
        al!(connect_toggled, self.t_ping, |v| {
            v.opc.borrow_mut().sin_ping = v.t_ping.is_active();
            v.actualizar_comando();
        });
        al!(connect_toggled, self.t_ver, |v| {
            v.opc.borrow_mut().versiones = v.t_ver.is_active();
            v.actualizar_comando();
        });
        al!(connect_toggled, self.t_so, |v| {
            v.opc.borrow_mut().so = v.t_so.is_active();
            v.actualizar_comando();
        });
        al!(connect_toggled, self.t_traza, |v| {
            v.opc.borrow_mut().traza = v.t_traza.is_active();
            v.actualizar_comando();
        });
        al!(connect_changed, self.e_puertos, |v| {
            v.opc.borrow_mut().puertos = v.e_puertos.text().trim().to_string();
            v.actualizar_comando();
        });
        al!(connect_activate, self.e_puertos, |v| v.lanzar());
        al!(connect_changed, self.e_scripts, |v| {
            v.opc.borrow_mut().scripts = v.e_scripts.text().trim().to_string();
            v.actualizar_comando();
        });
        al!(connect_clicked, self.btn_copiar_cmd, |v| {
            v.raiz.clipboard().set_text(&v.lbl_cmd.text());
            v.aviso("\u{f00c}  Orden copiada");
        });
        al!(connect_clicked, self.btn_escanear, |v| v.lanzar());
        al!(connect_clicked, self.btn_repetir, |v| v.lanzar());
        al!(connect_clicked, self.btn_cancelar, |v| v.cancelar());
        al!(connect_clicked, self.btn_nuevo, |v| v.seg_config.set_active(true));
        al!(connect_clicked, self.btn_json, |v| v.exportar(false));
        al!(connect_clicked, self.btn_xml, |v| v.exportar(true));
        al!(connect_toggled, self.seg_mapa, |v| if v.seg_mapa.is_active() { v.pila_res.set_visible_child_name("mapa") });
        al!(connect_toggled, self.seg_tabla, |v| if v.seg_tabla.is_active() {
            v.reconstruir_tabla();
            v.pila_res.set_visible_child_name("tabla");
        });
        let c = con.clone();
        self.lista.connect_row_activated(move |_, fila| {
            let ip = fila.widget_name().to_string();
            c(&move |v: &Rc<Vista>| v.elegir(Some(ip.clone())));
        });
        let c = con.clone();
        self.mapa.al_elegir(move |ip| {
            c(&move |v: &Rc<Vista>| v.elegir(ip.clone()));
        });
        // Escape cierra el panel de detalle o cancela
        let teclas = gtk::EventControllerKey::new();
        let c = con.clone();
        teclas.connect_key_pressed(move |_, k, _, _| {
            if k == gdk::Key::Escape {
                let hecho = Rc::new(Cell::new(false));
                let h = hecho.clone();
                c(&move |v: &Rc<Vista>| {
                    if v.panel.reveals_child() {
                        v.elegir(None);
                        h.set(true);
                    }
                });
                if hecho.get() {
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        self.raiz.add_controller(teclas);
        self.estado_botones();
    }

    fn actualizar_comando(&self) {
        let o = self.opc.borrow().clone();
        self.lbl_cmd.set_text(&linea_comando(&o));
        let (_, root) = argumentos(&o);
        let motor = if self.nmap {
            if root && !es_root() { "Motor: nmap · pedirá contraseña de administrador (pkexec)".to_string() } else { "Motor: nmap".to_string() }
        } else {
            let t = o.tiempo.min(5) as usize;
            format!("Motor interno · conexión TCP · {} sondas simultáneas · espera {} ms", HILOS[t] * LOTE, ESPERA_MS[t])
        };
        self.lbl_motor.set_text(&motor);
        for (i, b) in self.tarjetas.iter().enumerate() {
            if i == o.perfil {
                b.add_css_class("esc-activo");
            } else {
                b.remove_css_class("esc-activo");
            }
        }
        for (b, valor) in &self.chips_red {
            if *valor == o.objetivo {
                b.add_css_class("esc-activo");
            } else {
                b.remove_css_class("esc-activo");
            }
        }
    }

    fn aviso(self: &Rc<Self>, t: &str) {
        self.toast_lbl.set_text(t);
        self.toast.set_reveal_child(true);
        let g = self.toast_gen.get().wrapping_add(1);
        self.toast_gen.set(g);
        let w = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(2200), move || {
            if let Some(v) = w.upgrade() {
                if v.toast_gen.get() == g {
                    v.toast.set_reveal_child(false);
                }
            }
        });
    }

    fn sacudir(&self, w: &impl IsA<gtk::Widget>) {
        let w = w.as_ref().clone();
        w.remove_css_class("esc-error");
        w.add_css_class("esc-error");
        w.grab_focus();
        glib::timeout_add_local_once(Duration::from_millis(700), move || w.remove_css_class("esc-error"));
    }

    fn estado_botones(&self) {
        let esc = self.escaneando.get();
        self.btn_cancelar.set_visible(esc);
        self.btn_repetir.set_visible(!esc && self.inicio.get().is_some());
        let hay = !esc && !self.equipos.borrow().is_empty();
        self.btn_json.set_visible(hay);
        self.btn_xml.set_visible(hay);
        self.btn_nuevo.set_visible(!esc);
        self.btn_escanear.set_sensitive(!esc);
        if esc {
            self.caja_estado.add_css_class("esc-escaneando");
            self.ico_fase.set_text("\u{f110}");
        } else {
            self.caja_estado.remove_css_class("esc-escaneando");
            let error = self.lbl_fase.has_css_class("esc-fase-error");
            self.ico_fase.set_text(if self.inicio.get().is_none() { "\u{f110}" } else if error { "\u{f071}" } else { "\u{f00c}" });
        }
        for c in ["esc-fase-ok", "esc-fase-mal"] {
            self.ico_fase.remove_css_class(c);
        }
        if !esc && self.inicio.get().is_some() {
            self.ico_fase.add_css_class(if self.lbl_fase.has_css_class("esc-fase-error") { "esc-fase-mal" } else { "esc-fase-ok" });
        }
    }

    // ── Escaneo ──

    fn lanzar(self: &Rc<Self>) {
        if self.escaneando.get() {
            self.seg_result.set_active(true);
            return;
        }
        let o = self.opc.borrow().clone();
        if o.objetivo.trim().is_empty() {
            self.seg_config.set_active(true);
            self.sacudir(&self.entrada);
            self.aviso("Indica un objetivo para escanear");
            return;
        }
        let (tx, rx) = async_channel::unbounded::<Evento>();
        let ctl = Arc::new(Control::default());
        if self.nmap {
            let (args, root) = argumentos(&o);
            let c = ctl.clone();
            std::thread::spawn(move || motor_nmap(args, root, tx, c));
            self.motor.set("nmap");
        } else {
            let plan = match plan_interno(&o) {
                Ok(p) => p,
                Err(e) => {
                    self.seg_config.set_active(true);
                    self.sacudir(if e.contains("Puerto") || e.contains("puertos") { &self.e_puertos } else { &self.entrada });
                    self.aviso(&e);
                    return;
                }
            };
            let ent = self.ent.clone();
            let c = ctl.clone();
            std::thread::spawn(move || motor_interno(plan, ent, tx, c));
            self.motor.set("interno");
        }
        *self.ctl.borrow_mut() = Some(ctl);
        *self.comando.borrow_mut() = linea_comando(&o);
        *self.objetivo.borrow_mut() = o.objetivo.clone();
        *self.fecha.borrow_mut() = glib::DateTime::now_local().ok().and_then(|d| d.format_iso8601().ok()).map(|s| s.to_string()).unwrap_or_default();
        *self.xml.borrow_mut() = None;
        self.equipos.borrow_mut().clear();
        self.elegir(None);
        self.escaneando.set(true);
        self.inicio.set(Some(Instant::now()));
        self.barra.set_fraction(0.0);
        self.lbl_fase.set_text("Preparando…");
        for c in [&self.c_equipos, &self.c_puertos, &self.c_servicios, &self.c_duracion] {
            c.fijar(0.0);
        }
        self.mapa.reiniciar();
        self.mapa.sincronizar(&[]);
        self.seg_result.set_sensitive(true);
        self.seg_result.set_active(true);
        self.seg_mapa.set_active(true);
        self.estado_botones();
        self.reconstruir_tabla();

        let w = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(v) = w.upgrade() else { return glib::ControlFlow::Break };
            if !v.escaneando.get() {
                return glib::ControlFlow::Break;
            }
            if let Some(i) = v.inicio.get() {
                v.c_duracion.fijar(i.elapsed().as_secs_f64());
            }
            glib::ControlFlow::Continue
        });
        let w = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                let mut lote = vec![ev];
                while let Ok(e) = rx.try_recv() {
                    lote.push(e);
                    if lote.len() >= 4000 {
                        break;
                    }
                }
                let Some(v) = w.upgrade() else { return };
                if v.procesar(lote) {
                    return;
                }
            }
            if let Some(v) = w.upgrade() {
                if v.escaneando.get() {
                    v.finalizar(Some("El escaneo terminó de forma inesperada".into()), None, false);
                }
            }
        });
    }

    fn cancelar(self: &Rc<Self>) {
        if let Some(c) = self.ctl.borrow().as_ref() {
            c.cancelar.store(true, Ordering::SeqCst);
            let pid = c.pid.load(Ordering::SeqCst);
            if pid > 0 {
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
        }
        self.lbl_fase.set_text("Cancelando…");
        self.btn_cancelar.set_sensitive(false);
    }

    /// Procesa un lote de eventos; devuelve `true` al terminar el escaneo
    fn procesar(self: &Rc<Self>, lote: Vec<Evento>) -> bool {
        let mut fin = None;
        for ev in lote {
            match ev {
                Evento::Fase(t) => self.lbl_fase.set_text(&t),
                Evento::Progreso(p) => {
                    self.barra.set_fraction((p / 100.0).clamp(0.0, 1.0));
                    self.mapa.poner_progreso(p);
                }
                Evento::Equipo(e) => self.fusionar(e),
                Evento::Puerto(ip, p) => self.fusionar_puerto(&ip, p),
                Evento::Fin { error, xml, cancelado } => fin = Some((error, xml, cancelado)),
            }
        }
        if let Some((error, xml, cancelado)) = fin {
            self.finalizar(error, xml, cancelado);
            return true;
        }
        self.refrescar();
        false
    }

    fn completar(&self, e: &mut Equipo) {
        if let Some(l) = self.ent.local(&e.ip) {
            e.este_equipo = true;
            if e.mac.is_empty() {
                e.mac = l.1.clone();
            }
            if e.nombre.is_empty() {
                e.nombre = self.ent.equipo.clone();
            }
        }
        if e.ip.starts_with("127.") {
            e.este_equipo = true;
        }
        e.puerta_enlace = self.ent.es_puerta(&e.ip);
        if e.fabricante.is_empty() && !e.mac.is_empty() {
            e.fabricante = fabricante(&e.mac);
        }
    }

    fn fusionar(&self, mut e: Equipo) {
        if !e.estado.is_empty() && e.estado != "up" {
            return;
        }
        if e.estado.is_empty() {
            e.estado = "up".into();
        }
        self.completar(&mut e);
        let mut eqs = self.equipos.borrow_mut();
        if let Some(x) = eqs.iter_mut().find(|x| x.ip == e.ip) {
            if e.puertos.is_empty() {
                e.puertos = std::mem::take(&mut x.puertos);
            }
            for (n, v) in [(&mut e.mac, &x.mac), (&mut e.fabricante, &x.fabricante), (&mut e.nombre, &x.nombre), (&mut e.so, &x.so), (&mut e.motivo, &x.motivo)] {
                if n.is_empty() {
                    *n = v.clone();
                }
            }
            if e.latencia_ms.is_none() {
                e.latencia_ms = x.latencia_ms;
            }
            if e.saltos.is_empty() {
                e.saltos = std::mem::take(&mut x.saltos);
            }
            if e.scripts.is_empty() {
                e.scripts = std::mem::take(&mut x.scripts);
            }
            *x = e;
        } else {
            eqs.push(e);
        }
    }

    fn fusionar_puerto(&self, ip: &str, p: Puerto) {
        if !self.equipos.borrow().iter().any(|e| e.ip == ip) {
            self.fusionar(Equipo { ip: ip.into(), estado: "up".into(), ..Default::default() });
        }
        let mut eqs = self.equipos.borrow_mut();
        if let Some(e) = eqs.iter_mut().find(|e| e.ip == ip) {
            if let Some(q) = e.puertos.iter_mut().find(|q| q.numero == p.numero && q.protocolo == p.protocolo) {
                *q = p;
            } else {
                e.puertos.push(p);
                e.puertos.sort_by_key(|q| (q.estado != "open", q.numero));
            }
        }
    }

    fn finalizar(self: &Rc<Self>, error: Option<String>, xml: Option<String>, cancelado: bool) {
        self.escaneando.set(false);
        *self.ctl.borrow_mut() = None;
        self.btn_cancelar.set_sensitive(true);
        let dur = self.inicio.get().map(|i| i.elapsed().as_secs_f64()).unwrap_or(0.0);
        self.duracion.set(dur);
        self.c_duracion.fijar(dur);
        *self.xml.borrow_mut() = xml;
        {
            let mut eqs = self.equipos.borrow_mut();
            for e in eqs.iter_mut() {
                if e.so.is_empty() {
                    e.so = deducir_so(e);
                    e.so_precision = 0;
                }
                e.puertos.sort_by_key(|q| (q.estado != "open", q.numero));
            }
            eqs.sort_by_key(|e| ip_num(&e.ip));
        }
        self.mapa.poner_radar(false);
        self.refrescar();
        self.barra.set_fraction(1.0);
        let n = self.equipos.borrow().len();
        let ab: usize = self.equipos.borrow().iter().map(|e| e.n_abiertos()).sum();
        let resumen = format!("{n} equipo{} activo{} · {ab} puerto{} abierto{} · {}", if n == 1 { "" } else { "s" }, if n == 1 { "" } else { "s" }, if ab == 1 { "" } else { "s" }, if ab == 1 { "" } else { "s" }, fmt_dur(dur));
        if let Some(e) = error {
            self.lbl_fase.set_text(&format!("Error: {e}"));
            self.lbl_fase.add_css_class("esc-fase-error");
            self.aviso(&e);
        } else if cancelado {
            self.lbl_fase.remove_css_class("esc-fase-error");
            self.lbl_fase.set_text(&format!("Cancelado · {resumen}"));
            self.aviso("Escaneo cancelado");
        } else {
            self.lbl_fase.remove_css_class("esc-fase-error");
            self.lbl_fase.set_text(&format!("Completado · {resumen}"));
            self.aviso(&format!("\u{f00c}  Escaneo completado: {n} equipo{}", if n == 1 { "" } else { "s" }));
        }
        self.estado_botones();
    }

    fn refrescar(self: &Rc<Self>) {
        {
            let eqs = self.equipos.borrow();
            self.mapa.sincronizar(&eqs);
            let abiertos: usize = eqs.iter().map(|e| e.n_abiertos()).sum();
            let servicios: HashSet<String> = eqs.iter().flat_map(|e| e.abiertos().map(|p| if p.servicio.is_empty() { p.numero.to_string() } else { p.servicio.clone() })).collect();
            self.c_equipos.poner(eqs.len() as f64);
            self.c_puertos.poner(abiertos as f64);
            self.c_servicios.poner(servicios.len() as f64);
        }
        self.programar_tabla();
        self.actualizar_panel(false);
    }

    fn programar_tabla(self: &Rc<Self>) {
        if self.tabla_programada.replace(true) {
            return;
        }
        let w = Rc::downgrade(self);
        let espera = if self.escaneando.get() { 400 } else { 0 };
        glib::timeout_add_local_once(Duration::from_millis(espera), move || {
            if let Some(v) = w.upgrade() {
                v.tabla_programada.set(false);
                v.reconstruir_tabla();
            }
        });
    }

    fn reconstruir_tabla(&self) {
        self.lista.remove_all();
        let sel = self.sel.borrow().clone();
        for e in self.equipos.borrow().iter() {
            let t = tipo_de(e);
            let fila = gtk::ListBoxRow::new();
            fila.set_widget_name(&e.ip);
            let h = hcaja(12, &["esc-fila"]);
            let orbe = icono(glifo_tipo(t), &["esc-orbe", "esc-orbe-mini", clase_tipo(t)]);
            orbe.set_size_request(34, 34);
            h.append(&orbe);
            let ip = etiqueta(&e.ip, &["esc-fila-ip"]);
            ip.set_xalign(0.0);
            ip.set_size_request(130, -1);
            h.append(&ip);
            let n = etiqueta(if e.nombre.is_empty() { "—" } else { &e.nombre }, &["esc-fila-nombre"]);
            n.set_xalign(0.0);
            n.set_hexpand(true);
            n.set_ellipsize(pango::EllipsizeMode::End);
            n.set_size_request(110, -1);
            h.append(&n);
            let fab = etiqueta(if e.fabricante.is_empty() { &e.mac } else { &e.fabricante }, &["esc-fila-dim"]);
            fab.set_xalign(0.0);
            fab.set_size_request(150, -1);
            fab.set_max_width_chars(16);
            fab.set_ellipsize(pango::EllipsizeMode::End);
            h.append(&fab);
            let so = etiqueta(if e.so.is_empty() { nombre_tipo(t) } else { &e.so }, &["esc-fila-dim"]);
            so.set_xalign(0.0);
            so.set_size_request(120, -1);
            so.set_max_width_chars(13);
            so.set_ellipsize(pango::EllipsizeMode::End);
            h.append(&so);
            let pp = hcaja(4, &[]);
            pp.set_size_request(200, -1);
            pp.set_valign(gtk::Align::Center);
            let ab: Vec<&Puerto> = e.abiertos().collect();
            for p in ab.iter().take(4) {
                pp.append(&etiqueta(&p.numero.to_string(), &["esc-pill", "esc-pill-mini", "esc-abierto"]));
            }
            if ab.len() > 4 {
                pp.append(&etiqueta(&format!("+{}", ab.len() - 4), &["esc-pill", "esc-pill-mini", "esc-cerrado"]));
            }
            if ab.is_empty() {
                pp.append(&etiqueta("ninguno", &["esc-fila-dim"]));
            }
            h.append(&pp);
            fila.set_child(Some(&h));
            self.lista.append(&fila);
            if sel.as_deref() == Some(e.ip.as_str()) {
                self.lista.select_row(Some(&fila));
            }
        }
    }

    fn elegir(self: &Rc<Self>, ip: Option<String>) {
        *self.sel.borrow_mut() = ip.clone();
        self.mapa.seleccionar(ip.as_deref());
        match ip {
            Some(_) => {
                self.actualizar_panel(true);
                self.panel.set_reveal_child(true);
                let mut f = self.lista.first_child();
                while let Some(w) = f {
                    if let Some(r) = w.downcast_ref::<gtk::ListBoxRow>() {
                        if Some(r.widget_name().to_string()) == *self.sel.borrow() {
                            self.lista.select_row(Some(r));
                        }
                    }
                    f = w.next_sibling();
                }
            }
            None => {
                self.panel.set_reveal_child(false);
                self.lista.unselect_all();
            }
        }
    }

    fn actualizar_panel(self: &Rc<Self>, forzar: bool) {
        let Some(ip) = self.sel.borrow().clone() else { return };
        let e = self.equipos.borrow().iter().find(|e| e.ip == ip).cloned();
        let Some(e) = e else { return };
        let firma = format!(
            "{}|{}|{}|{}|{}|{}",
            e.puertos.len(),
            e.puertos.iter().map(|p| p.producto.len() + p.scripts.len() + p.estado.len()).sum::<usize>(),
            e.nombre,
            e.so,
            e.mac,
            e.saltos.len()
        );
        if !forzar && *self.firma_panel.borrow() == firma {
            return;
        }
        *self.firma_panel.borrow_mut() = firma;
        self.rellenar_panel(&e);
    }

    fn rellenar_panel(self: &Rc<Self>, e: &Equipo) {
        let c = &self.panel_caja;
        limpiar(c);
        let t = tipo_de(e);
        let cab = hcaja(12, &["esc-aparece"]);
        let orbe = icono(glifo_tipo(t), &["esc-orbe", clase_tipo(t)]);
        orbe.set_size_request(52, 52);
        orbe.set_valign(gtk::Align::Center);
        cab.append(&orbe);
        let v = vcaja(2, &[]);
        v.set_hexpand(true);
        v.set_valign(gtk::Align::Center);
        let ip = etiqueta(&e.ip, &["esc-panel-ip"]);
        ip.set_xalign(0.0);
        ip.set_selectable(true);
        v.append(&ip);
        let sub = etiqueta(if e.nombre.is_empty() { nombre_tipo(t) } else { &e.nombre }, &["esc-panel-sub"]);
        sub.set_xalign(0.0);
        sub.set_ellipsize(pango::EllipsizeMode::End);
        v.append(&sub);
        cab.append(&v);
        let cerrar = boton("\u{f00d}", "", &["esc-boton", "esc-boton-icono"]);
        cerrar.set_valign(gtk::Align::Start);
        let w = Rc::downgrade(self);
        cerrar.connect_clicked(move |_| {
            if let Some(v) = w.upgrade() {
                v.elegir(None);
            }
        });
        cab.append(&cerrar);
        c.append(&cab);

        // Acciones
        let acc = gtk::FlowBox::new();
        acc.set_selection_mode(gtk::SelectionMode::None);
        acc.set_max_children_per_line(3);
        acc.set_column_spacing(6);
        acc.set_row_spacing(6);
        acc.add_css_class("esc-flujo");
        acc.add_css_class("esc-aparece");
        let copiar = boton("\u{f0c5}", "Copiar IP", &["esc-boton"]);
        let ipc = e.ip.clone();
        let w = Rc::downgrade(self);
        copiar.connect_clicked(move |b| {
            b.clipboard().set_text(&ipc);
            if let Some(v) = w.upgrade() {
                v.aviso(&format!("\u{f00c}  {ipc} copiada"));
            }
        });
        acc.insert(&copiar, -1);
        if let Some(p) = e.puertos.iter().find(|p| esquema_web(p).is_some()) {
            let esq = esquema_web(p).unwrap_or("http");
            let url = if (esq == "http" && p.numero == 80) || (esq == "https" && p.numero == 443) { format!("{esq}://{}/", e.ip) } else { format!("{esq}://{}:{}/", e.ip, p.numero) };
            let b = boton("\u{f0ac}", "Abrir en el navegador", &["esc-boton", "esc-boton-acento"]);
            b.set_tooltip_text(Some(&url));
            let w = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                let ok = lanzar_programa("xdg-open", &[&url]);
                if let Some(v) = w.upgrade() {
                    v.aviso(if ok { "Abriendo en el navegador…" } else { "No se pudo ejecutar xdg-open" });
                }
            });
            acc.insert(&b, -1);
        }
        if e.tiene(22) {
            let b = boton("\u{f120}", "Conectar por SSH", &["esc-boton", "esc-boton-acento"]);
            let destino = e.ip.clone();
            let w = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                let t = crate::archivos::abrir_terminal(None, &["ssh", &destino]);
                if let Some(v) = w.upgrade() {
                    v.aviso(&match t {
                        Some(t) => format!("Abriendo {t} con ssh…"),
                        None => "No hay ningún terminal instalado".to_string(),
                    });
                }
            });
            acc.insert(&b, -1);
        }
        c.append(&acc);

        // Datos
        let datos = gtk::Grid::new();
        datos.set_row_spacing(7);
        datos.set_column_spacing(14);
        datos.add_css_class("esc-datos");
        datos.add_css_class("esc-aparece");
        let mut fila = 0;
        let mut dato = |k: &str, v: &str| {
            if v.is_empty() {
                return;
            }
            let lk = etiqueta(k, &["esc-dato-k"]);
            lk.set_xalign(0.0);
            lk.set_valign(gtk::Align::Start);
            let lv = etiqueta(v, &["esc-dato-v"]);
            lv.set_xalign(0.0);
            lv.set_wrap(true);
            lv.set_wrap_mode(pango::WrapMode::WordChar);
            lv.set_selectable(true);
            lv.set_hexpand(true);
            datos.attach(&lk, 0, fila, 1, 1);
            datos.attach(&lv, 1, fila, 1, 1);
            fila += 1;
        };
        dato("Tipo", nombre_tipo(t));
        dato("Nombre", &e.nombre);
        dato("MAC", &e.mac);
        dato("Fabricante", &e.fabricante);
        let so = if e.so.is_empty() {
            String::new()
        } else if e.so_precision == 0 {
            format!("{} (estimado)", e.so)
        } else {
            format!("{} ({} %)", e.so, e.so_precision)
        };
        dato("Sistema", &so);
        dato("Latencia", &e.latencia_ms.map(|l| format!("{} ms", dec(l, 1))).unwrap_or_default());
        let motivo = match e.motivo.as_str() {
            "syn-ack" => "responde con puerto abierto",
            "conn-refused" | "reset" => "responde (conexión rechazada)",
            "arp-response" => "responde a ARP",
            "localhost-response" => "este equipo",
            "user-set" => "dado por activo (-Pn)",
            "echo-reply" => "responde a ping",
            o => o,
        };
        dato("Detección", motivo);
        c.append(&datos);

        // Puertos
        let ab = e.n_abiertos();
        let tp = hcaja(8, &["esc-panel-seccion"]);
        tp.append(&etiqueta("Puertos", &[]));
        tp.append(&etiqueta(&format!("{ab} abiertos de {}", e.puertos.len()), &["esc-panel-cuenta"]));
        c.append(&tp);
        if e.puertos.is_empty() {
            let l = etiqueta(if self.escaneando.get() { "Escaneando…" } else { "No se encontraron puertos abiertos" }, &["esc-fila-dim"]);
            l.set_xalign(0.0);
            c.append(&l);
        }
        let lp = vcaja(6, &["esc-aparece"]);
        for p in e.puertos.iter().take(300) {
            let caja_p = vcaja(4, &["esc-puerto"]);
            let h = hcaja(10, &[]);
            let pill = etiqueta(&format!("{}/{}", p.numero, p.protocolo), &["esc-pill", clase_estado(&p.estado)]);
            pill.set_tooltip_text(Some(texto_estado(&p.estado)));
            pill.set_valign(gtk::Align::Center);
            h.append(&pill);
            let vv = vcaja(1, &[]);
            vv.set_hexpand(true);
            let sv = etiqueta(if p.servicio.is_empty() { "desconocido" } else { &p.servicio }, &["esc-puerto-servicio"]);
            sv.set_xalign(0.0);
            vv.append(&sv);
            let ver = [p.producto.as_str(), p.version.as_str(), p.extra.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
            if !ver.is_empty() {
                let lv = etiqueta(&ver, &["esc-puerto-version"]);
                lv.set_xalign(0.0);
                lv.set_wrap(true);
                lv.set_wrap_mode(pango::WrapMode::WordChar);
                vv.append(&lv);
            }
            h.append(&vv);
            if let Some(esq) = esquema_web(p) {
                let b = boton("\u{f08e}", "", &["esc-boton", "esc-boton-icono"]);
                let url = format!("{esq}://{}:{}/", e.ip, p.numero);
                b.set_tooltip_text(Some(&url));
                b.set_valign(gtk::Align::Center);
                b.connect_clicked(move |_| {
                    lanzar_programa("xdg-open", &[&url]);
                });
                h.append(&b);
            }
            caja_p.append(&h);
            for s in &p.scripts {
                let ex = gtk::Expander::new(Some(&s.id));
                ex.add_css_class("esc-script");
                let out = etiqueta(&s.salida, &["esc-script-salida"]);
                out.set_xalign(0.0);
                out.set_wrap(true);
                out.set_wrap_mode(pango::WrapMode::WordChar);
                out.set_selectable(true);
                ex.set_child(Some(&out));
                caja_p.append(&ex);
            }
            lp.append(&caja_p);
        }
        c.append(&lp);

        if !e.scripts.is_empty() {
            let tp = hcaja(8, &["esc-panel-seccion"]);
            tp.append(&etiqueta("Scripts del equipo", &[]));
            c.append(&tp);
            for s in &e.scripts {
                let ex = gtk::Expander::new(Some(&s.id));
                ex.add_css_class("esc-script");
                let out = etiqueta(&s.salida, &["esc-script-salida"]);
                out.set_xalign(0.0);
                out.set_wrap(true);
                out.set_selectable(true);
                ex.set_child(Some(&out));
                c.append(&ex);
            }
        }
        if !e.saltos.is_empty() {
            let tp = hcaja(8, &["esc-panel-seccion"]);
            tp.append(&etiqueta("Ruta", &[]));
            tp.append(&etiqueta(&format!("{} saltos", e.saltos.len()), &["esc-panel-cuenta"]));
            c.append(&tp);
            for (i, s) in e.saltos.iter().enumerate() {
                let h = hcaja(10, &["esc-salto"]);
                h.append(&etiqueta(&(i + 1).to_string(), &["esc-salto-n"]));
                let l = etiqueta(s, &["esc-dato-v"]);
                l.set_xalign(0.0);
                h.append(&l);
                c.append(&h);
            }
        }
    }

    // ── Exportación ──

    fn texto_json(&self) -> String {
        let eqs = self.equipos.borrow();
        let inf = Informe {
            objetivo: &self.objetivo.borrow(),
            comando: &self.comando.borrow(),
            motor: self.motor.get(),
            inicio: &self.fecha.borrow(),
            duracion_s: (self.duracion.get() * 100.0).round() / 100.0,
            equipos: &eqs,
        };
        serde_json::to_string_pretty(&inf).unwrap_or_default()
    }

    fn texto_xml(&self) -> String {
        if let Some(x) = self.xml.borrow().as_ref() {
            return x.clone();
        }
        generar_xml(&self.equipos.borrow(), &self.comando.borrow(), self.duracion.get())
    }

    fn exportar(self: &Rc<Self>, xml: bool) {
        let ext = if xml { "xml" } else { "json" };
        let sello = glib::DateTime::now_local().ok().and_then(|d| d.format("%Y%m%d-%H%M").ok()).map(|s| s.to_string()).unwrap_or_default();
        let dlg = gtk::FileDialog::builder().title(if xml { "Exportar resultados (XML)" } else { "Exportar resultados (JSON)" }).initial_name(format!("escaneo-{sello}.{ext}")).modal(true).build();
        let ventana = self.raiz.root().and_downcast::<gtk::Window>();
        let w = Rc::downgrade(self);
        dlg.save(ventana.as_ref(), gio::Cancellable::NONE, move |r| {
            let Some(v) = w.upgrade() else { return };
            if let Ok(f) = r {
                if let Some(p) = f.path() {
                    let datos = if xml { v.texto_xml() } else { v.texto_json() };
                    match std::fs::write(&p, datos) {
                        Ok(_) => v.aviso(&format!("\u{f00c}  Guardado en {}", p.display())),
                        Err(e) => v.aviso(&format!("No se pudo guardar: {e}")),
                    }
                }
            }
        });
    }
}

// ══ Estilo ═══════════════════════════════════════════════════════════════════

/// Hoja de estilo de la vista (se carga después de la base con la paleta)
pub const CSS: &str = r#"
/* ── Escáner de red ── */
.esc-vista, .esc-raiz, .esc-vista stack, .esc-vista scrolledwindow, .esc-vista viewport { background: none; }
.esc-raiz { padding: 18px 22px 16px 22px; }
.esc-icono { font-family: "MesloLGS NF", "FontAwesome"; font-weight: 400; }
.esc-contenido { padding: 2px 4px 18px 4px; }

/* Cabecera */
.esc-logo {
  font-size: 22px; min-width: 46px; min-height: 46px; border-radius: 15px; color: #1e1b2e;
  background-image: linear-gradient(135deg, @mauve, @blue 60%, @sky);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.55), 0 4px 18px rgba(180,160,255,0.45);
}
.esc-titulo { font-size: 20px; font-weight: 800; }
.esc-sub { color: @dim; font-size: 12px; font-weight: 500; }

/* Cristal */
.esc-tarjeta, .esc-barra-cmd, .esc-aviso, .esc-cifra {
  border-radius: 18px;
  border: 1px solid @glass_edge;
  background-color: @glass_bg;
  background-image: linear-gradient(180deg, @glass_hi 0%, @glass_lo 45%, rgba(255,255,255,0.0) 60%, rgba(255,255,255,0.03) 100%);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.26), inset 0 -1px 0 rgba(0,0,0,0.20), inset 0 0 14px rgba(255,255,255,0.03), 0 8px 24px rgba(0,0,0,0.32);
}
.esc-lienzo { padding: 0; }
.esc-ajustes { padding: 16px 18px; }
.esc-estado { padding: 10px 14px; }
.esc-panel-marco { border-radius: 18px; }
.esc-panel { padding: 18px; }

.esc-aviso {
  padding: 8px 10px 8px 14px; border-radius: 14px;
  border-color: rgba(249,226,175,0.35);
  background-color: rgba(249,226,175,0.08);
}
.esc-aviso label { font-size: 12px; font-weight: 500; }
.esc-aviso-icono { color: @yellow; font-size: 15px; }

/* Secciones */
.esc-seccion { margin-top: 6px; }
.esc-seccion-num {
  min-width: 22px; min-height: 22px; border-radius: 99px; font-size: 11px; font-weight: 800; color: #1e1b2e;
  background-image: linear-gradient(135deg, @lavender, @mauve);
  box-shadow: 0 0 10px rgba(203,166,247,0.45);
}
.esc-seccion-titulo { font-size: 15px; font-weight: 800; }
.esc-seccion-sub { color: @dim; font-size: 11px; font-weight: 500; }
.esc-campo { color: @dim; font-size: 12px; }

flowbox.esc-flujo > flowboxchild { padding: 0; margin: 0; background: none; border: none; outline: none; box-shadow: none; }

/* Botones base */
button.esc-boton, button.esc-chip, button.esc-perfil, button.esc-seg, button.esc-primario {
  background: none; border: 1px solid transparent; box-shadow: none; min-height: 0; text-shadow: none; outline: none;
}
button.esc-boton {
  padding: 6px 12px; border-radius: 11px;
  border-color: rgba(255,255,255,0.12);
  background-color: rgba(255,255,255,0.06);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.14);
  transition: background-color 160ms ease, border-color 160ms ease, transform 200ms cubic-bezier(0.34,1.56,0.64,1);
}
button.esc-boton:hover { background-color: rgba(255,255,255,0.12); border-color: rgba(180,190,254,0.40); }
button.esc-boton:active { transform: scale(0.95); background-color: rgba(255,255,255,0.16); }
button.esc-boton .esc-icono { color: @lavender; }
button.esc-boton-icono { padding: 6px 9px; }
button.esc-boton-mini { padding: 4px 10px; }
button.esc-boton-mini label { font-size: 11px; }
button.esc-boton-acento { border-color: rgba(137,180,250,0.40); background-color: rgba(137,180,250,0.12); }
button.esc-boton-acento:hover { background-color: rgba(137,180,250,0.22); box-shadow: 0 0 14px rgba(137,180,250,0.35); }
button.esc-peligro { border-color: rgba(243,139,168,0.45); background-color: rgba(243,139,168,0.12); }
button.esc-peligro:hover { background-color: rgba(243,139,168,0.24); box-shadow: 0 0 14px rgba(243,139,168,0.35); }
button.esc-peligro .esc-icono { color: @red; }

/* Chips de red y de opciones */
button.esc-chip {
  padding: 9px 16px; border-radius: 99px;
  border-color: rgba(255,255,255,0.14);
  background-color: rgba(255,255,255,0.05);
  background-image: linear-gradient(180deg, rgba(255,255,255,0.10), rgba(255,255,255,0.0) 60%);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.18), 0 3px 10px rgba(0,0,0,0.20);
  transition: all 220ms cubic-bezier(0.34,1.56,0.64,1);
}
button.esc-chip:hover { transform: translateY(-2px); border-color: rgba(180,190,254,0.45); background-color: rgba(255,255,255,0.10); box-shadow: inset 0 1px 0 rgba(255,255,255,0.22), 0 6px 16px rgba(137,180,250,0.22); }
button.esc-chip:active { transform: scale(0.96); }
button.esc-red { padding: 11px 18px; }
button.esc-red label { font-size: 13px; }
.esc-chip-icono { color: @lavender; font-size: 14px; }
button.esc-chip.esc-activo, button.esc-chip:checked {
  border-color: rgba(203,166,247,0.75);
  background-color: rgba(203,166,247,0.20);
  background-image: linear-gradient(135deg, rgba(203,166,247,0.30), rgba(137,180,250,0.18));
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.35), 0 0 18px rgba(203,166,247,0.38);
}
button.esc-chip.esc-activo .esc-chip-icono, button.esc-chip:checked .esc-chip-icono { color: #ffffff; }
.esc-bandera { font-size: 10px; color: @dim; padding: 1px 6px; border-radius: 6px; background-color: rgba(0,0,0,0.22); }
button.esc-chip:disabled { opacity: 0.4; }

/* Tarjetas de perfil */
button.esc-perfil {
  padding: 14px 16px; border-radius: 18px;
  border-color: rgba(255,255,255,0.14);
  background-color: @glass_bg;
  background-image: linear-gradient(180deg, rgba(255,255,255,0.13) 0%, rgba(255,255,255,0.02) 50%, rgba(255,255,255,0.03) 100%);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.24), inset 0 -1px 0 rgba(0,0,0,0.2), 0 6px 18px rgba(0,0,0,0.28);
  transition: transform 260ms cubic-bezier(0.34,1.56,0.64,1), box-shadow 220ms ease, border-color 220ms ease, background-color 220ms ease;
}
button.esc-perfil:hover {
  transform: translateY(-3px) scale(1.025);
  border-color: rgba(180,190,254,0.45);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.30), 0 0 0 1px rgba(180,190,254,0.18), 0 12px 30px rgba(137,180,250,0.24);
}
button.esc-perfil:active { transform: scale(0.97); }
button.esc-perfil.esc-activo {
  border-color: rgba(203,166,247,0.85);
  background-color: rgba(60,44,92,0.50);
  background-image: radial-gradient(circle at 15% 0%, rgba(203,166,247,0.40), rgba(203,166,247,0.0) 65%), linear-gradient(180deg, rgba(255,255,255,0.14), rgba(255,255,255,0.02) 55%);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.40), 0 0 0 1px rgba(203,166,247,0.35), 0 0 26px rgba(203,166,247,0.40), 0 12px 30px rgba(0,0,0,0.30);
}
button.esc-perfil:disabled { opacity: 0.38; }
.esc-perfil-icono { font-size: 24px; min-width: 40px; min-height: 40px; border-radius: 12px; background-color: rgba(255,255,255,0.07); box-shadow: inset 0 1px 0 rgba(255,255,255,0.16); }
.esc-perfil-nombre { font-size: 14px; font-weight: 800; margin-top: 4px; }
.esc-perfil-desc { font-size: 11px; font-weight: 500; color: @dim; }
.esc-perfil-args { font-size: 10px; color: rgba(180,190,254,0.75); }
.esc-insignia { font-size: 9px; font-weight: 800; padding: 2px 7px; border-radius: 99px; color: @peach; background-color: rgba(250,179,135,0.14); border: 1px solid rgba(250,179,135,0.35); }
.esc-insignia-falta { color: @dim; background-color: rgba(255,255,255,0.06); border-color: rgba(255,255,255,0.14); }
.esc-c-verde { color: @green; } .esc-c-amarillo { color: @yellow; } .esc-c-azul { color: @blue; }
.esc-c-cielo { color: @sky; } .esc-c-turquesa { color: @teal; } .esc-c-lavanda { color: @lavender; }
.esc-c-malva { color: @mauve; } .esc-c-rojo { color: @red; } .esc-c-melocoton { color: @peach; }

/* Control segmentado */
.esc-segmento {
  padding: 3px; border-radius: 13px;
  background-color: rgba(0,0,0,0.20);
  border: 1px solid rgba(255,255,255,0.10);
  box-shadow: inset 0 1px 3px rgba(0,0,0,0.35);
}
button.esc-seg { padding: 6px 14px; border-radius: 10px; color: @dim; transition: all 220ms cubic-bezier(0.34,1.56,0.64,1); }
button.esc-seg label { color: inherit; }
button.esc-seg:hover { background-color: rgba(255,255,255,0.07); color: @text; }
button.esc-seg:checked {
  color: #1e1b2e;
  background-image: linear-gradient(135deg, rgba(203,166,247,0.95), rgba(180,190,254,0.88));
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.55), 0 2px 10px rgba(180,160,255,0.45);
}
button.esc-seg:disabled { opacity: 0.4; }
.esc-tiempos button.esc-seg { padding: 5px 16px; }
.esc-tiempo-t { font-size: 13px; font-weight: 800; }
.esc-tiempo-n { font-size: 9px; font-weight: 600; }

/* Entradas */
entry.esc-entrada {
  min-height: 30px; padding: 4px 12px; border-radius: 12px;
  color: @text; caret-color: @lavender;
  background-color: rgba(0,0,0,0.22);
  background-image: none;
  border: 1px solid rgba(255,255,255,0.14);
  box-shadow: inset 0 1px 3px rgba(0,0,0,0.35);
  outline: none;
  transition: border-color 200ms ease, box-shadow 200ms ease;
}
entry.esc-entrada:focus-within { border-color: rgba(180,190,254,0.65); box-shadow: inset 0 1px 3px rgba(0,0,0,0.35), 0 0 0 3px rgba(180,190,254,0.16); }
entry.esc-entrada > text > placeholder { color: rgba(230,227,245,0.35); }
entry.esc-entrada:disabled { opacity: 0.4; }
entry.esc-entrada-grande { min-height: 40px; padding: 4px 16px; border-radius: 14px; }
entry.esc-entrada-grande > text { font-size: 15px; }
@keyframes esc-temblor { 0% { transform: translateX(0); } 20% { transform: translateX(-7px); } 40% { transform: translateX(6px); } 60% { transform: translateX(-4px); } 80% { transform: translateX(2px); } 100% { transform: translateX(0); } }
.esc-error { animation: esc-temblor 420ms ease-out; border-color: @red; }

/* Barra de orden */
.esc-barra-cmd { padding: 12px 14px 12px 18px; border-radius: 18px; }
.esc-cmd-icono { color: @teal; font-size: 18px; }
.esc-comando { font-family: "JetBrains Mono", monospace; font-size: 13px; color: @text; }
.esc-motor { font-size: 10px; font-weight: 500; color: @dim; }
button.esc-primario {
  padding: 11px 28px; border-radius: 15px;
  border-color: rgba(255,255,255,0.40);
  background-image: linear-gradient(135deg, @mauve, @blue 55%, @sky);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.65), inset 0 -2px 0 rgba(0,0,0,0.12), 0 6px 22px rgba(137,180,250,0.45);
  transition: transform 240ms cubic-bezier(0.34,1.56,0.64,1), box-shadow 220ms ease;
}
button.esc-primario label { color: #1e1b2e; font-size: 15px; font-weight: 800; }
button.esc-primario:hover { transform: scale(1.05); box-shadow: inset 0 1px 0 rgba(255,255,255,0.7), 0 8px 32px rgba(180,160,255,0.65); }
button.esc-primario:active { transform: scale(0.96); }
button.esc-primario:disabled { opacity: 0.5; }

/* Estado y progreso */
.esc-fase { font-size: 13px; font-weight: 700; }
.esc-fase-error { color: @red; }
.esc-fase-icono { color: @dim; font-size: 16px; min-width: 22px; }
.esc-fase-ok { color: @green; text-shadow: 0 0 10px rgba(166,227,161,0.6); }
.esc-fase-mal { color: @red; }
@keyframes esc-giro { from { transform: rotate(0deg); } to { transform: rotate(360deg); } }
.esc-escaneando .esc-fase-icono { color: @teal; animation: esc-giro 1s linear infinite; }
progressbar.esc-progreso trough { min-height: 6px; border-radius: 99px; background-color: rgba(255,255,255,0.08); border: none; box-shadow: inset 0 1px 2px rgba(0,0,0,0.35); }
progressbar.esc-progreso progress { min-height: 6px; min-width: 0; margin: 0; border-radius: 99px; border: none; background-image: linear-gradient(90deg, @teal, @blue 55%, @mauve); box-shadow: 0 0 10px rgba(137,180,250,0.55); }
@keyframes esc-latido { 0% { box-shadow: 0 0 6px rgba(148,226,213,0.35); } 50% { box-shadow: 0 0 16px rgba(148,226,213,0.75); } 100% { box-shadow: 0 0 6px rgba(148,226,213,0.35); } }
.esc-escaneando progressbar.esc-progreso progress { animation: esc-latido 1.4s ease-in-out infinite; }

/* Cifras */
.esc-cifra { padding: 12px 18px; border-radius: 16px; }
.esc-cifra-titulo { font-size: 11px; color: @dim; font-weight: 600; }
.esc-cifra-icono { font-size: 12px; }
.esc-cifra-num { font-size: 30px; font-weight: 800; }
.esc-cifra-verde .esc-cifra-num, .esc-cifra-verde .esc-cifra-icono { color: @green; text-shadow: 0 0 14px rgba(166,227,161,0.45); }
.esc-cifra-azul .esc-cifra-num, .esc-cifra-azul .esc-cifra-icono { color: @blue; text-shadow: 0 0 14px rgba(137,180,250,0.45); }
.esc-cifra-malva .esc-cifra-num, .esc-cifra-malva .esc-cifra-icono { color: @mauve; text-shadow: 0 0 14px rgba(203,166,247,0.45); }
.esc-cifra-melocoton .esc-cifra-num, .esc-cifra-melocoton .esc-cifra-icono { color: @peach; text-shadow: 0 0 14px rgba(250,179,135,0.45); }

/* Tabla */
.esc-tabla-cab { padding: 12px 18px 8px 18px; border-bottom: 1px solid rgba(255,255,255,0.08); }
.esc-tabla-cab label { font-size: 10px; color: @dim; font-weight: 700; }
list.esc-lista { background: none; padding: 6px; }
list.esc-lista > row { background: none; border-radius: 12px; padding: 0; margin: 1px 0; outline: none; transition: background-color 160ms ease; }
list.esc-lista > row:hover { background-color: rgba(255,255,255,0.06); }
list.esc-lista > row:selected { background-color: rgba(180,190,254,0.16); box-shadow: inset 0 0 0 1px rgba(180,190,254,0.30); }
.esc-fila { padding: 7px 12px; }
.esc-fila-ip { font-weight: 800; }
.esc-fila-nombre { font-weight: 600; }
.esc-fila-dim { color: @dim; font-size: 12px; font-weight: 500; }

/* Orbes por tipo de equipo */
.esc-orbe { font-size: 20px; border-radius: 99px; color: #1e1b2e; border: 1px solid rgba(255,255,255,0.55); }
.esc-orbe-mini { font-size: 14px; }
.esc-k-malva { background-image: radial-gradient(circle at 35% 28%, #ffffff, @mauve 45%, #8a6fb0); box-shadow: 0 0 16px rgba(203,166,247,0.55); }
.esc-k-melocoton { background-image: radial-gradient(circle at 35% 28%, #ffffff, @peach 45%, #b07a58); box-shadow: 0 0 16px rgba(250,179,135,0.55); }
.esc-k-azul { background-image: radial-gradient(circle at 35% 28%, #ffffff, @blue 45%, #5a7cb0); box-shadow: 0 0 16px rgba(137,180,250,0.55); }
.esc-k-amarillo { background-image: radial-gradient(circle at 35% 28%, #ffffff, @yellow 45%, #b09a6c); box-shadow: 0 0 16px rgba(249,226,175,0.50); }
.esc-k-lavanda { background-image: radial-gradient(circle at 35% 28%, #ffffff, @lavender 45%, #7a82b8); box-shadow: 0 0 16px rgba(180,190,254,0.55); }
.esc-k-rosa { background-image: radial-gradient(circle at 35% 28%, #ffffff, #f5c2e7 45%, #b08aa6); box-shadow: 0 0 16px rgba(245,194,231,0.50); }
.esc-k-cielo { background-image: radial-gradient(circle at 35% 28%, #ffffff, @sky 45%, #5c9aa6); box-shadow: 0 0 16px rgba(137,220,235,0.50); }
.esc-k-turquesa { background-image: radial-gradient(circle at 35% 28%, #ffffff, @teal 45%, #62a096); box-shadow: 0 0 16px rgba(148,226,213,0.50); }
.esc-k-rojo { background-image: radial-gradient(circle at 35% 28%, #ffffff, @red 45%, #ad5f75); box-shadow: 0 0 16px rgba(243,139,168,0.55); }
.esc-k-verde { background-image: radial-gradient(circle at 35% 28%, #ffffff, @green 45%, #6fa06b); box-shadow: 0 0 16px rgba(166,227,161,0.50); }
.esc-k-gris { background-image: radial-gradient(circle at 35% 28%, #ffffff, #a8a3c2 45%, #6e6a86); box-shadow: 0 0 12px rgba(168,163,194,0.35); }

/* Panel de detalle */
.esc-panel-ip { font-size: 19px; font-weight: 800; }
.esc-panel-sub { color: @dim; font-size: 12px; font-weight: 500; }
.esc-panel-seccion { margin-top: 6px; padding-bottom: 6px; border-bottom: 1px solid rgba(255,255,255,0.08); }
.esc-panel-seccion > label:first-child { font-size: 13px; font-weight: 800; }
.esc-panel-cuenta { color: @dim; font-size: 11px; font-weight: 500; }
.esc-datos { padding: 12px 14px; border-radius: 14px; background-color: rgba(0,0,0,0.16); border: 1px solid rgba(255,255,255,0.07); }
.esc-dato-k { color: @dim; font-size: 11px; font-weight: 600; }
.esc-dato-v { font-size: 12px; }
.esc-puerto { padding: 7px 10px; border-radius: 12px; background-color: rgba(255,255,255,0.035); border: 1px solid rgba(255,255,255,0.06); transition: background-color 160ms ease; }
.esc-puerto:hover { background-color: rgba(255,255,255,0.07); }
.esc-puerto-servicio { font-size: 12px; font-weight: 700; }
.esc-puerto-version { font-size: 11px; color: @dim; font-weight: 500; }
.esc-pill { font-size: 11px; font-weight: 800; padding: 3px 10px; border-radius: 99px; min-width: 58px; }
.esc-pill-mini { font-size: 10px; padding: 1px 7px; min-width: 0; }
.esc-abierto { color: @green; background-color: rgba(166,227,161,0.16); border: 1px solid rgba(166,227,161,0.45); box-shadow: 0 0 10px rgba(166,227,161,0.18); }
.esc-filtrado { color: @yellow; background-color: rgba(249,226,175,0.12); border: 1px solid rgba(249,226,175,0.38); }
.esc-cerrado { color: @dim; background-color: rgba(255,255,255,0.05); border: 1px solid rgba(255,255,255,0.10); }
expander.esc-script title > label { font-size: 11px; color: @lavender; }
.esc-script-salida { font-family: "JetBrains Mono", monospace; font-size: 10px; color: @dim; padding: 6px 8px; border-radius: 8px; background-color: rgba(0,0,0,0.22); }
.esc-salto { padding: 2px 0; }
.esc-salto-n { min-width: 20px; min-height: 20px; border-radius: 99px; font-size: 10px; background-color: rgba(255,255,255,0.08); }
@keyframes esc-entrar { from { opacity: 0; transform: translateY(8px); } to { opacity: 1; transform: none; } }
.esc-aparece { animation: esc-entrar 360ms cubic-bezier(0.22,1,0.36,1); }

/* Aviso flotante */
.esc-toast {
  padding: 10px 20px; border-radius: 99px; font-size: 13px;
  background-color: rgba(30,26,44,0.90);
  border: 1px solid rgba(203,166,247,0.45);
  box-shadow: inset 0 1px 0 rgba(255,255,255,0.25), 0 10px 30px rgba(0,0,0,0.45);
}

/* Barras de desplazamiento discretas */
.esc-vista scrollbar { background: none; border: none; }
.esc-vista scrollbar slider { min-width: 6px; min-height: 6px; border-radius: 99px; background-color: rgba(255,255,255,0.18); border: none; }
.esc-vista scrollbar slider:hover { background-color: rgba(255,255,255,0.30); }
.esc-vista undershoot, .esc-vista overshoot { background: none; }
"#;

// ══ Pruebas ══════════════════════════════════════════════════════════════════

#[cfg(test)]
mod pruebas {
    use super::*;

    fn opc(objetivo: &str, perfil: usize) -> Opciones {
        Opciones { perfil, tiempo: 4, sin_ping: false, versiones: false, so: false, traza: false, puertos: String::new(), scripts: String::new(), objetivo: objetivo.into() }
    }

    fn ejecutar(o: &Opciones) -> (Vec<Equipo>, HashMap<String, Vec<Puerto>>) {
        let plan = plan_interno(o).expect("plan");
        let (tx, rx) = async_channel::unbounded();
        let ctl = Arc::new(Control::default());
        let ent = detectar_entorno();
        motor_interno(plan, ent, tx, ctl);
        let mut eqs = vec![];
        let mut ps: HashMap<String, Vec<Puerto>> = HashMap::new();
        while let Ok(e) = rx.try_recv() {
            match e {
                Evento::Equipo(e) => eqs.push(e),
                Evento::Puerto(ip, p) => ps.entry(ip).or_default().push(p),
                _ => {}
            }
        }
        (eqs, ps)
    }

    #[test]
    fn objetivos() {
        assert_eq!(expandir_objetivos("192.168.1.0/24").unwrap().len(), 254);
        assert_eq!(expandir_objetivos("10.0.0.1-10").unwrap().len(), 10);
        assert_eq!(expandir_objetivos("10.0.0.1 10.0.0.1").unwrap().len(), 1);
        assert!(expandir_objetivos("10.0.0.0/8").is_err());
        assert_eq!(lista_puertos("22, 80,1000-1002").unwrap(), vec![22, 80, 1000, 1001, 1002]);
    }

    #[test]
    fn orden_nmap() {
        let mut o = opc("192.168.1.0/24", 0);
        o.versiones = true;
        assert_eq!(linea_comando(&o), "nmap -sn -T4 192.168.1.0/24");
        o.perfil = 2;
        o.puertos = "22,80".into();
        assert_eq!(linea_comando(&o), "nmap -sV -p 22,80 -T4 192.168.1.0/24");
    }

    #[test]
    fn xml_nmap() {
        let x = r#"<host><status state="up" reason="arp-response"/><address addr="10.0.0.5" addrtype="ipv4"/><address addr="b8:27:eb:00:00:01" addrtype="mac" vendor="Raspberry Pi Foundation"/><hostnames><hostname name="pi.lan" type="PTR"/></hostnames><ports><port protocol="tcp" portid="22"><state state="open" reason="syn-ack"/><service name="ssh" product="OpenSSH" version="9.2p1"/></port></ports><os><osmatch name="Linux 5.X" accuracy="96"/></os></host>"#;
        let d = roxmltree::Document::parse(x).unwrap();
        let e = equipo_xml(d.root_element()).unwrap();
        assert_eq!(e.ip, "10.0.0.5");
        assert_eq!(e.nombre, "pi.lan");
        assert_eq!(e.puertos[0].producto, "OpenSSH");
        assert_eq!(e.so_precision, 96);
        assert_eq!(tipo_de(&e), Tipo::Linux);
    }

    #[test]
    fn motor_local() {
        // Servidor de prueba en un puerto efímero de 127.0.0.1
        let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto = srv.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in srv.incoming().flatten() {
                let mut c = c;
                let _ = c.write_all(b"SSH-2.0-OpenSSH_9.6p1 Ubuntu-3ubuntu13\r\n");
            }
        });
        let mut o = opc("127.0.0.1", 1);
        o.puertos = format!("1-1024,{puerto}");
        o.versiones = true;
        let t = Instant::now();
        let (eqs, ps) = ejecutar(&o);
        eprintln!("127.0.0.1: {:?} en {:?}", ps.get("127.0.0.1").map(|v| v.iter().map(|p| (p.numero, p.producto.clone(), p.version.clone())).collect::<Vec<_>>()), t.elapsed());
        assert!(eqs.iter().any(|e| e.ip == "127.0.0.1" && e.este_equipo));
        let p = ps["127.0.0.1"].iter().filter(|p| p.numero == puerto).last().unwrap();
        assert_eq!(p.producto, "OpenSSH");
        assert_eq!(p.version, "9.6p1");
    }

    /// Barrido ligero de la red local: `cargo test -- --ignored --nocapture red_local`
    #[test]
    #[ignore]
    fn red_local() {
        let ent = detectar_entorno();
        let Some((red, _)) = ent.redes.first().cloned() else { return };
        let mut o = opc(&red, 0);
        o.tiempo = 4;
        let t = Instant::now();
        let (eqs, _) = ejecutar(&o);
        let mut ips: Vec<(String, String, String, String)> = vec![];
        for e in &eqs {
            if let Some(x) = ips.iter_mut().find(|x| x.0 == e.ip) {
                if !e.nombre.is_empty() {
                    x.1 = e.nombre.clone();
                }
            } else {
                ips.push((e.ip.clone(), e.nombre.clone(), e.fabricante.clone(), e.motivo.clone()));
            }
        }
        ips.sort_by_key(|x| ip_num(&x.0));
        for x in &ips {
            eprintln!("{:<16} {:<28} {:<30} {}", x.0, x.1, x.2, x.3);
        }
        eprintln!("{red}: {} equipos en {:?}", ips.len(), t.elapsed());
        // Puertos rápidos sobre la puerta de enlace
        if let Some((g, _)) = ent.puerta {
            let t = Instant::now();
            let (_, ps) = ejecutar(&opc(&g.to_string(), 1));
            eprintln!("{g}: {:?} en {:?}", ps.values().flatten().map(|p| (p.numero, p.servicio.clone())).collect::<Vec<_>>(), t.elapsed());
        }
    }
}
