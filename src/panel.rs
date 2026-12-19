//! Un panel de archivos: barra con migas de pan, lista o rejilla, filtro
//! instantáneo, arrastrar y soltar y pie con el resumen.
//! La ventana tiene uno o dos (pantalla partida).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::archivos::{self, Entrada, Orden};
use crate::config;
use crate::etiquetas;
use crate::papelera;
use crate::remoto::{self, Conexion};
use crate::trabajos::Sitio;
use crate::ui;

#[derive(Clone, Debug)]
pub enum Ubic {
    Local(PathBuf),
    Remota(Arc<Conexion>, String),
    Etiqueta(String),
    /// La papelera (todas: la de casa y las de los discos montados).
    Papelera,
}

impl Ubic {
    fn igual(&self, o: &Ubic) -> bool {
        match (self, o) {
            (Ubic::Local(a), Ubic::Local(b)) => a == b,
            (Ubic::Remota(c, a), Ubic::Remota(d, b)) => Arc::ptr_eq(c, d) && a == b,
            (Ubic::Etiqueta(a), Ubic::Etiqueta(b)) => a == b,
            (Ubic::Papelera, Ubic::Papelera) => true,
            _ => false,
        }
    }
}

/// Lo que el panel le pide a la ventana.
pub trait Anfitrion {
    fn panel_enfocado(&self, i: usize);
    fn menu_contextual(&self, i: usize, w: &gtk::Widget, x: f64, y: f64, sobre_elemento: bool);
    fn ubicacion_cambiada(&self, i: usize);
    fn soltar(&self, i: usize, origen: Sitio, rutas: Vec<String>, mover: bool);
}

struct CacheMiniaturas {
    mapa: HashMap<String, gdk::Texture>,
    orden: VecDeque<String>,
}

impl CacheMiniaturas {
    fn new() -> Self {
        Self { mapa: HashMap::new(), orden: VecDeque::new() }
    }

    fn obtener(&mut self, clave: &str) -> Option<gdk::Texture> {
        let t = self.mapa.get(clave).cloned()?;
        if let Some(pos) = self.orden.iter().position(|k| k == clave) {
            self.orden.remove(pos);
            self.orden.push_back(clave.to_string());
        }
        Some(t)
    }

    fn insertar(&mut self, clave: String, t: gdk::Texture) {
        if self.mapa.contains_key(&clave) {
            if let Some(pos) = self.orden.iter().position(|k| k == &clave) {
                self.orden.remove(pos);
            }
            self.orden.push_back(clave.clone());
            self.mapa.insert(clave, t);
            return;
        }
        while self.orden.len() >= 200 {
            if let Some(vieja) = self.orden.pop_front() {
                self.mapa.remove(&vieja);
            }
        }
        self.orden.push_back(clave.clone());
        self.mapa.insert(clave, t);
    }
}

struct TareaMini {
    ruta: String,
    clave: String,
    mini: gtk::Picture,
    pila: gtk::Stack,
    item: glib::WeakRef<gtk::ListItem>,
}

thread_local! {
    /// Lo que se está arrastrando desde un panel (para saber de qué servidor viene).
    static ARRASTRE: RefCell<Option<(Sitio, Vec<String>)>> = const { RefCell::new(None) };
    static MINIATURAS: RefCell<CacheMiniaturas> = RefCell::new(CacheMiniaturas::new());
    static MINI_COLA: RefCell<VecDeque<TareaMini>> = const { RefCell::new(VecDeque::new()) };
    static MINI_EN_CURSO: Cell<usize> = const { Cell::new(0) };
    /// Filas y celdas creadas, para repintar sus etiquetas en el sitio: GTK
    /// reutiliza los elementos que no cambian y no los vuelve a enlazar.
    static ELEMENTOS: RefCell<Vec<glib::WeakRef<gtk::ListItem>>> = const { RefCell::new(Vec::new()) };
}

/// En la papelera, de dónde viene cada cosa y cuándo se borró.
fn papelera_ayuda(ruta: &str) -> Option<String> {
    if !ruta.contains("/Trash/files/") && !ruta.contains("/.Trash") {
        return None;
    }
    let p = Path::new(ruta);
    if papelera::esta_en_papelera(p) { papelera::descripcion(p) } else { None }
}

fn recordar_elemento(item: &gtk::ListItem) {
    ELEMENTOS.with_borrow_mut(|v| {
        v.retain(|w| w.upgrade().is_some());
        v.push(item.downgrade());
    });
}

/// Etiquetas de una fila de la lista: barra de color y el icono teñido o con aura.
fn etiquetas_fila(f: &Fila, e: &Entrada) {
    let etqs = if e.remota { Vec::new() } else { etiquetas::de(&e.ruta) };
    let tipo = if e.dir { Some(archivos::icono_carpeta(&e.ruta)) } else { None };
    etiquetas::pintar_icono(&f.icono, None, &e.icono(), tipo, &etqs);
    *f.color.borrow_mut() = etqs.iter().map(|x| etiquetas::rgba(&x.color)).collect();
    f.marca.queue_draw();
}

/// Etiquetas de una celda de la rejilla: icono teñido o con aura (también la miniatura).
fn etiquetas_celda(c: &Celda, e: &Entrada) {
    let etqs = if e.remota { Vec::new() } else { etiquetas::de(&e.ruta) };
    let tipo = if e.dir { Some(archivos::icono_carpeta(&e.ruta)) } else { None };
    etiquetas::pintar_icono(&c.icono, Some(&c.mini), &e.icono(), tipo, &etqs);
}

thread_local! {
    /// Todos los paneles vivos, para aplicarles el orden por defecto cuando cambia en Personalizar.
    static PANELES: RefCell<Vec<Weak<Panel>>> = const { RefCell::new(Vec::new()) };
}

/// Aplica el orden por defecto de los ajustes a todos los paneles abiertos.
pub fn aplicar_orden_defecto() {
    let vivos: Vec<Rc<Panel>> = PANELES.with_borrow_mut(|v| {
        v.retain(|w| w.strong_count() > 0);
        v.iter().filter_map(|w| w.upgrade()).collect()
    });
    for p in vivos {
        p.poner_orden_defecto();
    }
}

/// Lleva a la carpeta de inicio los paneles abiertos dentro de `puntos` (unidad expulsada).
pub fn salir_de(puntos: &[std::path::PathBuf]) {
    let vivos: Vec<Rc<Panel>> = PANELES.with_borrow(|v| v.iter().filter_map(|w| w.upgrade()).collect());
    for p in vivos {
        if let Ubic::Local(r) = p.ubic()
            && crate::expulsar::dentro(&r, puntos)
        {
            p.ir_local(archivos::casa());
        }
    }
}

/// Vuelve a pintar las etiquetas y formas de carpeta de todos los elementos visibles.
pub fn repintar_todos() {
    repintar_etiquetas();
}

/// Vuelve a pintar las etiquetas de todos los elementos que hay en pantalla.
fn repintar_etiquetas() {
    let vivos: Vec<gtk::ListItem> = ELEMENTOS.with_borrow(|v| v.iter().filter_map(|w| w.upgrade()).collect());
    for item in vivos {
        let (Some(e), Some(caja)) = (objeto_entrada(&item), item.child()) else { continue };
        unsafe {
            if let Some(f) = caja.data::<Fila>("fila") {
                etiquetas_fila(f.as_ref(), &e);
            } else if let Some(c) = caja.data::<Celda>("celda") {
                etiquetas_celda(c.as_ref(), &e);
            }
        }
    }
}

const MARCA_ARRASTRE: &str = "teseo:arrastre";

struct Fila {
    marca: gtk::DrawingArea,
    color: Rc<RefCell<Vec<gdk::RGBA>>>,
    icono: gtk::Image,
    nombre: gtk::Label,
    tam: gtk::Label,
    fecha: gtk::Label,
}

struct Celda {
    icono: gtk::Image,
    mini: gtk::Picture,
    pila: gtk::Stack,
    nombre: gtk::Label,
}

pub struct Panel {
    yo: Weak<Panel>,
    pub raiz: gtk::Box,
    pub indice: usize,
    anfitrion: RefCell<Option<Weak<dyn Anfitrion>>>,
    ubic: RefCell<Ubic>,
    atras: RefCell<Vec<Ubic>>,
    adelante: RefCell<Vec<Ubic>>,
    entradas: RefCell<Vec<Entrada>>,
    store: gio::ListStore,
    pub sel: gtk::MultiSelection,
    pub lista: gtk::ListView,
    pub rejilla: gtk::GridView,
    pila_vista: gtk::Stack,
    contenido: gtk::Stack,
    vacio_icono: gtk::Label,
    vacio_texto: gtk::Label,
    migas: gtk::Box,
    pila_ruta: gtk::Stack,
    ruta_entrada: gtk::Entry,
    pub filtro: gtk::SearchEntry,
    filtro_rev: gtk::Revealer,
    recursivo: gtk::ToggleButton,
    pie: gtk::Label,
    pie_der: gtk::Label,
    columnas: gtk::Box,
    btn_atras: gtk::Button,
    btn_adelante: gtk::Button,
    btn_vista: gtk::Button,
    /// Orden de la rejilla (en la lista se ordena desde las cabeceras de columna).
    btn_ordenar: gtk::Button,
    orden: Cell<Orden>,
    inverso: Cell<bool>,
    carpetas_primero: Cell<bool>,
    pub ocultos: Cell<bool>,
    pub en_rejilla: Cell<bool>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    generacion: Cell<u64>,
    recarga_pendiente: Cell<bool>,
    btn_orden: RefCell<Vec<(Orden, gtk::Button)>>,
    /// Modo selector (diálogo Abrir/Guardar del portal): `None` en el uso normal.
    sel_modo: RefCell<Option<ModoSel>>,
}

/// Cómo se comporta un panel que sirve de selector de archivos.
pub struct ModoSel {
    pub multiple: bool,
    /// Solo se listan carpetas.
    pub solo_carpetas: bool,
    /// Filtro de tipos para los archivos (las carpetas siempre se ven).
    pub filtro: Option<Rc<dyn Fn(&Entrada) -> bool>>,
    /// Doble clic o Intro sobre un archivo.
    pub al_activar: Rc<dyn Fn(Entrada)>,
    /// Cambió la selección.
    pub al_cambiar: Rc<dyn Fn()>,
}

