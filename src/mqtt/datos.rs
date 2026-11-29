//! Modelo de datos: árbol jerárquico de temas, historial por tema, series
//! numéricas y análisis del payload (JSON, texto o binario).
use super::anim::reloj;
use super::cliente::Mensaje;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

pub const HISTORIAL: usize = 50;
pub const PUNTOS: usize = 1500;
pub const CAMPOS_MAX: usize = 12;
pub const TEMAS_MAX: usize = 30_000;
/// Con muchos temas se guarda menos por tema, para acotar la memoria
const MUCHOS: usize = 2_000;

pub struct Serie {
    pub campo: String,
    pub pts: VecDeque<(f64, f64)>,
}

pub struct Nodo {
    pub nombre: String,
    pub ruta: String,
    pub padre: Option<usize>,
    pub hijos: Vec<usize>,
    pub profundidad: usize,
    pub abierto: bool,
    /// Momento (reloj monótono) del último cambio de apertura, para animar la flecha
    pub t_abrir: f64,
    pub ultimo: Option<Rc<Mensaje>>,
    pub resumen: String,
    pub cuenta: u64,
    /// Mensajes en todo el subárbol
    pub cuenta_sub: u64,
    /// Última actividad propia y del subárbol (reloj monótono)
    pub t_propio: f64,
    pub t_sub: f64,
    pub historial: VecDeque<Rc<Mensaje>>,
    pub series: Vec<Serie>,
}

impl Nodo {
    fn new(nombre: String, ruta: String, padre: Option<usize>, profundidad: usize) -> Nodo {
        Nodo {
            nombre,
            ruta,
            padre,
            hijos: vec![],
            profundidad,
            abierto: profundidad < 1,
            t_abrir: -10.0,
            ultimo: None,
            resumen: String::new(),
            cuenta: 0,
            cuenta_sub: 0,
            t_propio: -10.0,
            t_sub: -10.0,
            historial: VecDeque::new(),
            series: vec![],
        }
    }
    pub fn serie(&self, campo: &str) -> Option<&Serie> {
        self.series.iter().find(|s| s.campo == campo)
    }
}

pub struct Arbol {
    pub nodos: Vec<Nodo>,
    pub indice: HashMap<String, usize>,
    /// Filas visibles (índice, profundidad visual); se recalcula si `sucio`
    pub filas: Vec<usize>,
    pub sucio: bool,
    pub filtro: String,
    pub total: u64,
    pub lleno: bool,
}

impl Default for Arbol {
    fn default() -> Self {
        Self::new()
    }
}

impl Arbol {
    pub fn new() -> Arbol {
        let mut raiz = Nodo::new(String::new(), String::new(), None, 0);
        raiz.abierto = true;
        Arbol { nodos: vec![raiz], indice: HashMap::new(), filas: vec![], sucio: true, filtro: String::new(), total: 0, lleno: false }
    }

    pub fn vaciar(&mut self) {
        let filtro = std::mem::take(&mut self.filtro);
        *self = Arbol::new();
        self.filtro = filtro;
    }

    /// Inserta el mensaje y devuelve el nodo del tema.
    pub fn insertar(&mut self, m: Rc<Mensaje>) -> Option<usize> {
        let ahora = reloj();
        let idx = match self.indice.get(&m.tema) {
            Some(&i) => i,
            None => {
                if self.indice.len() >= TEMAS_MAX {
                    self.lleno = true;
                    return None;
                }
                self.crear(&m.tema)
            }
        };
        self.total += 1;
        let muchos = self.indice.len() >= MUCHOS;
        let (hist_max, puntos_max, campos_max) = if muchos { (10, 240, 6) } else { (HISTORIAL, PUNTOS, CAMPOS_MAX) };
        let nums = m.campos.clone();
        let resumen = m.resumen.clone();
        {
            let n = &mut self.nodos[idx];
            n.cuenta += 1;
            n.t_propio = ahora;
            n.resumen = resumen;
            n.historial.push_front(m.clone());
            n.historial.truncate(hist_max);
            for (campo, v) in nums {
                let pos = match n.series.iter().position(|s| s.campo == campo) {
                    Some(p) => p,
                    None if n.series.len() < campos_max => {
                        n.series.push(Serie { campo, pts: VecDeque::new() });
                        n.series.len() - 1
                    }
                    None => continue,
                };
                let s = &mut n.series[pos];
                s.pts.push_back((m.t, v));
                while s.pts.len() > puntos_max {
                    s.pts.pop_front();
                }
            }
            n.ultimo = Some(m);
        }
        // La actividad sube por los antepasados
        let mut cur = Some(idx);
        while let Some(i) = cur {
            let n = &mut self.nodos[i];
            n.cuenta_sub += 1;
            n.t_sub = ahora;
            cur = n.padre;
        }
        Some(idx)
    }

