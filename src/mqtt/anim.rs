//! Animaciones hechas a mano: curvas de suavizado, interpolaciones y un
//! "latido" que engancha un tick callback solo mientras haya algo que mover
//! (en reposo, cero redibujados).
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

/// Reloj monótono en segundos, para animaciones.
pub fn reloj() -> f64 {
    glib::monotonic_time() as f64 / 1_000_000.0
}

pub fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Muelle amortiguado: 0 → 1 con un rebote de ~15 %.
pub fn muelle(t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    1.0 - (-5.5 * t).exp() * (9.0 * t).cos()
}

/// Destello que decae: 1 al llegar el mensaje, 0 tras `dur` segundos.
pub fn destello(edad: f64, dur: f64) -> f64 {
    if !(0.0..dur).contains(&edad) {
        return 0.0;
    }
    let x = edad / dur;
    (1.0 - x) * (1.0 - x)
}

/// Interpolación de un valor numérico hacia un objetivo.
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    de: f64,
    a: f64,
    t0: f64,
    dur: f64,
}

impl Tween {
    pub fn new(v: f64) -> Tween {
        Tween { de: v, a: v, t0: 0.0, dur: 0.45 }
    }
    pub fn valor(&self, ahora: f64) -> f64 {
        let k = ease_out_cubic((ahora - self.t0) / self.dur);
        self.de + (self.a - self.de) * k
    }
    pub fn ir(&mut self, a: f64, ahora: f64) {
        if (a - self.a).abs() < f64::EPSILON {
            return;
        }
        self.de = self.valor(ahora);
        if !self.de.is_finite() {
            self.de = a;
        }
        self.a = a;
        self.t0 = ahora;
    }
    pub fn fijar(&mut self, v: f64) {
        *self = Tween { de: v, a: v, t0: 0.0, dur: self.dur };
    }
    pub fn objetivo(&self) -> f64 {
        self.a
    }
    pub fn activo(&self, ahora: f64) -> bool {
        ahora - self.t0 < self.dur
    }
}

/// Engancha un tick callback a un widget mientras `seguir()` sea cierto.
#[derive(Clone)]
pub struct Latido {
    w: glib::WeakRef<gtk::Widget>,
    activo: Rc<Cell<bool>>,
    seguir: Rc<dyn Fn() -> bool>,
}

impl Latido {
    pub fn new(w: &impl IsA<gtk::Widget>, seguir: impl Fn() -> bool + 'static) -> Latido {
        Latido { w: w.upcast_ref::<gtk::Widget>().downgrade(), activo: Rc::new(Cell::new(false)), seguir: Rc::new(seguir) }
    }

    /// Redibuja ya y sigue animando a 60 fps hasta que no quede nada que mover.
    pub fn despertar(&self) {
        let Some(w) = self.w.upgrade() else { return };
        w.queue_draw();
        if self.activo.get() || !w.is_mapped() {
            return;
        }
        self.activo.set(true);
        let activo = self.activo.clone();
        let seguir = self.seguir.clone();
        w.add_tick_callback(move |w, _| {
            w.queue_draw();
            if w.is_mapped() && seguir() {
                glib::ControlFlow::Continue
            } else {
                activo.set(false);
                glib::ControlFlow::Break
            }
        });
    }
}