impl Panel {
    pub fn new(indice: usize, inicio: Ubic) -> Rc<Panel> {
        Rc::new_cyclic(|yo: &Weak<Panel>| {
            let raiz = gtk::Box::new(gtk::Orientation::Vertical, 0);
            raiz.add_css_class("panel");
            raiz.set_hexpand(true);
            raiz.set_vexpand(true);

            // ── Barra: atrás, adelante, arriba, migas, vista ──
            let barra = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            barra.add_css_class("barra");
            let btn_atras = ui::boton("\u{f053}", "Atrás (Alt+←)");
            let btn_adelante = ui::boton("\u{f054}", "Adelante (Alt+→)");
            let btn_arriba = ui::boton("\u{f077}", "Subir (Alt+↑)");
            barra.append(&btn_atras);
            barra.append(&btn_adelante);
            barra.append(&btn_arriba);
            let migas = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            let migas_scroll = gtk::ScrolledWindow::new();
            migas_scroll.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
            migas_scroll.set_child(Some(&migas));
            migas_scroll.set_hexpand(true);
            let marco_migas = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            marco_migas.add_css_class("migas");
            marco_migas.append(&migas_scroll);
            let ruta_entrada = gtk::Entry::new();
            ruta_entrada.set_hexpand(true);
            ruta_entrada.set_width_chars(4);
            ruta_entrada.set_placeholder_text(Some("Escribe una ruta (~/, /, sftp://…)"));
            let pila_ruta = gtk::Stack::new();
            pila_ruta.set_hhomogeneous(false);
            pila_ruta.set_transition_type(gtk::StackTransitionType::Crossfade);
            pila_ruta.set_transition_duration(140);
            pila_ruta.add_named(&marco_migas, Some("migas"));
            pila_ruta.add_named(&ruta_entrada, Some("entrada"));
            pila_ruta.set_hexpand(true);
            pila_ruta.set_margin_start(4);
            pila_ruta.set_margin_end(4);
            barra.append(&pila_ruta);
            let btn_buscar = ui::boton("\u{f002}", "Filtrar / buscar (Ctrl+F)");
            let btn_vista = ui::boton("\u{f00a}", "Lista o rejilla (Ctrl+1 / Ctrl+2)");
            let btn_ordenar = ui::boton("\u{f160}", "Ordenar carpetas y archivos");
            btn_ordenar.set_visible(false);
            barra.append(&btn_buscar);
            barra.append(&btn_ordenar);
            barra.append(&btn_vista);
            raiz.append(&barra);

            // ── Filtro ──
            let filtro = gtk::SearchEntry::new();
            filtro.set_placeholder_text(Some("Filtrar… (Esc para cerrar)"));
            filtro.set_hexpand(true);
            filtro.set_width_chars(4);
            let recursivo = gtk::ToggleButton::new();
            recursivo.add_css_class("boton");
            recursivo.set_child(Some(&ui::etiqueta("\u{f0e8} subcarpetas", "nf")));
            recursivo.set_tooltip_text(Some("Buscar también dentro de las subcarpetas"));
            let fila_filtro = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            fila_filtro.add_css_class("filtro");
            fila_filtro.append(&filtro);
            fila_filtro.append(&recursivo);
            let filtro_rev = gtk::Revealer::new();
            filtro_rev.set_transition_type(gtk::RevealerTransitionType::SlideDown);
            filtro_rev.set_transition_duration(180);
            filtro_rev.set_child(Some(&fila_filtro));
            filtro_rev.set_visible(false);
            filtro_rev.connect_child_revealed_notify(|r| {
                if !r.is_child_revealed() && !r.reveals_child() {
                    r.set_visible(false);
                }
            });
            raiz.append(&filtro_rev);

            // ── Columnas (solo en lista) ──
            let columnas = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            columnas.add_css_class("columnas");
            raiz.append(&columnas);

            // ── Modelo y vistas ──
            let store = gio::ListStore::new::<glib::BoxedAnyObject>();
            let sel = gtk::MultiSelection::new(Some(store.clone()));
            let lista = gtk::ListView::new(Some(sel.clone()), Some(fabrica_fila(yo.clone())));
            lista.add_css_class("lista");
            lista.set_enable_rubberband(true);
            let rejilla = gtk::GridView::new(None::<gtk::SelectionModel>, Some(fabrica_celda(yo.clone())));
            rejilla.add_css_class("rejilla");
            rejilla.set_enable_rubberband(true);
            rejilla.set_max_columns(24);
            rejilla.set_min_columns(1);
            let s1 = gtk::ScrolledWindow::new();
            s1.set_child(Some(&lista));
            let s2 = gtk::ScrolledWindow::new();
            s2.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            s2.set_child(Some(&rejilla));
            let pila_vista = gtk::Stack::new();
            pila_vista.set_hhomogeneous(false);
            pila_vista.set_vhomogeneous(false);
            pila_vista.set_transition_type(gtk::StackTransitionType::Crossfade);
            pila_vista.set_transition_duration(180);
            pila_vista.add_named(&s1, Some("lista"));
            pila_vista.add_named(&s2, Some("rejilla"));
            // Ctrl + rueda del ratón: más grande / más pequeño
            {
                let rueda = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
                rueda.set_propagation_phase(gtk::PropagationPhase::Capture);
                rueda.connect_scroll(|c, _, dy| {
                    if !c.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) || dy == 0.0 {
                        return glib::Propagation::Proceed;
                    }
                    if let Some(w) = c.widget() {
                        let _ = w.activate_action(if dy < 0.0 { "win.zoom-mas" } else { "win.zoom-menos" }, None);
                    }
                    glib::Propagation::Stop
                });
                pila_vista.add_controller(rueda);
            }

            let vacio = gtk::Box::new(gtk::Orientation::Vertical, 8);
            vacio.add_css_class("vacio");
            vacio.set_valign(gtk::Align::Center);
            let vacio_icono = ui::etiqueta("\u{f07c}", "grande");
            let vacio_texto = ui::etiqueta("Carpeta vacía", "");
            vacio_texto.set_wrap(true);
            vacio_texto.set_justify(gtk::Justification::Center);
            vacio.append(&vacio_icono);
            vacio.append(&vacio_texto);

            let contenido = gtk::Stack::new();
            contenido.add_css_class("contenido");
            contenido.set_hhomogeneous(false);
            contenido.set_vhomogeneous(false);
            contenido.set_transition_type(gtk::StackTransitionType::Crossfade);
            contenido.set_transition_duration(160);
            contenido.add_named(&pila_vista, Some("vista"));
            contenido.add_named(&vacio, Some("vacio"));
            contenido.set_vexpand(true);
            raiz.append(&contenido);

            // ── Pie ──
            let pie_caja = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            pie_caja.add_css_class("pie");
            let pie = ui::etiqueta("", "");
            pie.set_xalign(0.0);
            pie.set_hexpand(true);
            pie.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let pie_der = ui::etiqueta("", "");
            pie_caja.append(&pie);
            pie_caja.append(&pie_der);
            raiz.append(&pie_caja);

            let ajustes = config::cargar_ajustes();
            let p = Panel {
                yo: yo.clone(),
                raiz,
                indice,
                anfitrion: RefCell::new(None),
                ubic: RefCell::new(inicio),
                atras: RefCell::new(Vec::new()),
                adelante: RefCell::new(Vec::new()),
                entradas: RefCell::new(Vec::new()),
                store,
                sel,
                lista,
                rejilla,
                pila_vista,
                contenido,
                vacio_icono,
                vacio_texto,
                migas,
                pila_ruta,
                ruta_entrada,
                filtro,
                filtro_rev,
                recursivo,
                pie,
                pie_der,
                columnas,
                btn_atras,
                btn_adelante,
                btn_vista,
                btn_ordenar,
                orden: Cell::new(ajustes.orden),
                inverso: Cell::new(ajustes.orden_inverso),
                carpetas_primero: Cell::new(ajustes.carpetas_primero),
                ocultos: Cell::new(false),
                en_rejilla: Cell::new(false),
                monitor: RefCell::new(None),
                generacion: Cell::new(0),
                recarga_pendiente: Cell::new(false),
                btn_orden: RefCell::new(Vec::new()),
                sel_modo: RefCell::new(None),
            };
            p.conectar(yo.clone(), &btn_arriba, &btn_buscar, &marco_migas);
            p.marcar_orden();
            PANELES.with_borrow_mut(|v| v.push(yo.clone()));
            p
        })
    }

    pub fn poner_anfitrion(&self, a: Weak<dyn Anfitrion>) {
        *self.anfitrion.borrow_mut() = Some(a);
    }

    fn anfitrion(&self) -> Option<Rc<dyn Anfitrion>> {
        self.anfitrion.borrow().as_ref().and_then(|w| w.upgrade())
    }

    fn conectar(&self, yo: Weak<Panel>, arriba: &gtk::Button, buscar: &gtk::Button, marco_migas: &gtk::Box) {
        let w = yo.clone();
        self.btn_atras.connect_clicked(move |_| {
            if let Some(p) = w.upgrade() {
                p.atras();
            }
        });
        let w = yo.clone();
        self.btn_adelante.connect_clicked(move |_| {
            if let Some(p) = w.upgrade() {
                p.adelante();
            }
        });
        let w = yo.clone();
        arriba.connect_clicked(move |_| {
            if let Some(p) = w.upgrade() {
                p.subir();
            }
        });
        let w = yo.clone();
        buscar.connect_clicked(move |_| {
            if let Some(p) = w.upgrade() {
                p.mostrar_filtro("");
            }
        });
        let w = yo.clone();
        self.btn_ordenar.connect_clicked(move |b| {
            if let Some(p) = w.upgrade() {
                p.menu_orden(b);
            }
        });
        let w = yo.clone();
        self.btn_vista.connect_clicked(move |_| {
            if let Some(p) = w.upgrade() {
                p.poner_rejilla(!p.en_rejilla.get());
            }
        });

        // Activar (doble clic / Intro).
        let w = yo.clone();
        self.lista.connect_activate(move |_, pos| {
            if let Some(p) = w.upgrade() {
                p.activar(pos);
            }
        });
        let w = yo.clone();
        self.rejilla.connect_activate(move |_, pos| {
            if let Some(p) = w.upgrade() {
                p.activar(pos);
            }
        });
        let w = yo.clone();
        self.sel.connect_selection_changed(move |_, pos, n| {
            if let Some(p) = w.upgrade() {
                p.actualizar_pie();
                p.selector_cambio(pos, n);
            }
        });

        // Al pulsar en cualquier sitio del panel pasa a ser el activo.
        let gc = gtk::GestureClick::new();
        gc.set_button(0);
        gc.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = yo.clone();
        gc.connect_pressed(move |g, _, _, _| {
            if let Some(p) = w.upgrade() {
                if let Some(a) = p.anfitrion() {
                    a.panel_enfocado(p.indice);
                }
                // Botones 8/9 del ratón: atrás / adelante.
                match g.current_button() {
                    8 => p.atras(),
                    9 => p.adelante(),
                    _ => {}
                }
            }
        });
        self.raiz.add_controller(gc);
        let foco = gtk::EventControllerFocus::new();
        let w = yo.clone();
        foco.connect_enter(move |_| {
            if let Some(p) = w.upgrade()
                && let Some(a) = p.anfitrion()
            {
                a.panel_enfocado(p.indice);
            }
        });
        self.raiz.add_controller(foco);

        // Clic derecho en una zona vacía: menú de la carpeta.
        for v in [self.lista.clone().upcast::<gtk::Widget>(), self.rejilla.clone().upcast()] {
            let gc = gtk::GestureClick::builder().button(3).build();
            let w = yo.clone();
            gc.connect_pressed(move |g, _, x, y| {
                if let Some(p) = w.upgrade()
                    && let Some(a) = p.anfitrion()
                    && let Some(wid) = g.widget()
                {
                    p.sel.unselect_all();
                    a.menu_contextual(p.indice, &wid, x, y, false);
                }
            });
            v.add_controller(gc);
        }

        // Escribir sobre la lista abre el filtro (como en macOS).
        for v in [self.lista.clone().upcast::<gtk::Widget>(), self.rejilla.clone().upcast()] {
            let k = gtk::EventControllerKey::new();
            let w = yo.clone();
            k.connect_key_pressed(move |_, tecla, _, m| {
                let Some(p) = w.upgrade() else { return glib::Propagation::Proceed };
                if m.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK) {
                    return glib::Propagation::Proceed;
                }
                if tecla == gdk::Key::BackSpace {
                    p.subir();
                    return glib::Propagation::Stop;
                }
                if let Some(c) = tecla.to_unicode()
                    && !c.is_control()
                    && c != ' '
                {
                    p.mostrar_filtro(&c.to_string());
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            v.add_controller(k);
        }

        // Filtro.
        let w = yo.clone();
        self.filtro.connect_search_changed(move |_| {
            if let Some(p) = w.upgrade() {
                p.aplicar_filtro();
            }
        });
        let w = yo.clone();
        self.recursivo.connect_toggled(move |_| {
            if let Some(p) = w.upgrade() {
                p.aplicar_filtro();
            }
        });
        let w = yo.clone();
        self.filtro.connect_stop_search(move |_| {
            if let Some(p) = w.upgrade() {
                p.cerrar_filtro();
            }
        });
        let w = yo.clone();
        self.filtro.connect_activate(move |_| {
            if let Some(p) = w.upgrade() {
                if p.store.n_items() > 0 {
                    p.sel.select_item(0, true);
                    p.activar(0);
                }
            }
        });
        let k = gtk::EventControllerKey::new();
        let w = yo.clone();
        k.connect_key_pressed(move |_, tecla, _, _| {
            if tecla == gdk::Key::Down
                && let Some(p) = w.upgrade()
            {
                p.enfocar_vista();
                if p.store.n_items() > 0 {
                    p.sel.select_item(0, true);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.filtro.add_controller(k);

        // Ruta escrita a mano.
        let gc = gtk::GestureClick::new();
        let w = yo.clone();
        gc.connect_released(move |g, n, _, _| {
            // Doble clic en el hueco de las migas: escribir la ruta.
            if n >= 2
                && let Some(p) = w.upgrade()
            {
                g.set_state(gtk::EventSequenceState::Claimed);
                p.editar_ruta();
            }
        });
        marco_migas.add_controller(gc);
        let w = yo.clone();
        self.ruta_entrada.connect_activate(move |e| {
            if let Some(p) = w.upgrade() {
                let t = e.text().to_string();
                p.pila_ruta.set_visible_child_name("migas");
                p.ir_a_texto(&t);
            }
        });
        let k = gtk::EventControllerKey::new();
        let w = yo.clone();
        k.connect_key_pressed(move |_, tecla, _, _| {
            if tecla == gdk::Key::Escape
                && let Some(p) = w.upgrade()
            {
                p.pila_ruta.set_visible_child_name("migas");
                p.enfocar_vista();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.ruta_entrada.add_controller(k);

        // Soltar archivos sobre el panel.
        let dt = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY | gdk::DragAction::MOVE);
        dt.set_types(&[gdk::FileList::static_type(), String::static_type()]);
        let w = yo.clone();
        dt.connect_drop(move |t, v, _, _| {
            let Some(p) = w.upgrade() else { return false };
            let mover = t.current_event_state().contains(gdk::ModifierType::SHIFT_MASK);
            let (origen, rutas) = if let Ok(s) = v.get::<String>() {
                if s != MARCA_ARRASTRE {
                    return false;
                }
                match ARRASTRE.with_borrow(|a| a.clone()) {
                    Some(x) => x,
                    None => return false,
                }
            } else if let Ok(fl) = v.get::<gdk::FileList>() {
                let r: Vec<String> = fl.files().iter().filter_map(|f| f.path()).map(|p| p.to_string_lossy().into_owned()).collect();
                (Sitio::Local, r)
            } else {
                return false;
            };
            if let Some(a) = p.anfitrion() {
                a.soltar(p.indice, origen, rutas, mover);
            }
            true
        });
        self.raiz.add_controller(dt);

        // Recargar al cambiar las etiquetas.
        let w = yo.clone();
        etiquetas::al_cambiar(move || {
            if let Some(p) = w.upgrade() {
                if matches!(&*p.ubic.borrow(), Ubic::Etiqueta(_)) {
                    p.recargar();
                } else {
                    p.repintar();
                }
            }
        });

        self.construir_columnas(yo);
    }

    fn construir_columnas(&self, yo: Weak<Panel>) {
        let mk = |t: &str, o: Orden, expand: bool, ancho: i32| {
            let b = gtk::Button::with_label(t);
            b.set_hexpand(expand);
            if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                l.set_xalign(if expand { 0.0 } else { 1.0 });
            }
            if ancho > 0 {
                b.set_width_request(ancho);
            }
            let w = yo.clone();
            b.connect_clicked(move |_| {
                if let Some(p) = w.upgrade() {
                    if p.orden.get() == o {
                        p.inverso.set(!p.inverso.get());
                    } else {
                        p.orden.set(o);
                        p.inverso.set(o.descendente_natural());
                    }
                    p.reordenar();
                }
            });
            b
        };
        let n = mk("NOMBRE", Orden::Nombre, true, 0);
        n.set_margin_start(30);
        let ti = mk("TIPO", Orden::Tipo, false, 60);
        let t = mk("TAMAÑO", Orden::Tam, false, 86);
        let f = mk("MODIFICADO", Orden::Fecha, false, 120);
        for b in [&n, &ti, &t, &f] {
            self.columnas.append(b);
        }
        *self.btn_orden.borrow_mut() = vec![(Orden::Nombre, n), (Orden::Tipo, ti), (Orden::Tam, t), (Orden::Fecha, f)];
        self.marcar_orden();
    }

    fn marcar_orden(&self) {
        for (o, b) in self.btn_orden.borrow().iter() {
            let base = match o {
                Orden::Nombre => "NOMBRE",
                Orden::Tipo => "TIPO",
                Orden::Tam => "TAMAÑO",
                Orden::Fecha => "MODIFICADO",
            };
            if *o == self.orden.get() {
                b.add_css_class("orden");
                b.set_label(&format!("{base} {}", if self.inverso.get() { "↓" } else { "↑" }));
            } else {
                b.remove_css_class("orden");
                b.set_label(base);
            }
        }
    }

    /// Vuelve al orden por defecto de los ajustes.
    fn poner_orden_defecto(&self) {
        let a = config::cargar_ajustes();
        self.orden.set(a.orden);
        self.inverso.set(a.orden_inverso);
        self.carpetas_primero.set(a.carpetas_primero);
        self.reordenar();
    }

    /// Ventana emergente del botón de orden (rejilla): campo, dirección y carpetas primero.
    fn menu_orden(&self, boton: &gtk::Button) {
        let pop = gtk::Popover::new();
        pop.add_css_class("cristal");
        pop.set_has_arrow(false);
        pop.set_parent(boton);
        // Debajo del botón y con el borde derecho alineado con el suyo: así no se sale por la
        // derecha de la ventana (el botón vive junto al borde).
        pop.set_position(gtk::PositionType::Bottom);
        pop.set_halign(gtk::Align::End);
        let caja = gtk::Box::new(gtk::Orientation::Vertical, 4);
        caja.set_width_request(230);
        pop.set_child(Some(&caja));
        self.rellenar_menu_orden(&caja);
        pop.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        pop.popup();
    }

    fn rellenar_menu_orden(&self, caja: &gtk::Box) {
        while let Some(h) = caja.first_child() {
            caja.remove(&h);
        }
        let opcion = |texto: &str, marcada: bool, al_pulsar: Box<dyn Fn(&Panel)>| {
            let b = gtk::Button::new();
            b.add_css_class("etq");
            if marcada {
                b.add_css_class("puesta");
            }
            let fila = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let l = gtk::Label::new(Some(texto));
            l.set_hexpand(true);
            l.set_xalign(0.0);
            fila.append(&l);
            if marcada {
                let ok = gtk::Label::new(Some("\u{f00c}"));
                ok.add_css_class("nf");
                ok.add_css_class("check");
                fila.append(&ok);
            }
            b.set_child(Some(&fila));
            let (w, c) = (self.debil(), caja.clone());
            b.connect_clicked(move |_| {
                if let Some(p) = w.upgrade() {
                    al_pulsar(&p);
                    p.reordenar();
                    p.rellenar_menu_orden(&c);
                }
            });
            b
        };
        let titulo = |t: &str| {
            let l = gtk::Label::new(Some(t));
            l.add_css_class("seccion");
            l.set_xalign(0.0);
            l
        };
        caja.append(&titulo("Ordenar por"));
        for o in Orden::TODOS {
            caja.append(&opcion(
                o.nombre(),
                self.orden.get() == o,
                Box::new(move |p| {
                    if p.orden.get() != o {
                        p.orden.set(o);
                        p.inverso.set(o.descendente_natural());
                    }
                }),
            ));
        }
        let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        sep.set_margin_top(4);
        sep.set_margin_bottom(4);
        caja.append(&sep);
        caja.append(&titulo("Dirección"));
        let o = self.orden.get();
        for desc in [o.descendente_natural(), !o.descendente_natural()] {
            caja.append(&opcion(o.texto_direccion(desc), self.inverso.get() == desc, Box::new(move |p| p.inverso.set(desc))));
        }
        let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        sep.set_margin_top(4);
        sep.set_margin_bottom(4);
        caja.append(&sep);
        caja.append(&opcion(
            "Carpetas primero",
            self.carpetas_primero.get(),
            Box::new(|p| p.carpetas_primero.set(!p.carpetas_primero.get())),
        ));
    }

    // ── Navegación ──────────────────────────────────────────────────

    pub fn ubic(&self) -> Ubic {
        self.ubic.borrow().clone()
    }

    pub fn sitio(&self) -> Sitio {
        match &*self.ubic.borrow() {
            Ubic::Remota(c, _) => Sitio::Remoto(c.clone()),
            _ => Sitio::Local,
        }
    }

    /// Carpeta actual (None en la vista de una etiqueta).
    pub fn carpeta(&self) -> Option<String> {
        match &*self.ubic.borrow() {
            Ubic::Local(p) => Some(p.to_string_lossy().into_owned()),
            Ubic::Remota(_, r) => Some(r.clone()),
            Ubic::Etiqueta(_) | Ubic::Papelera => None,
        }
    }

    pub fn ir(&self, u: Ubic) {
        if u.igual(&self.ubic.borrow()) {
            self.recargar();
            return;
        }
        let vieja = self.ubic.replace(u);
        self.atras.borrow_mut().push(vieja);
        self.adelante.borrow_mut().clear();
        self.cargar(true, false);
    }

    pub fn ir_local(&self, p: impl AsRef<Path>) {
        self.ir(Ubic::Local(p.as_ref().to_path_buf()));
    }

    /// Muestra una ruta de este equipo aunque el panel esté en un servidor: una carpeta
    /// se abre y un archivo queda seleccionado en la suya. Usa la ruta tal cual (sin
    /// recortar espacios ni pasar por texto).
    pub fn mostrar_local(&self, ruta: &Path) {
        if ruta.is_dir() {
            self.ir_local(ruta);
        } else if let (Some(carpeta), Some(nombre)) = (ruta.parent(), ruta.file_name()) {
            self.ir_local(carpeta);
            self.seleccionar_al_cargar(vec![nombre.to_string_lossy().into_owned()]);
        } else {
            ui::aviso_error(&format!("No existe: {}", ruta.display()));
        }
    }

    pub fn atras(&self) {
        let Some(u) = self.atras.borrow_mut().pop() else { return };
        let vieja = self.ubic.replace(u);
        self.adelante.borrow_mut().push(vieja);
        self.cargar(false, true);
    }

    pub fn adelante(&self) {
        let Some(u) = self.adelante.borrow_mut().pop() else { return };
        let vieja = self.ubic.replace(u);
        self.atras.borrow_mut().push(vieja);
        self.cargar(true, false);
    }

    pub fn subir(&self) {
        let actual = self.ubic();
        let nombre_hijo;
        let nueva = match &actual {
            Ubic::Local(p) => {
                nombre_hijo = p.file_name().map(|n| n.to_string_lossy().into_owned());
                match p.parent() {
                    Some(q) => Ubic::Local(q.to_path_buf()),
                    None => return,
                }
            }
            Ubic::Remota(c, r) => {
                nombre_hijo = r.rsplit('/').next().map(String::from);
                match remoto::padre(r) {
                    Some(q) => Ubic::Remota(c.clone(), q),
                    None => return,
                }
            }
            Ubic::Etiqueta(_) | Ubic::Papelera => return,
        };
        self.ir(nueva);
        // Al subir, queda seleccionada la carpeta de la que venimos.
        if let Some(n) = nombre_hijo {
            self.seleccionar_al_cargar(vec![n]);
        }
    }

    pub fn recargar(&self) {
        let sel: Vec<String> = self.seleccionadas().into_iter().map(|e| e.nombre).collect();
        self.cargar_con(None, sel);
    }

    /// Detiene el monitor de archivos mientras el panel está oculto.
    pub fn pausar_vigilancia(&self) {
        *self.monitor.borrow_mut() = None;
    }

    /// Devuelve a su sitio lo seleccionado en la papelera.
    pub fn restaurar_seleccion(&self) {
        if !matches!(self.ubic(), Ubic::Papelera) {
            return;
        }
        let rutas = self.rutas_seleccionadas();
        if rutas.is_empty() {
            ui::aviso("Selecciona lo que quieras restaurar");
            return;
        }
        let w = self.debil();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || rutas.iter().map(|r| papelera::restaurar(Path::new(r))).collect::<Vec<_>>()).await.unwrap_or_default();
            let bien: Vec<&PathBuf> = r.iter().filter_map(|x| x.as_ref().ok()).collect();
            let fallos: Vec<&String> = r.iter().filter_map(|x| x.as_ref().err()).collect();
            if let Some(e) = fallos.first() {
                ui::aviso_error(&format!("No se pudo restaurar: {e}"));
            } else if bien.len() == 1 {
                ui::aviso(&format!("Restaurado en {}", archivos::bonita(&bien[0].to_string_lossy())));
            } else if !bien.is_empty() {
                ui::aviso(&format!("{} elementos restaurados", bien.len()));
            }
            if let Some(p) = w.upgrade() {
                p.recargar();
            }
        });
    }

    /// Vacía la papelera, tras confirmarlo.
    pub fn vaciar_papelera(&self) {
        let papeleras = papelera::carpetas();
        let n = papelera::listar(&papeleras).len();
        if n == 0 {
            ui::aviso("La papelera ya está vacía");
            return;
        }
        let que = if n == 1 { "el elemento".to_string() } else { format!("los {n} elementos") };
        let w = self.debil();
        ui::confirmar("¿Vaciar la papelera?", &format!("Se borrarán para siempre {que} de la papelera. No se puede deshacer."), "Vaciar", move || {
            let (w, papeleras) = (w.clone(), papeleras.clone());
            glib::spawn_future_local(async move {
                match gio::spawn_blocking(move || papelera::vaciar(&papeleras)).await.unwrap_or(Err("Error".into())) {
                    Ok(_) => ui::aviso("Papelera vaciada"),
                    Err(e) => ui::aviso_error(&e),
                }
                if let Some(p) = w.upgrade() {
                    p.recargar();
                }
            });
        });
    }

    fn seleccionar_al_cargar(&self, nombres: Vec<String>) {
        unsafe {
            self.raiz.set_data("seleccionar", nombres);
        }
    }

    fn cargar(&self, adelante: bool, atras: bool) {
        let anim = if adelante {
            Some("entrando")
        } else if atras {
            Some("entrando-atras")
        } else {
            None
        };
        self.cerrar_filtro_sin_recargar();
        self.cargar_con(anim, Vec::new());
        if let Some(a) = self.anfitrion() {
            a.ubicacion_cambiada(self.indice);
        }
    }

    fn cargar_con(&self, anim: Option<&str>, mantener: Vec<String>) {
        let vez = self.generacion.get() + 1;
        self.generacion.set(vez);
        self.btn_atras.set_sensitive(!self.atras.borrow().is_empty());
        self.btn_adelante.set_sensitive(!self.adelante.borrow().is_empty());
        self.pintar_migas();
        self.vigilar();
        let ubic = self.ubic();
        let anim = anim.map(String::from);
        let raiz = self.raiz.clone();
        // Las papeleras se buscan aquí: usa GIO (hilo principal).
        let papeleras = if matches!(ubic, Ubic::Papelera) { papelera::carpetas() } else { Vec::new() };
        // Indicador de carga solo si tarda.
        let terminado = Rc::new(Cell::new(false));
        {
            let (r, t) = (raiz.clone(), terminado.clone());
            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                if !t.get() {
                    r.add_css_class("cargando");
                }
            });
        }
        let yo = self.debil();
        glib::spawn_future_local(async move {
            let r: Result<Vec<Entrada>, String> = match &ubic {
                Ubic::Local(p) => {
                    let p = p.clone();
                    gio::spawn_blocking(move || archivos::listar_local(&p)).await.unwrap_or_else(|_| Err("Error al leer".into()))
                }
                Ubic::Remota(c, ruta) => {
                    let (c, ruta) = (c.clone(), ruta.clone());
                    remoto::en_rt(async move { c.listar(&ruta).await }).await
                }
                Ubic::Etiqueta(n) => {
                    let rutas = etiquetas::rutas_con(n);
                    gio::spawn_blocking(move || {
                        let mut v = Vec::new();
                        for r in rutas {
                            let p = PathBuf::from(&r);
                            if let Ok(m) = std::fs::metadata(&p) {
                                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                                v.push(Entrada {
                                    nombre: p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(r.clone()),
                                    ruta: r,
                                    dir: m.is_dir(),
                                    enlace: false,
                                    tam: m.len(),
                                    mtime: m.mtime(),
                                    modo: m.permissions().mode(),
                                    remota: false,
                                });
                            }
                        }
                        Ok(v)
                    })
                    .await
                    .unwrap_or_else(|_| Ok(Vec::new()))
                }
                Ubic::Papelera => gio::spawn_blocking(move || Ok(papelera::listar(&papeleras))).await.unwrap_or_else(|_| Ok(Vec::new())),
            };
            terminado.set(true);
            raiz.remove_css_class("cargando");
            let Some(p) = yo.upgrade() else { return };
            if p.generacion.get() != vez {
                return; // llegó tarde: ya se pidió otra carpeta
            }
            let mut pedir: Vec<String> = unsafe { p.raiz.steal_data::<Vec<String>>("seleccionar").unwrap_or_default() };
            pedir.extend(mantener);
            match r {
                Ok(v) => {
                    *p.entradas.borrow_mut() = v;
                    p.rellenar(&pedir);
                    if pedir.is_empty() && p.store.n_items() > 0 {
                        // Ninguna seleccionada, pero el cursor arriba.
                        p.sel.unselect_all();
                    }
                }
                Err(e) => {
                    p.entradas.borrow_mut().clear();
                    p.store.remove_all();
                    p.vacio_icono.set_text("\u{f05e}");
                    p.vacio_texto.set_text(&e);
                    p.contenido.set_visible_child_name("vacio");
                    p.actualizar_pie();
                }
            }
            if let Some(a) = anim {
                ui::animar_entrada(&p.contenido, &a);
            }
        });
    }

    fn debil(&self) -> Weak<Panel> {
        self.yo.clone()
    }

    /// Vuelca las entradas (filtradas y ordenadas) al modelo.
    fn rellenar(&self, seleccionar: &[String]) {
        let texto = normalizar(&self.filtro.text());
        let mut v: Vec<Entrada> = self
            .entradas
            .borrow()
            .iter()
            .filter(|e| self.ocultos.get() || !e.oculta() || matches!(&*self.ubic.borrow(), Ubic::Etiqueta(_) | Ubic::Papelera))
            .filter(|e| texto.is_empty() || normalizar(&e.nombre).contains(&texto))
            .filter(|e| self.pasa_selector(e))
            .cloned()
            .collect();
        archivos::ordenar(&mut v, self.orden.get(), self.inverso.get(), self.carpetas_primero.get());
        let objs: Vec<glib::BoxedAnyObject> = v.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.store.splice(0, self.store.n_items(), &objs);
        if objs.is_empty() {
            let (i, t) = match &*self.ubic.borrow() {
                _ if !texto.is_empty() => ("\u{f002}", "Nada coincide con el filtro".to_string()),
                Ubic::Etiqueta(n) => ("\u{f02b}", format!("Nada lleva la etiqueta «{n}» todavía.\nSelecciona algo y pulsa Ctrl+T.")),
                Ubic::Papelera => ("\u{f1f8}", "La papelera está vacía".to_string()),
                _ => ("\u{f07c}", "Carpeta vacía".to_string()),
            };
            self.vacio_icono.set_text(i);
            self.vacio_texto.set_text(&t);
            self.contenido.set_visible_child_name("vacio");
        } else {
            self.contenido.set_visible_child_name("vista");
        }
        if !seleccionar.is_empty() {
            let set: HashSet<&String> = seleccionar.iter().collect();
            let mut primero = None;
            for i in 0..self.store.n_items() {
                if let Some(e) = self.entrada(i)
                    && set.contains(&e.nombre)
                {
                    self.sel.select_item(i, primero.is_none());
                    primero.get_or_insert(i);
                }
            }
            if let Some(i) = primero {
                let w = self.debil();
                glib::idle_add_local_once(move || {
                    if let Some(p) = w.upgrade() {
                        p.desplazar_a(i);
                    }
                });
            }
        }
        self.actualizar_pie();
    }

    fn reordenar(&self) {
        self.marcar_orden();
        let sel: Vec<String> = self.seleccionadas().into_iter().map(|e| e.nombre).collect();
        self.rellenar(&sel);
    }

    /// Vuelve a dibujar las filas (p. ej. tras cambiar etiquetas).
    pub fn repintar(&self) {
        let n = self.store.n_items();
        if n > 0 {
            self.store.items_changed(0, n, n);
        }
        repintar_etiquetas();
    }

    pub fn poner_ocultos(&self, v: bool) {
        self.ocultos.set(v);
        let sel: Vec<String> = self.seleccionadas().into_iter().map(|e| e.nombre).collect();
        self.rellenar(&sel);
    }

    /// Reconstruye las celdas con el tamaño actual (iconos y miniaturas); la letra la escala el CSS.
    pub fn aplicar_zoom(&self) {
        self.lista.set_factory(Some(&fabrica_fila(self.yo.clone())));
        self.rejilla.set_factory(Some(&fabrica_celda(self.yo.clone())));
    }

    pub fn poner_rejilla(&self, v: bool) {
        self.en_rejilla.set(v);
        if v {
            self.lista.set_model(None::<&gtk::SelectionModel>);
            self.rejilla.set_model(Some(&self.sel));
        } else {
            self.rejilla.set_model(None::<&gtk::SelectionModel>);
            self.lista.set_model(Some(&self.sel));
        }
        self.pila_vista.set_visible_child_name(if v { "rejilla" } else { "lista" });
        self.columnas.set_visible(!v);
        self.btn_ordenar.set_visible(v);
        if let Some(l) = self.btn_vista.child().and_downcast::<gtk::Label>() {
            l.set_text(if v { "\u{f03a}" } else { "\u{f00a}" });
        }
    }

    fn activar(&self, pos: u32) {
        let Some(e) = self.entrada(pos) else { return };
        if !e.dir {
            let f = self.sel_modo.borrow().as_ref().map(|m| m.al_activar.clone());
            if let Some(f) = f {
                f(e);
                return;
            }
        }
        if e.dir {
            let u = match &*self.ubic.borrow() {
                Ubic::Remota(c, _) => Ubic::Remota(c.clone(), e.ruta.clone()),
                _ => Ubic::Local(PathBuf::from(&e.ruta)),
            };
            self.ir(u);
        } else if e.remota {
            crate::vistarapida::abrir_remoto(self, &e);
        } else {
            archivos::abrir(&e.ruta);
        }
    }

    pub fn abrir_seleccion(&self) {
        let s = self.posiciones();
        if s.len() == 1 {
            self.activar(s[0]);
        } else {
            for e in self.seleccionadas() {
                if !e.dir && !e.remota {
                    archivos::abrir(&e.ruta);
                }
            }
        }
    }

    pub fn ir_a_texto(&self, t: &str) {
        let t = t.trim();
        if t.is_empty() {
            return;
        }
        if let Ubic::Remota(c, _) = &*self.ubic.borrow()
            && t.starts_with('/')
        {
            let u = Ubic::Remota(c.clone(), t.to_string());
            glib::idle_add_local_once({
                let w = self.debil();
                move || {
                    if let Some(p) = w.upgrade() {
                        p.ir(u);
                    }
                }
            });
            return;
        }
        let ruta = if let Some(r) = t.strip_prefix("~") {
            archivos::casa().join(r.trim_start_matches('/'))
        } else if t.contains("://") {
            // smb://, sftp://… se montan con GIO y se abren por su ruta local.
            crate::red::montar_uri(t, self.debil());
            return;
        } else {
            PathBuf::from(t)
        };
        if ruta.is_dir() {
            self.ir_local(ruta);
        } else if ruta.exists() {
            if let Some(p) = ruta.parent() {
                self.ir_local(p);
                self.seleccionar_al_cargar(vec![ruta.file_name().unwrap().to_string_lossy().into_owned()]);
            }
        } else {
            ui::aviso_error(&format!("No existe: {t}"));
        }
    }

    pub fn editar_ruta(&self) {
        let t = match &*self.ubic.borrow() {
            Ubic::Local(p) => archivos::bonita(&p.to_string_lossy()),
            Ubic::Remota(_, r) => r.clone(),
            Ubic::Etiqueta(_) | Ubic::Papelera => String::new(),
        };
        self.ruta_entrada.set_text(&t);
        self.pila_ruta.set_visible_child_name("entrada");
        self.ruta_entrada.grab_focus();
        self.ruta_entrada.set_position(-1);
    }

    fn pintar_migas(&self) {
        while let Some(h) = self.migas.first_child() {
            self.migas.remove(&h);
        }
        let mut partes: Vec<(String, Ubic)> = Vec::new();
        match &*self.ubic.borrow() {
            Ubic::Local(p) => {
                let casa = archivos::casa();
                let (inicio, resto): (PathBuf, PathBuf) = if let Ok(r) = p.strip_prefix(&casa) {
                    partes.push(("\u{f015}".into(), Ubic::Local(casa.clone())));
                    (casa.clone(), r.to_path_buf())
                } else {
                    partes.push(("\u{f0a0}".into(), Ubic::Local("/".into())));
                    ("/".into(), p.strip_prefix("/").unwrap_or(p).to_path_buf())
                };
                let mut acum = inicio;
                for c in resto.components() {
                    acum = acum.join(c);
                    partes.push((c.as_os_str().to_string_lossy().into_owned(), Ubic::Local(acum.clone())));
                }
            }
            Ubic::Remota(c, r) => {
                partes.push((format!("\u{f0c2} {}", c.srv.titulo()), Ubic::Remota(c.clone(), "/".into())));
                let mut acum = String::new();
                for s in r.split('/').filter(|s| !s.is_empty()) {
                    acum = format!("{acum}/{s}");
                    partes.push((s.to_string(), Ubic::Remota(c.clone(), acum.clone())));
                }
            }
            Ubic::Etiqueta(n) => {
                let color = etiquetas::todas().into_iter().find(|e| &e.nombre == n).map(|e| e.color).unwrap_or("#cba6f7".into());
                let l = ui::etiqueta("", "");
                l.set_markup(&format!("<span foreground='{color}' font_family='MesloLGS NF'>\u{f02b}</span>  Etiqueta <b>{}</b>", ui::escapar(n)));
                l.set_margin_start(8);
                self.migas.append(&l);
                return;
            }
            Ubic::Papelera => {
                let l = ui::etiqueta("", "");
                l.set_markup("<span font_family='MesloLGS NF'>\u{f1f8}</span>  <b>Papelera</b>");
                l.set_margin_start(8);
                l.set_margin_end(12);
                self.migas.append(&l);
                for (texto, vaciar) in [("\u{f0e2}  Restaurar", false), ("\u{f1f8}  Vaciar papelera…", true)] {
                    let b = gtk::Button::with_label(texto);
                    b.add_css_class("miga");
                    b.add_css_class(if vaciar { "papelera-vaciar" } else { "papelera-restaurar" });
                    if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                        l.add_css_class("nf");
                    }
                    b.set_focus_on_click(false);
                    let w = self.debil();
                    b.connect_clicked(move |_| {
                        if let Some(p) = w.upgrade() {
                            if vaciar { p.vaciar_papelera() } else { p.restaurar_seleccion() }
                        }
                    });
                    self.migas.append(&b);
                }
                return;
            }
        }
        let n = partes.len();
        for (i, (t, u)) in partes.into_iter().enumerate() {
            if i > 0 {
                let s = ui::etiqueta("\u{f105}", "nf sep");
                self.migas.append(&s);
            }
            let b = gtk::Button::with_label(&t);
            b.add_css_class("miga");
            b.set_focus_on_click(false);
            if i == 0 {
                if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                    l.add_css_class("nf");
                    if matches!(u, Ubic::Remota(..)) {
                        l.add_css_class("esquema");
                    }
                }
            }
            if i + 1 == n {
                b.add_css_class("ultima");
            }
            let w = self.debil();
            b.connect_clicked(move |_| {
                if let Some(p) = w.upgrade() {
                    p.ir(u.clone());
                }
            });
            // Soltar sobre una miga: copiar a esa carpeta.
            self.migas.append(&b);
        }
        // Que se vea el final de la ruta.
        let m = self.migas.clone();
        glib::idle_add_local_once(move || {
            if let Some(sw) = m.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() {
                let a = sw.hadjustment();
                a.set_value(a.upper());
            }
        });
    }

    /// Vigila la carpeta local para refrescar sola.
    fn vigilar(&self) {
        *self.monitor.borrow_mut() = None;
        let p = match &*self.ubic.borrow() {
            Ubic::Local(p) => p.clone(),
            // En la papelera se vigila la información de la de casa: cambia con cada borrado.
            Ubic::Papelera => papelera::de_casa().join("info"),
            _ => return,
        };
        let Ok(m) = gio::File::for_path(&p).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else {
            return;
        };
        m.set_rate_limit(250);
        let w = self.debil();
        m.connect_changed(move |_, _, _, _| {
            let Some(p) = w.upgrade() else { return };
            if p.recarga_pendiente.replace(true) {
                return;
            }
            let w = Rc::downgrade(&p);
            glib::timeout_add_local_once(Duration::from_millis(220), move || {
                if let Some(p) = w.upgrade() {
                    p.recarga_pendiente.set(false);
                    if !p.recursivo.is_active() || p.filtro.text().is_empty() {
                        p.recargar();
                    }
                }
            });
        });
        *self.monitor.borrow_mut() = Some(m);
    }

    // ── Filtro y búsqueda ───────────────────────────────────────────

    pub fn mostrar_filtro(&self, inicial: &str) {
        self.filtro_rev.set_visible(true);
        self.filtro_rev.set_reveal_child(true);
        if !inicial.is_empty() {
            self.filtro.set_text(&format!("{}{inicial}", self.filtro.text()));
        }
        self.filtro.grab_focus();
        self.filtro.set_position(-1);
    }

    fn cerrar_filtro_sin_recargar(&self) {
        self.filtro_rev.set_reveal_child(false);
        if !self.filtro.text().is_empty() {
            self.filtro.set_text("");
        }
        self.recursivo.set_active(false);
    }

    pub fn cerrar_filtro(&self) {
        let estaba_recursivo = self.recursivo.is_active() && !self.filtro.text().is_empty();
        self.cerrar_filtro_sin_recargar();
        if estaba_recursivo {
            self.recargar();
        } else {
            self.rellenar(&[]);
        }
        self.enfocar_vista();
    }

    pub fn filtro_visible(&self) -> bool {
        self.filtro_rev.reveals_child()
    }

    fn aplicar_filtro(&self) {
        let t = self.filtro.text().to_string();
        if self.recursivo.is_active() && t.chars().count() >= 2 {
            self.buscar_recursivo(&t);
        } else {
            if self.recursivo.is_active() {
                // Volver al contenido normal de la carpeta.
                if self.entradas.borrow().iter().any(|e| e.nombre.contains('/')) {
                    self.recargar();
                    return;
                }
            }
            self.rellenar(&[]);
            if self.store.n_items() > 0 && !t.is_empty() {
                self.sel.select_item(0, true);
            }
        }
    }

    fn buscar_recursivo(&self, t: &str) {
        let Ubic::Local(base) = self.ubic() else {
            ui::aviso("La búsqueda en subcarpetas solo funciona en carpetas locales");
            self.recursivo.set_active(false);
            return;
        };
        let vez = self.generacion.get() + 1;
        self.generacion.set(vez);
        let aguja = normalizar(t);
        let ocultos = self.ocultos.get();
        let w = self.debil();
        self.pie.set_text("Buscando…");
        glib::spawn_future_local(async move {
            let b2 = base.clone();
            let r = gio::spawn_blocking(move || buscar(&b2, &aguja, ocultos, 3000)).await.unwrap_or_default();
            let Some(p) = w.upgrade() else { return };
            if p.generacion.get() != vez {
                return;
            }
            *p.entradas.borrow_mut() = r;
            // En la búsqueda se filtra ya por nombre: el filtro de texto no se reaplica.
            let mut v = p.entradas.borrow().clone();
            archivos::ordenar(&mut v, p.orden.get(), p.inverso.get(), p.carpetas_primero.get());
            let objs: Vec<glib::BoxedAnyObject> = v.into_iter().map(glib::BoxedAnyObject::new).collect();
            p.store.splice(0, p.store.n_items(), &objs);
            p.contenido.set_visible_child_name(if objs.is_empty() { "vacio" } else { "vista" });
            if objs.is_empty() {
                p.vacio_icono.set_text("\u{f002}");
                p.vacio_texto.set_text("Sin resultados en las subcarpetas");
            }
            p.actualizar_pie();
        });
    }

    // ── Selección ───────────────────────────────────────────────────

    pub fn entrada(&self, pos: u32) -> Option<Entrada> {
        self.store.item(pos).and_downcast::<glib::BoxedAnyObject>().map(|o| o.borrow::<Entrada>().clone())
    }

    pub fn posiciones(&self) -> Vec<u32> {
        let b = self.sel.selection();
        let mut v = Vec::new();
        if let Some((mut it, mut pos)) = gtk::BitsetIter::init_first(&b) {
            v.push(pos);
            while let Some(p) = it.next() {
                pos = p;
                v.push(pos);
            }
        }
        v
    }

    pub fn seleccionadas(&self) -> Vec<Entrada> {
        self.posiciones().into_iter().filter_map(|p| self.entrada(p)).collect()
    }

    pub fn rutas_seleccionadas(&self) -> Vec<String> {
        self.seleccionadas().into_iter().map(|e| e.ruta).collect()
    }

    pub fn n(&self) -> u32 {
        self.store.n_items()
    }

    /// Mueve la selección `delta` posiciones (vista rápida con flechas).
    pub fn mover_seleccion(&self, delta: i32, vertical: bool) -> Option<Entrada> {
        let n = self.store.n_items() as i32;
        if n == 0 {
            return None;
        }
        let actual = self.posiciones().first().map(|p| *p as i32).unwrap_or(-1);
        let paso = if vertical && self.en_rejilla.get() { self.columnas_rejilla() } else { 1 };
        let nueva = (actual + delta * paso).clamp(0, n - 1);
        self.sel.select_item(nueva as u32, true);
        self.desplazar_a(nueva as u32);
        self.entrada(nueva as u32)
    }

    fn columnas_rejilla(&self) -> i32 {
        let mut h = self.rejilla.first_child();
        let mut y0 = None;
        let mut cols = 0;
        while let Some(w) = h {
            if w.is_child_visible()
                && let Some(b) = w.compute_bounds(&self.rejilla)
                && b.width() > 1.0
                && b.height() > 1.0
            {
                let y = b.y().round() as i32;
                match y0 {
                    None => {
                        y0 = Some(y);
                        cols = 1;
                    }
                    Some(primera) if (y - primera).abs() <= 4 => cols += 1,
                    Some(_) => break,
                }
            }
            h = w.next_sibling();
        }
        if cols > 0 {
            cols
        } else {
            (self.rejilla.width() / (px(104) + 18)).clamp(1, 24)
        }
    }

    pub fn desplazar_a(&self, pos: u32) {
        if self.en_rejilla.get() {
            self.rejilla.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
        } else {
            self.lista.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
        }
    }

    // ── Modo selector ──

    /// Convierte el panel en un selector de archivos (sin menús ni arrastre).
    pub fn poner_selector(&self, m: ModoSel) {
        self.lista.set_enable_rubberband(m.multiple);
        self.rejilla.set_enable_rubberband(m.multiple);
        *self.sel_modo.borrow_mut() = Some(m);
    }

    /// Cambia el filtro de tipos del selector y vuelve a listar.
    pub fn filtro_selector(&self, f: Option<Rc<dyn Fn(&Entrada) -> bool>>) {
        if let Some(m) = self.sel_modo.borrow_mut().as_mut() {
            m.filtro = f;
        }
        self.reordenar();
    }

    fn pasa_selector(&self, e: &Entrada) -> bool {
        match self.sel_modo.borrow().as_ref() {
            None => true,
            Some(m) => {
                if m.solo_carpetas {
                    e.dir
                } else {
                    e.dir || m.filtro.as_ref().is_none_or(|f| f(e))
                }
            }
        }
    }

    /// Un solo elemento seleccionado si el selector no admite varios; avisa del cambio.
    fn selector_cambio(&self, pos: u32, n: u32) {
        let (multiple, cb) = match self.sel_modo.borrow().as_ref() {
            Some(m) => (m.multiple, m.al_cambiar.clone()),
            None => return,
        };
        if !multiple {
            let sel = self.posiciones();
            if sel.len() > 1 {
                let ultimo = (pos..pos.saturating_add(n)).rev().find(|p| self.sel.is_selected(*p)).or(sel.last().copied());
                if let Some(u) = ultimo {
                    self.sel.select_item(u, true);
                    return; // el cambio siguiente avisa
                }
            }
        }
        cb();
    }

    /// Carpeta local que se está viendo (en el selector siempre lo es).
    pub fn carpeta_local(&self) -> Option<PathBuf> {
        match &*self.ubic.borrow() {
            Ubic::Local(p) => Some(p.clone()),
            _ => None,
        }
    }

    pub fn seleccionar_todo(&self) {
        self.sel.select_all();
    }

    pub fn enfocar_vista(&self) {
        if self.en_rejilla.get() {
            self.rejilla.grab_focus();
        } else {
            self.lista.grab_focus();
        }
    }

    pub fn marcar_activo(&self, v: bool) {
        if v {
            self.raiz.add_css_class("activo");
        } else {
            self.raiz.remove_css_class("activo");
        }
    }

    pub fn actualizar_pie(&self) {
        let n = self.store.n_items();
        let sel = self.seleccionadas();
        let t = if !sel.is_empty() {
            let tam: u64 = sel.iter().filter(|e| !e.dir).map(|e| e.tam).sum();
            let dirs = sel.iter().filter(|e| e.dir).count();
            let mut s = format!("{} de {} seleccionados", sel.len(), n);
            if tam > 0 {
                s.push_str(&format!(" · {}", archivos::tam_humano(tam)));
            }
            if dirs > 0 && dirs < sel.len() {
                s.push_str(&format!(" · {dirs} carpetas"));
            }
            s
        } else {
            let e = self.entradas.borrow();
            let dirs = e.iter().filter(|e| e.dir && (self.ocultos.get() || !e.oculta())).count();
            let ocultos = if self.ocultos.get() { 0 } else { e.iter().filter(|e| e.oculta()).count() };
            let mut s = format!("{n} elementos");
            if dirs > 0 {
                s.push_str(&format!(" · {dirs} carpetas"));
            }
            if ocultos > 0 {
                s.push_str(&format!(" · {ocultos} ocultos"));
            }
            s
        };
        self.pie.set_text(&t);
        match &*self.ubic.borrow() {
            Ubic::Local(p) => {
                self.pie_der.remove_css_class("remoto");
                self.pie_der.set_text(&archivos::espacio(p).map(|(l, _)| format!("{} libres", archivos::tam_humano(l))).unwrap_or_default());
            }
            Ubic::Remota(c, _) => {
                self.pie_der.add_css_class("remoto");
                self.pie_der.set_text(&format!("\u{f023} sftp {}@{}", c.srv.usuario, c.srv.host));
            }
            Ubic::Etiqueta(_) => self.pie_der.set_text(""),
            Ubic::Papelera => {
                self.pie_der.remove_css_class("remoto");
                self.pie_der.set_text("Supr borra para siempre");
            }
        }
    }

    fn al_arrastrar(&self, pos: u32) -> Option<gdk::ContentProvider> {
        if self.sel_modo.borrow().is_some() {
            return None;
        }
        if !self.sel.is_selected(pos) {
            self.sel.select_item(pos, true);
        }
        let sel = self.seleccionadas();
        if sel.is_empty() {
            return None;
        }
        let sitio = self.sitio();
        let rutas: Vec<String> = sel.iter().map(|e| e.ruta.clone()).collect();
        ARRASTRE.with_borrow_mut(|a| *a = Some((sitio.clone(), rutas.clone())));
        let interno = gdk::ContentProvider::for_value(&MARCA_ARRASTRE.to_value());
        if matches!(sitio, Sitio::Local) {
            let files: Vec<gio::File> = rutas.iter().map(gio::File::for_path).collect();
            let fl = gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value());
            Some(gdk::ContentProvider::new_union(&[interno, fl]))
        } else {
            Some(interno)
        }
    }
}