    fn crear(&mut self, tema: &str) -> usize {
        let mut cur = 0usize;
        let mut ruta = String::new();
        for (k, nivel) in tema.split('/').enumerate() {
            if k > 0 {
                ruta.push('/');
            }
            ruta.push_str(nivel);
            if let Some(&i) = self.indice.get(&ruta) {
                cur = i;
                continue;
            }
            let nuevo = self.nodos.len();
            let mut nodo = Nodo::new(nivel.to_string(), ruta.clone(), Some(cur), k + 1);
            // Con pocos temas, las ramas nuevas nacen desplegadas
            nodo.abierto = k == 0 || self.indice.len() < 300;
            self.nodos.push(nodo);
            // Hijos ordenados alfabéticamente
            let nodos = &self.nodos;
            let pos = nodos[cur].hijos.partition_point(|&h| nodos[h].nombre.as_str() < nivel);
            self.nodos[cur].hijos.insert(pos, nuevo);
            self.indice.insert(ruta.clone(), nuevo);
            cur = nuevo;
            self.sucio = true;
        }
        cur
    }

    pub fn alternar(&mut self, i: usize) {
        let n = &mut self.nodos[i];
        n.abierto = !n.abierto;
        n.t_abrir = reloj();
        self.sucio = true;
    }

    pub fn recalcular(&mut self) {
        if !self.sucio {
            return;
        }
        self.sucio = false;
        self.filas.clear();
        let f = self.filtro.to_lowercase();
        if f.is_empty() {
            let mut pila: Vec<usize> = self.nodos[0].hijos.iter().rev().copied().collect();
            while let Some(i) = pila.pop() {
                self.filas.push(i);
                if self.nodos[i].abierto {
                    pila.extend(self.nodos[i].hijos.iter().rev());
                }
            }
        } else {
            // Con filtro: coincidencias y sus antepasados, todo desplegado
            let mut ver = vec![false; self.nodos.len()];
            for (i, n) in self.nodos.iter().enumerate().skip(1) {
                if n.ruta.to_lowercase().contains(&f) {
                    let mut c = Some(i);
                    while let Some(j) = c {
                        if j == 0 || ver[j] {
                            break;
                        }
                        ver[j] = true;
                        c = self.nodos[j].padre;
                    }
                }
            }
            let mut pila: Vec<usize> = self.nodos[0].hijos.iter().rev().copied().collect();
            while let Some(i) = pila.pop() {
                if !ver[i] {
                    continue;
                }
                self.filas.push(i);
                pila.extend(self.nodos[i].hijos.iter().rev());
            }
        }
    }

    pub fn por_ruta(&self, ruta: &str) -> Option<&Nodo> {
        self.indice.get(ruta).map(|&i| &self.nodos[i])
    }
}

// ── Análisis del payload ─────────────────────────────────────────────────────

pub enum Contenido {
    Json(Value),
    Texto(String),
    Binario,
}

pub fn contenido(p: &[u8]) -> Contenido {
    match std::str::from_utf8(p) {
        Ok(s) => {
            let t = s.trim_start();
            if t.starts_with('{') || t.starts_with('[') {
                if let Ok(v) = serde_json::from_str::<Value>(s) {
                    return Contenido::Json(v);
                }
            }
            if s.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
                Contenido::Binario
            } else {
                Contenido::Texto(s.to_string())
            }
        }
        Err(_) => Contenido::Binario,
    }
}

/// Valor escalar de un texto: número, o booleano/ON-OFF como 1/0.
pub fn escalar(s: &str) -> Option<f64> {
    let t = s.trim();
    if let Ok(v) = t.parse::<f64>() {
        return v.is_finite().then_some(v);
    }
    booleano(t).map(|b| if b { 1.0 } else { 0.0 })
}

pub fn booleano(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "si" | "sí" | "open" | "abierto" | "encendido" => Some(true),
        "off" | "false" | "no" | "closed" | "cerrado" | "apagado" => Some(false),
        _ => None,
    }
}

