//! Selector de archivos de Teseo: la ventana que sale cuando otra aplicación (Firefox, un
//! editor…) pide «Abrir» o «Guardar» por el portal `FileChooser` (ver `portal.rs`).
//!
//! Reutiliza el panel normal del explorador (un solo panel, sin menús ni arrastre) y la barra
//! lateral de lugares; añade la barra de abajo con el nombre (guardar), el filtro de tipos, las
//! opciones extra de la aplicación y los botones «Cancelar» / «Abrir»·«Guardar».

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::archivos::{self, Entrada};
use crate::panel::{Anfitrion, ModoSel, Panel, Ubic};
use crate::trabajos::Sitio;
use crate::{config, personalizar, ui};

/// Un filtro de tipos: nombre y reglas `(0 = glob | 1 = mime, patrón)`.
#[derive(Clone)]
pub struct Filtro {
    pub nombre: String,
    pub reglas: Vec<(u32, String)>,
    /// Tal cual llegó (`(sa(us))`), para devolverlo como `current_filter`.
    pub original: glib::Variant,
}

impl Filtro {
    pub fn coincide(&self, e: &Entrada) -> bool {
        if self.reglas.is_empty() {
            return true;
        }
        let nombre = e.nombre.to_lowercase();
        let mime = e.tipo();
        self.reglas.iter().any(|(t, p)| {
            if *t == 0 {
                glob(&p.to_lowercase().chars().collect::<Vec<_>>(), &nombre.chars().collect::<Vec<_>>())
            } else {
                mime == *p || gio::content_type_is_a(&mime, p)
            }
        })
    }
}

/// Coincidencia de patrón con `*` y `?` (las dos cosas que usan los filtros de los portales).
fn glob(p: &[char], t: &[char]) -> bool {
    match p.split_first() {
        None => t.is_empty(),
        Some(('*', resto)) => (0..=t.len()).any(|i| glob(resto, &t[i..])),
        Some(('?', resto)) => !t.is_empty() && glob(resto, &t[1..]),
        Some((c, resto)) => t.first() == Some(c) && glob(resto, &t[1..]),
    }
}

/// Opción extra de la aplicación: casilla (sin opciones) o desplegable.
#[derive(Clone)]
pub struct Eleccion {
    pub id: String,
    pub etiqueta: String,
    pub opciones: Vec<(String, String)>,
    pub inicial: String,
}

#[derive(Clone, Default)]
pub struct Peticion {
    pub titulo: String,
    pub aceptar: Option<String>,
    pub guardar: bool,
    pub multiple: bool,
    pub carpetas: bool,
    /// Nombre propuesto (guardar).
    pub nombre: String,
    /// `SaveFiles`: los nombres de los archivos que se guardarán en la carpeta elegida.
    pub nombres: Vec<String>,
    pub carpeta: Option<PathBuf>,
    pub filtros: Vec<Filtro>,
    pub filtro_actual: Option<usize>,
    pub elecciones: Vec<Eleccion>,
}

pub struct Respuesta {
    pub uris: Vec<String>,
    pub filtro: Option<glib::Variant>,
    pub elecciones: Vec<(String, String)>,
}

enum ControlEleccion {
    Casilla(gtk::CheckButton),
    Lista(gtk::DropDown, Vec<String>),
}

pub struct Selector {
    win: gtk::Window,
    panel: Rc<Panel>,
    p: Peticion,
    nombre: Option<gtk::Entry>,
    ok: gtk::Button,
    info: gtk::Label,
    filtros: Option<gtk::DropDown>,
    elecciones: Vec<(String, ControlEleccion)>,
    lugares: RefCell<Vec<(PathBuf, gtk::Button)>>,
    hecho: RefCell<Option<Box<dyn FnOnce(Option<Respuesta>)>>>,
    relleno: Cell<bool>,
}

fn uri(p: &Path) -> String {
    gio::File::for_path(p).uri().to_string()
}

fn etiqueta_aceptar(p: &Peticion) -> String {
    if let Some(a) = &p.aceptar {
        let t = a.replace('_', "");
        if !t.trim().is_empty() {
            return t;
        }
    }
    if p.guardar {
        "Guardar".into()
    } else if p.carpetas {
        "Seleccionar".into()
    } else {
        "Abrir".into()
    }
}