pub fn normalizar(t: &str) -> String {
    t.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' => 'a',
            'é' | 'è' | 'ë' => 'e',
            'í' | 'ì' | 'ï' => 'i',
            'ó' | 'ò' | 'ö' => 'o',
            'ú' | 'ù' | 'ü' => 'u',
            c => c,
        })
        .collect()
}

/// Búsqueda por nombre en todo el árbol (los nombres salen con su subruta).
fn buscar(base: &Path, aguja: &str, ocultos: bool, max: usize) -> Vec<Entrada> {
    let mut v = Vec::new();
    let mut pila = vec![base.to_path_buf()];
    while let Some(d) = pila.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if !ocultos && n.starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if normalizar(&n).contains(aguja)
                && let Ok(m) = e.metadata()
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                let rel = p.strip_prefix(base).map(|r| r.to_string_lossy().into_owned()).unwrap_or(n.clone());
                v.push(Entrada {
                    nombre: rel,
                    ruta: p.to_string_lossy().into_owned(),
                    dir: m.is_dir(),
                    enlace: ft.is_symlink(),
                    tam: m.len(),
                    mtime: m.mtime(),
                    modo: m.permissions().mode(),
                    remota: false,
                });
                if v.len() >= max {
                    return v;
                }
            }
            if ft.is_dir() && !ft.is_symlink() {
                pila.push(p);
            }
        }
    }
    v
}