fn aplanar(v: &Value, ruta: &mut String, sal: &mut Vec<(String, f64)>) {
    if sal.len() >= CAMPOS_MAX {
        return;
    }
    match v {
        Value::Number(n) => {
            if let Some(x) = n.as_f64() {
                sal.push((ruta.clone(), x));
            }
        }
        Value::Bool(b) => sal.push((ruta.clone(), if *b { 1.0 } else { 0.0 })),
        Value::String(s) => {
            if let Ok(x) = s.trim().parse::<f64>() {
                if x.is_finite() {
                    sal.push((ruta.clone(), x));
                }
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                let l = ruta.len();
                if !ruta.is_empty() {
                    ruta.push('.');
                }
                ruta.push_str(k);
                aplanar(x, ruta, sal);
                ruta.truncate(l);
            }
        }
        Value::Array(a) => {
            for (k, x) in a.iter().enumerate().take(8) {
                let l = ruta.len();
                if !ruta.is_empty() {
                    ruta.push('.');
                }
                ruta.push_str(&k.to_string());
                aplanar(x, ruta, sal);
                ruta.truncate(l);
            }
        }
        Value::Null => {}
    }
}

/// Campos numéricos y resumen de una línea.
pub fn analizar_rapido(p: &[u8]) -> (Vec<(String, f64)>, String) {
    let mut nums = vec![];
    let resumen = match contenido(p) {
        Contenido::Json(v) => {
            let mut r = String::new();
            aplanar(&v, &mut r, &mut nums);
            recortar(&v.to_string(), 120)
        }
        Contenido::Texto(s) => {
            if let Some(x) = escalar(&s) {
                nums.push((String::new(), x));
            }
            recortar(s.lines().next().unwrap_or(""), 120)
        }
        Contenido::Binario => format!("⟨{} bytes⟩", p.len()),
    };
    (nums, resumen)
}

/// Valor de un campo (ruta con puntos) en un payload.
pub fn campo_texto(p: &[u8], campo: &str) -> Option<String> {
    let s = std::str::from_utf8(p).ok()?;
    if campo.is_empty() {
        return Some(s.trim().to_string());
    }
    let mut v: Value = serde_json::from_str(s).ok()?;
    for parte in campo.split('.') {
        v = match v {
            Value::Object(mut o) => o.remove(parte)?,
            Value::Array(mut a) => {
                let i: usize = parte.parse().ok()?;
                if i < a.len() { a.swap_remove(i) } else { return None }
            }
            _ => return None,
        };
    }
    Some(match v {
        Value::String(s) => s,
        o => o.to_string(),
    })
}

pub fn recortar(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut r: String = s.chars().take(n).collect();
        r.push('…');
        r
    }
}

// ── Formatos ─────────────────────────────────────────────────────────────────

/// Número con coma decimal y precisión según la magnitud.
pub fn num(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    let a = v.abs();
    let s = if a == 0.0 || a >= 1000.0 || (v.fract() == 0.0 && a < 1e15) {
        format!("{v:.0}")
    } else if a >= 100.0 {
        format!("{v:.1}")
    } else if a >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.3}")
    };
    s.replace('.', ",")
}

pub fn cuenta(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{},{}M", n / 1_000_000, (n % 1_000_000) / 100_000)
    } else if n >= 10_000 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}

pub fn hora(t: f64, ms: bool) -> String {
    let d = gtk::glib::DateTime::from_unix_local(t as i64).ok();
    let base = d.and_then(|d| d.format("%H:%M:%S").ok()).map(|s| s.to_string()).unwrap_or_default();
    if ms { format!("{base}.{:03}", ((t.fract()) * 1000.0) as u32) } else { base }
}

pub fn fecha_hora(t: f64) -> String {
    let d = gtk::glib::DateTime::from_unix_local(t as i64).ok();
    let base = d.and_then(|d| d.format("%d/%m/%Y %H:%M:%S").ok()).map(|s| s.to_string()).unwrap_or_default();
    format!("{base}.{:03}", ((t.fract()) * 1000.0) as u32)
}

pub fn tam(n: usize) -> String {
    if n >= 1024 * 1024 {
        format!("{} MB", num(n as f64 / 1048576.0))
    } else if n >= 1024 {
        format!("{} KB", num(n as f64 / 1024.0))
    } else {
        format!("{n} B")
    }
}