/// Abre la ventana del selector. `hecho` recibe `Some(respuesta)` si se acepta o `None` si se cancela.
pub fn abrir(p: Peticion, hecho: impl FnOnce(Option<Respuesta>) + 'static) -> Rc<Selector> {
    let win = gtk::Window::new();
    win.set_title(Some(&p.titulo));
    win.set_default_size(1000, 660);
    win.add_css_class("teseo");
    win.add_css_class("selector");
    win.set_icon_name(Some(crate::ID));
    if !crate::hay_cristal() {
        win.add_css_class("opaco");
    }

    // Carpeta inicial.
    let casa = archivos::casa();
    let inicio = p.carpeta.clone().filter(|c| c.is_dir()).unwrap_or(casa.clone());

    let panel = Panel::new(0, Ubic::Local(inicio));
    panel.poner_ocultos(false);

    // ── Cabecera ──
    let cab = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    cab.add_css_class("cabecera");
    let marca = ui::etiqueta("", "marca");
    marca.set_markup("TESEO<span foreground='#b4befe'>·</span>");
    cab.append(&marca);
    let titulo = ui::etiqueta(&p.titulo, "titulo-selector");
    titulo.set_hexpand(true);
    titulo.set_xalign(0.0);
    titulo.set_ellipsize(gtk::pango::EllipsizeMode::End);
    cab.append(&titulo);
    let b_ocultos = ui::boton("\u{f070}", "Archivos ocultos (Ctrl+H)");
    cab.append(&b_ocultos);
    let b_carpeta = ui::boton("\u{f0257}", "Nueva carpeta");
    if p.guardar {
        cab.append(&b_carpeta);
    }
    let b_cerrar = ui::boton("\u{f00d}", "Cancelar (Esc)");
    cab.append(&b_cerrar);
    let asa = gtk::WindowHandle::new();
    asa.set_child(Some(&cab));
    win.set_titlebar(Some(&asa));

    // ── Barra lateral de lugares (misma estructura que la de la ventana principal) ──
    let lateral = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let sw = gtk::ScrolledWindow::new();
    sw.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    sw.set_child(Some(&lateral));
    sw.set_width_request(config::cargar_estado().ancho_lateral);
    sw.set_vexpand(true);
    sw.set_hexpand(false);
    let marco_lateral = gtk::Box::new(gtk::Orientation::Vertical, 0);
    marco_lateral.add_css_class("lateral");
    marco_lateral.set_hexpand(false);
    marco_lateral.append(&sw);

    // ── Barra de abajo ──
    let abajo = gtk::Box::new(gtk::Orientation::Vertical, 8);
    abajo.add_css_class("barra-selector");
    abajo.add_css_class("vidrio-suave");
    let mut nombre = None;
    if p.guardar && p.nombres.is_empty() {
        let e = gtk::Entry::new();
        e.set_text(&p.nombre);
        e.set_hexpand(true);
        e.set_placeholder_text(Some("Nombre del archivo"));
        abajo.append(&ui::campo("Guardar como", &e));
        nombre = Some(e);
    }
    let mut controles = Vec::new();
    if !p.elecciones.is_empty() {
        let fila = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        for c in &p.elecciones {
            if c.opciones.is_empty() {
                let cb = gtk::CheckButton::with_label(&c.etiqueta);
                cb.set_active(c.inicial == "true");
                fila.append(&cb);
                controles.push((c.id.clone(), ControlEleccion::Casilla(cb)));
            } else {
                let caja = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                caja.append(&ui::etiqueta(&c.etiqueta, "etiqueta-campo"));
                let nombres: Vec<&str> = c.opciones.iter().map(|(_, n)| n.as_str()).collect();
                let dd = gtk::DropDown::from_strings(&nombres);
                if let Some(i) = c.opciones.iter().position(|(id, _)| *id == c.inicial) {
                    dd.set_selected(i as u32);
                }
                caja.append(&dd);
                fila.append(&caja);
                controles.push((c.id.clone(), ControlEleccion::Lista(dd, c.opciones.iter().map(|(i, _)| i.clone()).collect())));
            }
        }
        abajo.append(&fila);
    }
    let fila_botones = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let info = ui::etiqueta("", "ajuste-sub");
    info.set_xalign(0.0);
    info.set_hexpand(true);
    info.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    fila_botones.append(&info);
    let mut filtros = None;
    if !p.filtros.is_empty() {
        let nombres: Vec<&str> = p.filtros.iter().map(|f| f.nombre.as_str()).collect();
        let dd = gtk::DropDown::from_strings(&nombres);
        dd.set_selected(p.filtro_actual.unwrap_or(0).min(p.filtros.len() - 1) as u32);
        dd.set_valign(gtk::Align::Center);
        fila_botones.append(&dd);
        filtros = Some(dd);
    }
    let cancelar = ui::boton_texto("Cancelar", "secundario");
    let ok = ui::boton_texto(&etiqueta_aceptar(&p), "primario");
    fila_botones.append(&cancelar);
    fila_botones.append(&ok);
    abajo.append(&fila_botones);

    let derecha = gtk::Box::new(gtk::Orientation::Vertical, 8);
    derecha.set_hexpand(true);
    derecha.set_margin_end(10);
    derecha.set_margin_bottom(10);
    derecha.append(&panel.raiz);
    derecha.append(&abajo);

    let cuerpo = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    cuerpo.append(&marco_lateral);
    let sep = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep.set_width_request(8);
    cuerpo.append(&sep);
    cuerpo.append(&derecha);

    // Capa para avisos y confirmaciones.
    let capa = gtk::Overlay::new();
    capa.set_child(Some(&cuerpo));
    let avisos = gtk::Box::new(gtk::Orientation::Vertical, 6);
    avisos.set_halign(gtk::Align::Center);
    avisos.set_valign(gtk::Align::End);
    avisos.set_can_target(false);
    capa.add_overlay(&avisos);
    win.set_child(Some(&capa));
    ui::registrar_capa(&capa, &avisos);
    {
        let (c2, a2) = (capa.clone(), avisos.clone());
        win.connect_is_active_notify(move |w| {
            if w.is_active() {
                ui::registrar_capa(&c2, &a2);
            }
        });
    }

    let s = Rc::new(Selector {
        win: win.clone(),
        panel: panel.clone(),
        p: p.clone(),
        nombre,
        ok: ok.clone(),
        info,
        filtros,
        elecciones: controles,
        lugares: RefCell::new(Vec::new()),
        hecho: RefCell::new(Some(Box::new(hecho))),
        relleno: Cell::new(false),
    });

    // Panel en modo selector.
    let filtro_inicial = p.filtros.get(p.filtro_actual.unwrap_or(0)).cloned();
    let (w_act, w_cam) = (Rc::downgrade(&s), Rc::downgrade(&s));
    panel.poner_selector(ModoSel {
        multiple: p.multiple && !p.guardar,
        solo_carpetas: p.carpetas || !p.nombres.is_empty(),
        filtro: filtro_inicial.map(|f| Rc::new(move |e: &Entrada| f.coincide(e)) as Rc<dyn Fn(&Entrada) -> bool>),
        al_activar: Rc::new(move |e| {
            if let Some(s) = w_act.upgrade() {
                s.al_activar(e);
            }
        }),
        al_cambiar: Rc::new(move || {
            if let Some(s) = w_cam.upgrade() {
                s.al_cambiar_seleccion();
            }
        }),
    });
    let anf: Rc<dyn Anfitrion> = s.clone();
    panel.poner_anfitrion(Rc::downgrade(&anf));
    panel.marcar_activo(true);

    s.construir_lugares(&lateral);

    // Eventos.
    let w = Rc::downgrade(&s);
    ok.connect_clicked(move |_| {
        if let Some(s) = w.upgrade() {
            s.aceptar();
        }
    });
    let w = Rc::downgrade(&s);
    cancelar.connect_clicked(move |_| {
        if let Some(s) = w.upgrade() {
            s.terminar(None);
        }
    });
    let w = Rc::downgrade(&s);
    b_cerrar.connect_clicked(move |_| {
        if let Some(s) = w.upgrade() {
            s.terminar(None);
        }
    });
    let pw = Rc::downgrade(&panel);
    b_ocultos.connect_clicked(move |_| {
        if let Some(p) = pw.upgrade() {
            p.poner_ocultos(!p.ocultos.get());
        }
    });
    let w = Rc::downgrade(&s);
    b_carpeta.connect_clicked(move |_| {
        if let Some(s) = w.upgrade() {
            s.nueva_carpeta();
        }
    });
    if let Some(e) = &s.nombre {
        let w = Rc::downgrade(&s);
        e.connect_activate(move |_| {
            if let Some(s) = w.upgrade() {
                s.aceptar();
            }
        });
        let w = Rc::downgrade(&s);
        e.connect_changed(move |_| {
            if let Some(s) = w.upgrade() {
                s.actualizar();
            }
        });
    }
    if let Some(dd) = &s.filtros {
        let w = Rc::downgrade(&s);
        dd.connect_selected_notify(move |dd| {
            let Some(s) = w.upgrade() else { return };
            let f = s.p.filtros.get(dd.selected() as usize).cloned();
            s.panel.filtro_selector(f.map(|f| Rc::new(move |e: &Entrada| f.coincide(e)) as Rc<dyn Fn(&Entrada) -> bool>));
        });
    }
    let w = Rc::downgrade(&s);
    win.connect_close_request(move |_| {
        if let Some(s) = w.upgrade() {
            s.terminar(None);
        }
        glib::Propagation::Proceed
    });
    let tecla = gtk::EventControllerKey::new();
    let w = Rc::downgrade(&s);
    tecla.connect_key_pressed(move |_, k, _, m| {
        let Some(s) = w.upgrade() else { return glib::Propagation::Proceed };
        let ctrl = m.contains(gdk::ModifierType::CONTROL_MASK);
        if k == gdk::Key::Escape && !ui::hay_modal() {
            s.terminar(None);
            return glib::Propagation::Stop;
        }
        if ctrl && (k == gdk::Key::l || k == gdk::Key::L) {
            s.panel.editar_ruta();
            return glib::Propagation::Stop;
        }
        if ctrl && (k == gdk::Key::h || k == gdk::Key::H) {
            s.panel.poner_ocultos(!s.panel.ocultos.get());
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    win.add_controller(tecla);

    personalizar::preparar_ventana(win.upcast_ref());
    unsafe {
        win.set_data("selector", s.clone());
    }
    panel.recargar();
    s.actualizar();
    win.present();
    let pw = Rc::downgrade(&panel);
    glib::idle_add_local_once(move || {
        if let Some(p) = pw.upgrade() {
            p.enfocar_vista();
        }
    });
    if let Some(e) = &s.nombre {
        let e = e.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
            e.grab_focus();
            // Selecciona el nombre sin la extensión.
            let t = e.text().to_string();
            let fin = Path::new(&t).file_stem().map(|s| s.to_string_lossy().chars().count() as i32).unwrap_or(-1);
            e.select_region(0, if fin <= 0 { -1 } else { fin });
        });
    }
    s
}

impl Selector {
    /// Cierra la ventana sin contestar (la petición ya se cerró desde el portal).
    pub fn descartar(&self) {
        self.hecho.borrow_mut().take();
        self.cerrar_ventana();
    }

    fn cerrar_ventana(&self) {
        let win = self.win.clone();
        glib::idle_add_local_once(move || {
            win.destroy();
            unsafe {
                let _ = win.steal_data::<Rc<Selector>>("selector");
            }
        });
    }

    fn terminar(&self, r: Option<Respuesta>) {
        let f = self.hecho.borrow_mut().take();
        if let Some(f) = f {
            f(r);
            self.cerrar_ventana();
        }
    }

    fn construir_lugares(self: &Rc<Self>, l: &gtk::Box) {
        let casa = archivos::casa();
        let seccion = |t: &str| {
            let s = ui::etiqueta(t, "seccion");
            s.set_xalign(0.0);
            l.append(&s);
        };
        let mut lista: Vec<(String, &str, &str, PathBuf)> = Vec::new();
        seccion("LUGARES");
        lista.push(("\u{f015}".into(), "#cba6f7", "Inicio", casa.clone()));
        for (d, g, n) in [
            (glib::UserDirectory::Desktop, "\u{f108}", "Escritorio"),
            (glib::UserDirectory::Documents, "\u{f02d}", "Documentos"),
            (glib::UserDirectory::Downloads, "\u{f019}", "Descargas"),
            (glib::UserDirectory::Pictures, "\u{f03e}", "Imágenes"),
            (glib::UserDirectory::Music, "\u{f001}", "Música"),
            (glib::UserDirectory::Videos, "\u{f03d}", "Vídeos"),
        ] {
            if let Some(p) = glib::user_special_dir(d)
                && p != casa
                && p.is_dir()
            {
                lista.push((g.into(), "#89b4fa", n, p));
            }
        }
        for (g, c, n, p) in lista {
            self.anadir_lugar(l, &g, c, n, p);
        }
        let favs = config::cargar_estado().favoritos;
        let favs: Vec<PathBuf> = favs.into_iter().map(PathBuf::from).filter(|p| p.is_dir()).collect();
        if !favs.is_empty() {
            seccion("FAVORITOS");
            for p in favs {
                let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
                self.anadir_lugar(l, "\u{f005}", "#f9e2af", &n, p);
            }
        }
        seccion("DISPOSITIVOS");
        self.anadir_lugar(l, "\u{f0a0}", "#9399b2", "Sistema de archivos", PathBuf::from("/"));
        for m in gio::VolumeMonitor::get().mounts() {
            if let Some(p) = m.root().path()
                && p.is_dir()
                && !m.is_shadowed()
            {
                self.anadir_lugar(l, "\u{f0a0}", "#94e2d5", &m.name(), p);
            }
        }
    }

    fn anadir_lugar(self: &Rc<Self>, l: &gtk::Box, glifo: &str, color: &str, nombre: &str, ruta: PathBuf) {
        let b = ui::boton_lugar(glifo, color, nombre, "");
        let (w, r) = (Rc::downgrade(self), ruta.clone());
        b.connect_clicked(move |_| {
            if let Some(s) = w.upgrade() {
                s.panel.ir_local(&r);
                s.panel.enfocar_vista();
            }
        });
        l.append(&b);
        self.lugares.borrow_mut().push((ruta, b));
    }

    fn marcar_lugar(&self) {
        let actual = self.panel.carpeta_local();
        for (r, b) in self.lugares.borrow().iter() {
            if Some(r) == actual.as_ref() {
                b.add_css_class("actual");
            } else {
                b.remove_css_class("actual");
            }
        }
    }

    fn al_activar(self: &Rc<Self>, e: Entrada) {
        if self.p.guardar {
            if let Some(n) = &self.nombre {
                n.set_text(&e.nombre);
            }
            self.aceptar();
            return;
        }
        // Abrir: si el archivo no está en la selección, pasa a ser la selección.
        let pos = self.panel.posiciones();
        let ya = pos.iter().any(|p| self.panel.entrada(*p).is_some_and(|x| x.ruta == e.ruta));
        if !ya {
            for i in 0..self.panel.n() {
                if self.panel.entrada(i).is_some_and(|x| x.ruta == e.ruta) {
                    self.panel.sel.select_item(i, true);
                    break;
                }
            }
        }
        self.aceptar();
    }

    fn al_cambiar_seleccion(&self) {
        // En «guardar», elegir un archivo existente rellena el nombre.
        if self.p.guardar
            && let Some(n) = &self.nombre
        {
            let sel = self.panel.seleccionadas();
            if let [e] = sel.as_slice()
                && !e.dir
                && n.text() != e.nombre
            {
                self.relleno.set(true);
                n.set_text(&e.nombre);
                self.relleno.set(false);
            }
        }
        self.actualizar();
    }

    /// Activa o no el botón principal y escribe la ayuda de abajo.
    fn actualizar(&self) {
        let carpeta = self.panel.carpeta_local();
        let sel = self.panel.seleccionadas();
        let (ok, texto) = if self.p.guardar {
            let destino = carpeta.as_ref().map(|c| c.display().to_string()).unwrap_or_default();
            if !self.p.nombres.is_empty() {
                (carpeta.is_some(), format!("Se guardarán {} archivos en {destino}", self.p.nombres.len()))
            } else {
                let n = self.nombre.as_ref().map(|n| n.text().trim().to_string()).unwrap_or_default();
                (!n.is_empty() && carpeta.is_some(), format!("Se guardará en {destino}"))
            }
        } else if self.p.carpetas {
            let t = match sel.len() {
                0 => carpeta.as_ref().map(|c| format!("Se elegirá la carpeta actual: {}", c.display())).unwrap_or_default(),
                1 => format!("Carpeta: {}", sel[0].nombre),
                n => format!("{n} carpetas"),
            };
            (carpeta.is_some() || !sel.is_empty(), t)
        } else {
            let archivos = sel.iter().filter(|e| !e.dir).count();
            let t = match archivos {
                0 if sel.iter().any(|e| e.dir) => "Intro o doble clic para entrar en la carpeta".to_string(),
                0 => "Elige un archivo".to_string(),
                1 => sel.iter().find(|e| !e.dir).map(|e| e.nombre.clone()).unwrap_or_default(),
                n => format!("{n} archivos seleccionados"),
            };
            (archivos > 0, t)
        };
        self.ok.set_sensitive(ok);
        self.info.set_text(&texto);
    }

    fn respuesta(&self, uris: Vec<String>) -> Respuesta {
        let filtro = self.filtros.as_ref().and_then(|dd| self.p.filtros.get(dd.selected() as usize)).map(|f| f.original.clone());
        let elecciones = self
            .elecciones
            .iter()
            .map(|(id, c)| {
                let v = match c {
                    ControlEleccion::Casilla(cb) => if cb.is_active() { "true" } else { "false" }.to_string(),
                    ControlEleccion::Lista(dd, ids) => ids.get(dd.selected() as usize).cloned().unwrap_or_default(),
                };
                (id.clone(), v)
            })
            .collect();
        Respuesta { uris, filtro, elecciones }
    }

    fn aceptar(self: &Rc<Self>) {
        let Some(carpeta) = self.panel.carpeta_local() else { return };
        if self.p.guardar {
            return self.aceptar_guardar(carpeta);
        }
        let sel = self.panel.seleccionadas();
        let uris: Vec<String> = if self.p.carpetas {
            if sel.is_empty() { vec![uri(&carpeta)] } else { sel.iter().filter(|e| e.dir).map(|e| uri(Path::new(&e.ruta))).collect() }
        } else {
            sel.iter().filter(|e| !e.dir).map(|e| uri(Path::new(&e.ruta))).collect()
        };
        if uris.is_empty() {
            return;
        }
        let r = self.respuesta(uris);
        self.terminar(Some(r));
    }

    fn aceptar_guardar(self: &Rc<Self>, carpeta: PathBuf) {
        let destinos: Vec<PathBuf> = if !self.p.nombres.is_empty() {
            self.p.nombres.iter().map(|n| carpeta.join(n)).collect()
        } else {
            let n = self.nombre.as_ref().map(|n| n.text().trim().to_string()).unwrap_or_default();
            if n.is_empty() {
                return;
            }
            if n.contains('/') || n == "." || n == ".." {
                ui::aviso_error("El nombre no puede contener «/»");
                return;
            }
            let d = carpeta.join(&n);
            if d.is_dir() {
                // Escribió el nombre de una carpeta: entra en ella.
                self.panel.ir_local(&d);
                if let Some(e) = &self.nombre {
                    e.set_text(&self.p.nombre);
                }
                return;
            }
            vec![d]
        };
        if let Some(d) = destinos.iter().find(|d| d.is_dir()) {
            ui::aviso_error(&format!("«{}» es una carpeta", d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            return;
        }
        let existentes: Vec<String> = destinos.iter().filter(|d| d.exists()).filter_map(|d| d.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        let uris: Vec<String> = destinos.iter().map(|d| uri(d)).collect();
        let w: Weak<Selector> = Rc::downgrade(self);
        let fin = move || {
            if let Some(s) = w.upgrade() {
                let r = s.respuesta(uris.clone());
                s.terminar(Some(r));
            }
        };
        match existentes.as_slice() {
            [] => fin(),
            [uno] => ui::confirmar(&format!("«{uno}» ya existe"), "¿Quieres reemplazarlo? Se perderá su contenido actual.", "Reemplazar", fin),
            varios => ui::confirmar(&format!("{} archivos ya existen", varios.len()), "¿Quieres reemplazarlos? Se perderá su contenido actual.", "Reemplazar", fin),
        }
    }

    fn nueva_carpeta(self: &Rc<Self>) {
        let Some(base) = self.panel.carpeta_local() else { return };
        let w = Rc::downgrade(self);
        ui::pedir_texto("Nueva carpeta", "Se creará en la carpeta que estás viendo", "Carpeta nueva", None, "Crear", move |t| {
            let t = t.trim().to_string();
            if t.contains('/') || t == "." || t == ".." {
                ui::aviso_error("Nombre no válido");
                return;
            }
            let d = base.join(&t);
            match std::fs::create_dir(&d) {
                Ok(()) => {
                    if let Some(s) = w.upgrade() {
                        s.panel.ir_local(&d);
                    }
                }
                Err(e) => ui::aviso_error(&format!("No he podido crear la carpeta: {e}")),
            }
        });
    }
}

impl Anfitrion for Selector {
    fn panel_enfocado(&self, _i: usize) {}
    fn menu_contextual(&self, _i: usize, _w: &gtk::Widget, _x: f64, _y: f64, _sobre: bool) {}
    fn ubicacion_cambiada(&self, _i: usize) {
        self.marcar_lugar();
        self.actualizar();
    }
    fn soltar(&self, _i: usize, _origen: Sitio, _rutas: Vec<String>, _mover: bool) {}
}