// ── Fábricas de filas y celdas ──────────────────────────────────────

fn objeto_entrada(item: &gtk::ListItem) -> Option<Entrada> {
    item.item().and_downcast::<glib::BoxedAnyObject>().map(|o| o.borrow::<Entrada>().clone())
}

fn instalar_gestos(w: &gtk::Widget, item: &gtk::ListItem, panel: Weak<Panel>) {
    // Clic derecho sobre un elemento.
    let gc = gtk::GestureClick::builder().button(3).build();
    let (it, pw) = (item.downgrade(), panel.clone());
    gc.connect_pressed(move |g, _, x, y| {
        let (Some(item), Some(p)) = (it.upgrade(), pw.upgrade()) else { return };
        g.set_state(gtk::EventSequenceState::Claimed);
        let pos = item.position();
        if !p.sel.is_selected(pos) {
            p.sel.select_item(pos, true);
        }
        if let (Some(a), Some(w)) = (p.anfitrion(), g.widget()) {
            a.menu_contextual(p.indice, &w, x, y, true);
        }
    });
    w.add_controller(gc);
    // Arrastrar.
    let ds = gtk::DragSource::new();
    ds.set_actions(gdk::DragAction::COPY | gdk::DragAction::MOVE);
    let (it, pw) = (item.downgrade(), panel.clone());
    ds.connect_prepare(move |_, _, _| {
        let (Some(item), Some(p)) = (it.upgrade(), pw.upgrade()) else { return None };
        p.al_arrastrar(item.position())
    });
    let it = item.downgrade();
    ds.connect_drag_begin(move |s, _| {
        if let Some(item) = it.upgrade()
            && let Some(e) = objeto_entrada(&item)
        {
            let forma = crate::config::cargar_ajustes().forma_carpeta;
            if e.dir && forma != crate::config::FormaCarpeta::Tema {
                let etqs = if e.remota { Vec::new() } else { etiquetas::de(&e.ruta) };
                if let Some(t) = crate::carpetas::textura(
                    forma,
                    archivos::icono_carpeta(&e.ruta),
                    48,
                    1,
                    etqs.first().map(|x| x.color.as_str()),
                ) {
                    s.set_icon(Some(&t), 24, 24);
                    return;
                }
            }
            let ic = gtk::IconTheme::for_display(&gdk::Display::default().unwrap()).lookup_by_gicon(
                &e.icono(),
                48,
                1,
                gtk::TextDirection::None,
                gtk::IconLookupFlags::empty(),
            );
            s.set_icon(Some(&ic), 24, 24);
        }
    });
    ds.connect_drag_end(|_, _, _| {
        ARRASTRE.with_borrow_mut(|a| *a = None);
    });
    w.add_controller(ds);
}

// ── Tamaño de la vista de archivos (Ctrl+ / Ctrl-) ─────────────────

pub const ZOOM_MIN: i32 = -4;
pub const ZOOM_MAX: i32 = 8;

thread_local! { static ZOOM: Cell<i32> = const { Cell::new(0) }; }

pub fn zoom_nivel() -> i32 {
    ZOOM.with(|z| z.get())
}

pub fn poner_zoom(n: i32) {
    ZOOM.with(|z| z.set(n.clamp(ZOOM_MIN, ZOOM_MAX)));
}

/// Factor de escala de iconos, letra y filas (12 % por nivel).
pub fn escala() -> f64 {
    1.12f64.powi(zoom_nivel())
}

fn px(base: i32) -> i32 {
    (base as f64 * escala()).round() as i32
}

fn fabrica_fila(panel: Weak<Panel>) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    let pw = panel.clone();
    f.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let caja = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        caja.add_css_class("fila");
        let color: Rc<RefCell<Vec<gdk::RGBA>>> = Rc::new(RefCell::new(Vec::new()));
        let marca = gtk::DrawingArea::new();
        marca.set_content_width(3);
        let c2 = color.clone();
        marca.set_draw_func(move |_, cr, w, h| {
            let cs = c2.borrow();
            if cs.is_empty() {
                return;
            }
            let seg = h as f64 / cs.len() as f64;
            for (i, c) in cs.iter().enumerate() {
                cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 0.95);
                let y0 = i as f64 * seg + if i == 0 { 3.0 } else { 0.0 };
                let y1 = (i + 1) as f64 * seg - if i + 1 == cs.len() { 3.0 } else { 0.0 };
                crate::vistarapida::rect_redondo(cr, 0.0, y0, w as f64, (y1 - y0).max(1.0), 1.5);
                let _ = cr.fill();
            }
        });
        let icono = gtk::Image::new();
        icono.set_pixel_size(px(22));
        let nombre = gtk::Label::new(None);
        nombre.add_css_class("nombre");
        nombre.set_xalign(0.0);
        nombre.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let hueco = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        hueco.set_hexpand(true);
        hueco.append(&nombre);
        let tipo = gtk::Label::new(None);
        tipo.add_css_class("meta");
        tipo.set_width_request(60);
        tipo.set_xalign(1.0);
        let tam = gtk::Label::new(None);
        tam.add_css_class("meta");
        tam.set_width_request(86);
        tam.set_xalign(1.0);
        let fecha = gtk::Label::new(None);
        fecha.add_css_class("meta");
        fecha.set_width_request(120);
        fecha.set_xalign(1.0);
        caja.append(&marca);
        caja.append(&icono);
        caja.append(&hueco);
        caja.append(&tipo);
        caja.append(&tam);
        caja.append(&fecha);
        item.set_child(Some(&caja));
        instalar_gestos(caja.upcast_ref(), item, pw.clone());
        unsafe {
            caja.set_data("fila", Fila { marca, color, icono, nombre, tam, fecha });
        }
        recordar_elemento(item);
        unsafe {
            caja.set_data("tipo", tipo);
        }
    });
    f.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(e) = objeto_entrada(item) else { return };
        let Some(caja) = item.child() else { return };
        let (fila, tipo) = unsafe {
            (
                caja.data::<Fila>("fila").map(|p| p.as_ref()),
                caja.data::<gtk::Label>("tipo").map(|p| p.as_ref()),
            )
        };
        let (Some(f), Some(tipo)) = (fila, tipo) else { return };
        f.nombre.set_text(&e.nombre);
        if e.oculta() {
            f.nombre.add_css_class("oculto");
            f.icono.add_css_class("oculto");
        } else {
            f.nombre.remove_css_class("oculto");
            f.icono.remove_css_class("oculto");
        }
        if e.enlace {
            f.nombre.add_css_class("enlace");
        } else {
            f.nombre.remove_css_class("enlace");
        }
        tipo.set_text(&if e.dir { String::new() } else { e.extension() });
        f.tam.set_text(&if e.dir { "—".into() } else { archivos::tam_humano(e.tam) });
        f.fecha.set_text(&archivos::fecha_corta(e.mtime));
        let ayuda = if e.remota { None } else { papelera_ayuda(&e.ruta) };
        f.nombre.set_tooltip_text(ayuda.as_deref().or(if e.nombre.contains('/') { Some(&e.ruta) } else { None }));
        etiquetas_fila(f, &e);
    });
    f
}

fn fabrica_celda(panel: Weak<Panel>) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    let pw = panel.clone();
    f.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let caja = gtk::Box::new(gtk::Orientation::Vertical, 4);
        caja.add_css_class("celda");
        caja.set_width_request(px(104));
        let icono = gtk::Image::new();
        icono.set_pixel_size(px(64));
        let mini = gtk::Picture::new();
        mini.add_css_class("miniatura");
        mini.set_content_fit(gtk::ContentFit::Cover);
        mini.set_size_request(px(88), px(68));
        let pila = gtk::Stack::new();
        pila.set_transition_type(gtk::StackTransitionType::Crossfade);
        pila.set_transition_duration(220);
        pila.add_named(&icono, Some("icono"));
        pila.add_named(&mini, Some("mini"));
        pila.set_size_request(px(88), px(72));
        let nombre = gtk::Label::new(None);
        nombre.add_css_class("nombre");
        nombre.set_wrap(true);
        nombre.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        nombre.set_lines(2);
        nombre.set_ellipsize(gtk::pango::EllipsizeMode::End);
        nombre.set_justify(gtk::Justification::Center);
        nombre.set_max_width_chars(14);
        caja.append(&pila);
        caja.append(&nombre);
        item.set_child(Some(&caja));
        instalar_gestos(caja.upcast_ref(), item, pw.clone());
        unsafe {
            caja.set_data("celda", Celda { icono, mini, pila, nombre });
        }
        recordar_elemento(item);
    });
    f.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(e) = objeto_entrada(item) else { return };
        let Some(caja) = item.child() else { return };
        let Some(c) = (unsafe { caja.data::<Celda>("celda").map(|p| p.as_ref()) }) else { return };
        etiquetas_celda(c, &e);
        c.nombre.set_text(&e.nombre);
        caja.set_tooltip_text(if e.remota { None } else { papelera_ayuda(&e.ruta) }.as_deref());
        c.pila.set_visible_child_name("icono");
        // Miniatura de las imágenes locales.
        if !e.dir && !e.remota && e.tam < 40 * 1024 * 1024 && es_posible_imagen(&e.nombre) && e.tipo().starts_with("image/") {
            let ruta = e.ruta.clone();
            let clave = format!("{}:{}", e.ruta, e.mtime);
            if let Some(t) = MINIATURAS.with_borrow_mut(|m| m.obtener(&clave)) {
                c.mini.set_paintable(Some(&t));
                c.pila.set_visible_child_name("mini");
                return;
            }
            MINI_COLA.with_borrow_mut(|q| {
                q.push_back(TareaMini {
                    ruta,
                    clave,
                    mini: c.mini.clone(),
                    pila: c.pila.clone(),
                    item: item.downgrade(),
                });
            });
            despachar_miniaturas();
        }
    });
    f
}

fn es_posible_imagen(nombre: &str) -> bool {
    let Some(ext) = Path::new(nombre).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    const EXTS: &[&str] = &[
        "png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "ico", "tif", "tiff", "avif", "heic", "heif", "jxl", "tga", "ppm", "pgm", "pbm", "pnm",
        "xbm", "xpm", "qoi",
    ];
    EXTS.iter().any(|x| ext.eq_ignore_ascii_case(x))
}

fn despachar_miniaturas() {
    while MINI_EN_CURSO.with(|c| c.get()) < 3 {
        let tarea = MINI_COLA.with_borrow_mut(|q| q.pop_front());
        let Some(t) = tarea else { break };
        let sigue_valida = t
            .item
            .upgrade()
            .and_then(|it| objeto_entrada(&it))
            .is_some_and(|e| e.ruta == t.ruta);
        if !sigue_valida {
            continue;
        }
        if let Some(tex) = MINIATURAS.with_borrow_mut(|m| m.obtener(&t.clave)) {
            t.mini.set_paintable(Some(&tex));
            t.pila.set_visible_child_name("mini");
            continue;
        }
        MINI_EN_CURSO.with(|c| c.set(c.get() + 1));
        glib::spawn_future_local(async move {
            let r2 = t.ruta.clone();
            let datos = gio::spawn_blocking(move || miniatura(&r2)).await.ok().flatten();
            MINI_EN_CURSO.with(|c| c.set(c.get().saturating_sub(1)));
            if let Some((bytes, w, h, stride, alfa)) = datos {
                let fmt = if alfa { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
                let tex: gdk::Texture = gdk::MemoryTexture::new(w, h, fmt, &glib::Bytes::from_owned(bytes), stride).upcast();
                MINIATURAS.with_borrow_mut(|m| m.insertar(t.clave.clone(), tex.clone()));
                // ¿Sigue la celda mostrando ese archivo?
                if let Some(item) = t.item.upgrade()
                    && objeto_entrada(&item).is_some_and(|e| e.ruta == t.ruta)
                {
                    t.mini.set_paintable(Some(&tex));
                    t.pila.set_visible_child_name("mini");
                }
            }
            despachar_miniaturas();
        });
    }
}

/// Reduce una imagen a miniatura en un hilo (bytes RGB(A), ancho, alto, paso, alfa).
fn miniatura(ruta: &str) -> Option<(Vec<u8>, i32, i32, usize, bool)> {
    let pb = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(ruta, 176, 136, true).ok()?;
    let pb = pb.apply_embedded_orientation().unwrap_or(pb);
    let bytes = pb.read_pixel_bytes().to_vec();
    Some((bytes, pb.width(), pb.height(), pb.rowstride() as usize, pb.has_alpha()))
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn rejilla_se_adapta_al_ancho() {
        if gtk::init().is_err() {
            return;
        }
        crate::cargar_css();
        let tmp = tempfile::tempdir().unwrap();
        for i in 1..=20 {
            std::fs::create_dir(tmp.path().join(format!("carpeta_{i:02}"))).unwrap();
        }

        let p = Panel::new(0, Ubic::Local(tmp.path().to_path_buf()));
        p.poner_rejilla(true);
        *p.entradas.borrow_mut() = archivos::listar_local(tmp.path()).unwrap();
        p.rellenar(&[]);

        // Ni el panel ni la pila principal deben imponer el ancho mínimo de otras vistas (p. ej. MQTT).
        let (min_panel, _, _, _) = p.raiz.measure(gtk::Orientation::Horizontal, -1);
        assert!(min_panel <= 240, "ancho mínimo del panel demasiado grande: {min_panel}px");

        let pila = gtk::Stack::new();
        pila.set_hhomogeneous(false);
        pila.set_vhomogeneous(false);
        pila.add_named(&p.raiz, Some("archivos"));
        pila.add_named(&crate::mqtt::vista(), Some("mqtt"));
        pila.set_visible_child_name("archivos");
        let win = gtk::Window::new();
        win.set_child(Some(&pila));
        let (min_pila, _, _, _) = pila.measure(gtk::Orientation::Horizontal, -1);
        assert_eq!(min_pila, min_panel, "la pila no debe heredar el ancho mínimo de MQTT");

        // Comprobar que al estrechar el contenedor la rejilla reduce columnas sin recortar celdas.
        let mut cols_por_ancho = Vec::new();
        for ancho in [920, 660, 440, 290, min_panel.max(190)] {
            let _ = pila.measure(gtk::Orientation::Horizontal, -1);
            let _ = pila.measure(gtk::Orientation::Vertical, ancho);
            pila.allocate(ancho, 600, -1, None);
            while glib::MainContext::default().iteration(false) {}
            let _ = pila.measure(gtk::Orientation::Horizontal, -1);
            let _ = pila.measure(gtk::Orientation::Vertical, ancho);
            pila.allocate(ancho, 600, -1, None);

            let ancho_rejilla = p.rejilla.width();
            assert!(ancho_rejilla > 0 && ancho_rejilla <= ancho, "ancho={ancho} rejilla={ancho_rejilla}");
            let cols = p.columnas_rejilla();
            cols_por_ancho.push((ancho, cols));

            let mut h = p.rejilla.first_child();
            while let Some(w) = h {
                if w.is_child_visible()
                    && let Some(b) = w.compute_bounds(&p.rejilla)
                {
                    assert!(
                        b.x() + b.width() <= ancho_rejilla as f32 + 2.0,
                        "celda recortada en ancho={ancho}: x={} w={} rejilla={ancho_rejilla}",
                        b.x(),
                        b.width()
                    );
                }
                h = w.next_sibling();
            }
        }
        // Conforme disminuye el ancho, el número de columnas baja hasta 1.
        assert!(cols_por_ancho.first().unwrap().1 > cols_por_ancho.last().unwrap().1, "{cols_por_ancho:?}");
        assert_eq!(cols_por_ancho.last().unwrap().1, 1, "{cols_por_ancho:?}");
    }
}
