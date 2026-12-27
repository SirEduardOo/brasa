//! Ventana, pestañas, atajos y ratón.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use alacritty_terminal::event::Event;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode, point_to_viewport, viewport_to_point};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::macos::{OptionAsAlt, WindowAttributesExtMacOS, WindowExtMacOS};
use winit::window::{Theme as SystemTheme, CursorIcon, UserAttentionType, Window, WindowId};

use crate::ai::{self, Ask, Reply};
use crate::blocks::{self, Block, Command, Shell};
use crate::config::{self, Appearance, Config};
use crate::keys;
use crate::layout::{Axis, Dir, Node, PaneId, Rect, neighbor};
use crate::pane::{Listener, Pane, Size};
use crate::macos;
use crate::procs;
use crate::render::{Face, Renderer};
use crate::search::Search;
use crate::suggest::{self, Entry, Folders, History, Target};
use crate::view::{self, Action, BlockView, Panel, PaneStyle};

const BAR: f32 = 42.0;
/// Espacio de los botones de cerrar, minimizar y ampliar.
const TRAFFIC_LIGHTS: f32 = 88.0;
const MAX_EXPLAIN: usize = 12_000;
/// Tiempo mínimo entre dos fotogramas causados por la salida de un programa. El
/// primero tras una pausa, como el eco de una tecla, se dibuja al momento.
const OUTPUT_FRAME: Duration = Duration::from_millis(15);
/// Cuánto se muestra «Copiado» en el botón.
const COPIED: Duration = Duration::from_millis(1500);
/// Cuánto vale la lectura de una carpeta antes de repetirla en segundo plano.
const LISTING_AGE: Duration = Duration::from_secs(1);
const MAX_LISTINGS: usize = 32;

#[derive(Debug)]
pub enum UserEvent {
    Term(PaneId, Event),
    Ai(u64, Result<Reply, String>),
    Shell(PaneId, Shell),
    History(Vec<String>),
    Listing(PathBuf, Vec<Entry>),
    /// macOS pidió cerrar la app con programas en ejecución.
    Quit,
}

struct Tab {
    root: Node,
    focus: PaneId,
}

/// Asistente abierto y panel al que irá el resultado.
struct Assistant {
    panel: Panel,
    target: PaneId,
    /// Se conserva para cancelar la petición al cerrar.
    job: Option<ai::Job>,
    generation: u64,
}

#[derive(Default)]
struct Mouse {
    x: f32,
    y: f32,
    /// Panel donde se inició el arrastre y si lo gestiona el programa.
    drag: Option<(PaneId, bool, u8)>,
    last_cell: Option<Point<usize>>,
    click: Option<(Instant, Point<usize>, u8)>,
}

/// Bloque de un panel: el comando número `id` de ese panel.
type BlockId = (PaneId, u64);

/// Lo que se dibujó de los bloques en el último fotograma.
#[derive(Default)]
struct Drawn {
    rects: Vec<(BlockId, Rect)>,
    buttons: Vec<(BlockId, Action, Rect)>,
    hover: Option<BlockId>,
    /// Cuándo cambia el tiempo de un comando en marcha.
    tick: Option<Instant>,
    /// Opciones de la lista de sugerencias, y la lista entera.
    options: Vec<(usize, Rect)>,
    list: Rect,
}

/// Lo que se usa para sugerir, común a todos los paneles.
struct Memory {
    home: PathBuf,
    history: History,
    history_file: Option<PathBuf>,
    folders: Folders,
    /// Carpetas leídas. `None` mientras se leen por primera vez.
    listings: HashMap<PathBuf, (Instant, Option<Vec<Entry>>)>,
}

pub struct App {
    proxy: EventLoopProxy<UserEvent>,
    cfg: Config,
    cfg_time: Option<SystemTime>,
    zoom: f32,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    clipboard: Option<arboard::Clipboard>,
    tabs: Vec<Tab>,
    current: usize,
    panes: HashMap<PaneId, Pane>,
    next_id: u64,
    mods: ModifiersState,
    mouse: Mouse,
    active: bool,
    occluded: bool,
    preedit: String,
    assistant: Option<Assistant>,
    search: Option<Search>,
    tab_rects: Vec<Rect>,
    ai_button: Rect,
    new_button: Rect,
    /// macOS está en modo oscuro.
    system_dark: bool,
    drawn: Drawn,
    /// Bloque elegido con ⌘↑ y ⌘↓.
    selected: Option<BlockId>,
    /// Bloque recién copiado, para confirmarlo en su botón.
    copied: Option<(BlockId, Instant)>,
    icon: CursorIcon,
    last_draw: Instant,
    memory: Memory,
}

impl App {
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let memory = Memory {
            history: History::default(),
            history_file: None,
            folders: Folders::load(&Folders::file(&home)),
            listings: HashMap::new(),
            home,
        };
        Self {
            memory,
            proxy,
            cfg: Config::default(),
            cfg_time: None,
            zoom: 0.0,
            window: None,
            renderer: None,
            clipboard: arboard::Clipboard::new().ok(),
            tabs: vec![],
            current: 0,
            panes: HashMap::new(),
            next_id: 1,
            mods: ModifiersState::empty(),
            mouse: Mouse::default(),
            active: true,
            occluded: false,
            preedit: String::new(),
            assistant: None,
            search: None,
            tab_rects: vec![],
            ai_button: Rect::default(),
            new_button: Rect::default(),
            system_dark: false,
            drawn: Drawn::default(),
            selected: None,
            copied: None,
            icon: CursorIcon::Default,
            last_draw: Instant::now(),
        }
    }

    // --- Utilidades ---------------------------------------------------------

    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn scale(&self) -> f32 {
        self.window.as_ref().map_or(1.0, |w| w.scale_factor() as f32)
    }

    fn cell(&self) -> (f32, f32) {
        self.renderer.as_ref().map_or((8.0, 16.0), |r| (r.cell.w, r.cell.h))
    }

    fn focus(&self) -> Option<PaneId> {
        self.tabs.get(self.current).map(|t| t.focus)
    }

    fn focused(&self) -> Option<&Pane> {
        self.focus().and_then(|id| self.panes.get(&id))
    }

    fn mode(&self) -> TermMode {
        self.focused().map_or(TermMode::NONE, |p| *p.term.lock().mode())
    }

    fn show_error(&mut self, message: String) {
        self.open_panel(Panel::Error(message));
    }

    fn open_panel(&mut self, panel: Panel) {
        let target = self.focus().unwrap_or(0);
        self.next_id += 1;
        self.assistant = Some(Assistant { panel, target, job: None, generation: self.next_id });
        self.redraw();
    }

    fn close_panel(&mut self) {
        self.assistant = None;
        self.redraw();
    }

    fn copy(&mut self, text: String) {
        if let Some(c) = &mut self.clipboard {
            let _ = c.set_text(text);
        }
    }

    fn clipboard_text(&mut self) -> Option<String> {
        self.clipboard.as_mut()?.get_text().ok().filter(|t| !t.is_empty())
    }

    // --- Pestañas y paneles -------------------------------------------------

    /// Zona útil de los paneles, incluido el margen.
    fn area(&self) -> Rect {
        let (w, h) = self.renderer.as_ref().map_or((0.0, 0.0), |r| r.size());
        let bar = (BAR * self.scale()).round();
        Rect { x: 0.0, y: bar, w, h: (h - bar).max(1.0) }
    }

    fn slots(&self, tab: &Tab) -> Vec<(PaneId, Rect)> {
        let mut out = vec![];
        tab.root.rects(self.area(), self.scale().round(), &mut out);
        out
    }

    fn relayout(&mut self) {
        let cell = self.cell();
        let pad = (self.cfg.padding * self.scale()).round();
        let slots: Vec<_> = self.tabs.iter().flat_map(|t| self.slots(t)).collect();
        for (id, r) in slots {
            let Some(p) = self.panes.get_mut(&id) else { continue };
            let (w, h) = ((r.w - pad * 2.0).max(cell.0 * 2.0), (r.h - pad * 2.0).max(cell.1));
            let size = Size { cols: (w / cell.0) as usize, lines: (h / cell.1) as usize };
            p.rect = Rect { x: r.x + pad, y: r.y + pad, w, h };
            p.resize(size, cell);
        }
        self.redraw();
    }

    fn spawn(&mut self, cwd: Option<PathBuf>) -> Option<PaneId> {
        self.next_id += 1;
        let id = self.next_id;
        let size = Size { cols: 80, lines: 24 };
        match Pane::new(id, &self.cfg, cwd, size, self.cell(), self.proxy.clone()) {
            Ok(p) => {
                self.panes.insert(id, p);
                Some(id)
            },
            Err(e) => {
                self.show_error(format!("No se pudo abrir la shell: {e}"));
                None
            },
        }
    }

    fn new_tab(&mut self) {
        let cwd = self.focused().and_then(Pane::cwd);
        if let Some(id) = self.spawn(cwd) {
            let at = (self.current + 1).min(self.tabs.len());
            self.tabs.insert(at, Tab { root: Node::Leaf(id), focus: id });
            self.current = at;
            self.relayout();
        }
    }

    fn split(&mut self, axis: Axis) {
        let Some(from) = self.focus() else { return };
        let cwd = self.focused().and_then(Pane::cwd);
        if let Some(id) = self.spawn(cwd) {
            let tab = &mut self.tabs[self.current];
            tab.root.split(from, id, axis);
            tab.focus = id;
            self.relayout();
        }
    }

    fn close_pane(&mut self, id: PaneId, el: &ActiveEventLoop) {
        if self.panes.remove(&id).is_none() {
            return;
        }
        self.search = self.search.take().filter(|s| s.target != id);
        // Si el programa terminó mientras se preguntaba, ya no hay nada que decidir.
        self.assistant = self.assistant.take().filter(|a| {
            a.target != id || !matches!(a.panel, Panel::Confirm { all: false, .. })
        });
        if let Some(i) = self.tabs.iter().position(|t| t.root.contains(id)) {
            let tab = self.tabs.remove(i);
            let slots = self.slots(&tab);
            let near = [Dir::Left, Dir::Up, Dir::Right, Dir::Down]
                .into_iter()
                .find_map(|dir| neighbor(&slots, id, dir));
            if let Some(root) = tab.root.remove(id) {
                let focus = if tab.focus == id { near.unwrap_or(root.first()) } else { tab.focus };
                self.tabs.insert(i, Tab { root, focus });
            } else if self.current > i || self.current == self.tabs.len() {
                self.current = self.current.saturating_sub(1);
            }
        }
        if self.tabs.is_empty() {
            el.exit();
        } else {
            self.relayout();
        }
    }

    /// Cierra un panel, o la app entera, preguntando si hay algo en marcha.
    fn request_close(&mut self, id: Option<PaneId>, el: &ActiveEventLoop) {
        let running = procs::running(id);
        if running.is_empty() {
            return self.close_now(id, el);
        }
        if let Some(w) = &self.window {
            w.set_minimized(false);
            w.focus_window();
        }
        self.open_panel(Panel::Confirm { running, all: id.is_none() });
    }

    fn close_now(&mut self, id: Option<PaneId>, el: &ActiveEventLoop) {
        match id {
            Some(id) => self.close_pane(id, el),
            None => el.exit(),
        }
    }

    fn select_tab(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.current = i;
            self.redraw();
        }
    }

    fn cycle_tab(&mut self, forward: bool) {
        let n = self.tabs.len().max(1);
        self.select_tab((self.current + if forward { 1 } else { n - 1 }) % n);
    }

    fn move_focus(&mut self, dir: Dir) {
        let Some(tab) = self.tabs.get(self.current) else { return };
        if let Some(id) = neighbor(&self.slots(tab), tab.focus, dir) {
            self.tabs[self.current].focus = id;
            self.redraw();
        }
    }

    // --- Configuración ------------------------------------------------------

    fn apply_font(&mut self) {
        let (scale, pt) = (self.scale(), (self.cfg.font_size + self.zoom).clamp(6.0, 72.0));
        let result = self.renderer.as_mut().map(|r| r.set_font(&self.cfg.font, pt, self.cfg.line_height, scale));
        if let Some(Err(e)) = result {
            self.show_error(e);
        }
        self.relayout();
    }

    fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(6.0 - self.cfg.font_size, 72.0 - self.cfg.font_size);
        self.apply_font();
    }

    fn apply_option_key(&self) {
        if let Some(w) = &self.window {
            let alt = if self.cfg.option_as_alt { OptionAsAlt::Both } else { OptionAsAlt::None };
            w.set_option_as_alt(alt);
        }
    }

    fn apply_theme(&mut self) {
        self.cfg.use_theme(self.system_dark);
        self.redraw();
    }

    fn reload_config(&mut self) {
        let time = config::modified();
        if time == self.cfg_time {
            return;
        }
        self.cfg_time = time;
        match config::load() {
            Ok(cfg) => {
                self.cfg = cfg;
                procs::set_confirm(self.cfg.confirm_close);
                self.apply_option_key();
                if let Some(w) = &self.window {
                    w.set_theme(window_theme(self.cfg.appearance));
                    self.system_dark = w.theme() == Some(SystemTheme::Dark);
                }
                self.apply_theme();
                self.apply_font();
            },
            Err(e) => self.show_error(format!("Configuración sin aplicar. {e}")),
        }
    }

    // --- Asistente ----------------------------------------------------------

    fn ask(&mut self, ask: Ask, label: &'static str) {
        self.open_panel(Panel::Loading { label, since: Instant::now() });
        let Some(a) = &mut self.assistant else { return };
        let (generation, proxy) = (a.generation, self.proxy.clone());
        let done = move |r| {
            let _ = proxy.send_event(UserEvent::Ai(generation, r));
        };
        match ai::start(&self.cfg.ai, ask, done) {
            Ok(job) => a.job = Some(job),
            Err(e) => a.panel = Panel::Error(e),
        }
    }

    // --- Bloques ------------------------------------------------------------

    fn with_block<R>(
        &self,
        (pane, id): BlockId,
        read: impl FnOnce(&Term<Listener>, &Block, &Command) -> R,
    ) -> Option<R> {
        let p = self.panes.get(&pane)?;
        let term = p.term.lock();
        let log = p.log();
        let block = blocks::all(&term, &log.key).into_iter().rfind(|b| b.id == id)?;
        Some(read(&term, &block, log.get(id)?))
    }

    fn copy_block(&mut self, id: BlockId) {
        let output = self.with_block(id, |term, b, c| {
            blocks::text(term, blocks::output_start(term, b, c), b)
        });
        if let Some(text) = output.filter(|t| !t.is_empty()) {
            self.copy(text);
            self.copied = Some((id, Instant::now()));
            self.redraw();
        }
    }

    /// Envía el comando, su salida y su código. `false` si ya no está.
    fn explain_block(&mut self, id: BlockId) -> bool {
        let read = self.with_block(id, |term, b, c| {
            (blocks::text(term, b.prompt, b), c.end.map(|(_, code)| code))
        });
        let Some((text, code)) = read else { return false };
        let mut output = shorten(&text);
        if let Some(code) = code {
            output += &format!("\n[código de salida: {code}]");
        }
        let label = if code == Some(0) { "Explicando el comando" } else { "Explicando el error" };
        self.ask(Ask::Explain { output }, label);
        true
    }

    /// Va al comando anterior o siguiente y lo deja elegido.
    fn step_block(&mut self, older: bool) {
        let Some(id) = self.focus() else { return };
        let Some(p) = self.panes.get(&id) else { return };
        let mut term = p.term.lock();
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let list: Vec<_> = {
            let log = p.log();
            let all = blocks::all(&term, &log.key);
            all.into_iter().filter(|b| log.get(b.id).is_some()).collect()
        };
        let now = self.selected.filter(|s| s.0 == id);
        let at = now.and_then(|s| list.iter().position(|b| b.id == s.1));
        let next = match (at, older) {
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) => Some(i + 1),
            (None, true) => list.len().checked_sub(1),
            (None, false) => None,
        };
        let offset = term.grid().display_offset() as i32;
        match next.and_then(|i| list.get(i)) {
            Some(b) => {
                let bottom = p.size.lines as i32 - 1 - offset;
                if b.top.0 < -offset || b.end.0 > bottom {
                    // Deja a la vista la línea que lo separa del anterior.
                    term.scroll_display(Scroll::Delta(1 - b.top.0 - offset));
                }
                self.selected = Some((id, b.id));
            },
            None => {
                term.scroll_display(Scroll::Bottom);
                self.selected = None;
            },
        }
        drop(term);
        self.redraw();
    }

    /// Bloques visibles de un panel, con lo que hay que dibujar de cada uno.
    fn block_views(&self, id: PaneId, slot: Rect, cell: f32, tick: &mut Option<Instant>) -> Vec<BlockView> {
        let Some(p) = self.panes.get(&id) else { return vec![] };
        let term = p.term.lock();
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return vec![];
        }
        let log = p.log();
        let mut anchor = p.anchor.get();
        let list = blocks::visible(&term, &log.key, log.revision, &mut anchor);
        p.anchor.set(anchor);
        let offset = term.grid().display_offset() as i32;
        let now = Instant::now();
        let last_failed = log.last_failed();
        let searching = self.search.as_ref().is_some_and(|s| s.target == id);
        // El corte cae en mitad de la línea en blanco anterior a la cabecera.
        let cut = |b: &Block| match b.top.0 + offset {
            row if row > 0 => p.rect.y + (row as f32 - 0.5) * cell,
            _ => slot.y,
        };
        let mut views: Vec<BlockView> = vec![];
        for (i, b) in list.iter().enumerate() {
            let (y, row) = (cut(b).round(), b.top.0 + offset);
            let end = list.get(i + 1).map_or(slot.y + slot.h, |n| cut(n).round());
            let rect = Rect { x: slot.x, y, w: slot.w, h: end - y };
            let mut view = BlockView {
                id: b.id,
                rect,
                divided: row > 1,
                header: (row >= 0).then_some(p.rect.y + row as f32 * cell),
                outcome: None,
                failed: false,
                time: String::new(),
                selected: self.selected == Some((id, b.id)),
                buttons: vec![],
            };
            if let Some(c) = log.get(b.id) {
                view.outcome = c.outcome();
                view.failed = c.failed();
                if let Some((took, _)) = c.end {
                    view.time = blocks::duration(took);
                    let hover = rect.contains(self.mouse.x, self.mouse.y);
                    let chosen = hover || view.selected;
                    if chosen && !searching && blocks::output_start(&term, b, c) <= b.end {
                        let done = self.copied.is_some_and(|(k, _)| k == (id, b.id));
                        view.buttons.push((Action::Copy, if done { "Copiado" } else { "Copiar salida" }));
                    }
                    // Va al final para no moverse cuando aparece el de copiar.
                    if view.failed && !searching && (chosen || last_failed == Some(b.id)) {
                        view.buttons.push((Action::Explain, "Explicar error"));
                    }
                } else {
                    let (text, change) = blocks::running(now - c.started);
                    view.time = text;
                    if view.header.is_some() {
                        let at = now + change;
                        *tick = Some(tick.map_or(at, |t| t.min(at)));
                    }
                }
            }
            views.push(view);
        }
        views
    }

    /// Con ⌘E se explica la selección; si no hay, el bloque elegido, el último
    /// comando si falló o, en otro caso, el texto visible.
    fn explain(&mut self) {
        let Some(p) = self.focused() else { return };
        let selecting = p.term.lock().selection_to_string().is_some_and(|s| !s.trim().is_empty());
        if !selecting && let Some(id) = self.focus() {
            let failed = p.log().last_failed().map(|b| (id, b));
            let block = self.selected.filter(|s| s.0 == id).or(failed);
            if block.is_some_and(|b| self.explain_block(b)) {
                return;
            }
        }
        let Some(p) = self.focused() else { return };
        let (text, label) = {
            let term = p.term.lock();
            match term.selection_to_string().filter(|s| !s.trim().is_empty()) {
                Some(s) => (s, "Explicando la selección"),
                None => {
                    let offset = term.grid().display_offset();
                    let start = viewport_to_point(offset, Point::new(0, Column(0)));
                    let last = Point::new(p.size.lines - 1, Column(p.size.cols - 1));
                    let end = viewport_to_point(offset, last);
                    (term.bounds_to_string(start, end), "Explicando el texto visible")
                },
            }
        };
        let text = text.trim();
        if text.is_empty() {
            return self.show_error("No hay texto que explicar en este panel.".into());
        }
        let output = shorten(text);
        self.ask(Ask::Explain { output }, label);
    }

    fn ai_reply(&mut self, generation: u64, reply: Result<Reply, String>) {
        let Some(a) = self.assistant.as_mut().filter(|a| a.generation == generation) else {
            return;
        };
        a.job = None;
        a.panel = match reply {
            Ok(Reply::Command(s)) => Panel::Suggest(s),
            Ok(Reply::Text(text)) => Panel::Text { text, scroll: 0 },
            Err(e) => Panel::Error(e),
        };
        self.redraw();
    }

    fn panel_key(&mut self, key: &Key, text: Option<&str>, el: &ActiveEventLoop) {
        let cmd = self.mods.super_key();
        if matches!(key, Key::Named(NamedKey::Escape)) {
            return self.close_panel();
        }
        let is = |c: &str| cmd && matches!(key, Key::Character(k) if k.to_lowercase() == c);
        let (copy, pasted) = (is("c"), if is("v") { self.clipboard_text() } else { None });
        let enter = matches!(key, Key::Named(NamedKey::Enter));
        let Some(a) = &mut self.assistant else { return };
        match &mut a.panel {
            Panel::Input(input) => {
                if let Some(p) = pasted {
                    input.extend(p.chars().map(|c| if c.is_control() { ' ' } else { c }));
                } else if enter {
                    let request = input.trim().to_string();
                    if !request.is_empty() {
                        let cwd = self.focused().and_then(Pane::cwd);
                        self.ask(Ask::Command { request, cwd }, "Buscando el comando");
                    }
                } else if matches!(key, Key::Named(NamedKey::Backspace)) {
                    if cmd {
                        input.clear();
                    } else {
                        input.pop();
                    }
                } else if let Some(t) = text.filter(|_| !cmd && !self.mods.control_key()) {
                    input.extend(t.chars().filter(|c| !c.is_control()));
                }
            },
            Panel::Suggest(s) => {
                let command = s.command.trim().to_string();
                if copy {
                    self.copy(command);
                } else if enter {
                    let target = a.target;
                    if let (Some(c), Some(p)) = (ai::insertable(&command), self.panes.get(&target))
                    {
                        p.input(c.as_bytes().to_vec());
                        return self.close_panel();
                    }
                }
            },
            Panel::Text { text, scroll } => match key {
                Key::Named(NamedKey::ArrowDown) => {
                    *scroll = (*scroll + 1).min(text.lines().count() + text.len() / 40);
                },
                Key::Named(NamedKey::ArrowUp) => *scroll = scroll.saturating_sub(1),
                _ if copy => {
                    let text = text.clone();
                    self.copy(text);
                },
                _ => {},
            },
            Panel::Confirm { all, .. } => {
                if enter {
                    let id = (!*all).then_some(a.target);
                    self.assistant = None;
                    return self.close_now(id, el);
                }
            },
            Panel::Loading { .. } | Panel::Error(_) => {},
        }
        self.redraw();
    }

    // --- Sugerencias --------------------------------------------------------

    fn shell_event(&mut self, id: PaneId, event: Shell) {
        let Some(p) = self.panes.get_mut(&id).filter(|_| self.cfg.suggestions) else { return };
        let h = &mut p.hint;
        h.stale = false;
        h.tab = false;
        match event {
            Shell::Line(line) => {
                if line.is_empty() {
                    (h.asked, h.dismissed) = (None, None);
                    // Al empezar un prompt; antes de un `cd` ya se sabe dónde está.
                    let dir = p.cwd();
                    let h = &mut p.hint;
                    if dir != h.dir
                        && let Some(d) = &dir
                        && self.memory.folders.visit(d, &self.memory.home)
                    {
                        let _ = self.memory.folders.save(&Folders::file(&self.memory.home));
                    }
                    h.dir = dir;
                }
                p.hint.line = Some(line);
                self.suggest(id);
            },
            Shell::Busy => {
                h.line = None;
                h.clear();
            },
            Shell::Run(command) => {
                h.line = None;
                h.clear();
                if let Some(dir) = &h.dir {
                    self.memory.history.push(dir, &command);
                }
            },
            Shell::History(file) => {
                let file = PathBuf::from(file);
                if self.memory.history_file.as_ref() != Some(&file) {
                    self.memory.history_file = Some(file.clone());
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let _ = proxy.send_event(UserEvent::History(History::load(&file)));
                    });
                }
            },
        }
    }

    /// Pide leer una carpeta si hace falta. Se hace en otro hilo: un disco de red
    /// o un permiso de macOS pueden tardar. `false` si aún no hay nada.
    fn read_folder(&mut self, target: &Target) -> bool {
        let listings = &mut self.memory.listings;
        let known = listings.get(&target.dir);
        let ready = known.is_some_and(|l| l.1.is_some());
        if known.is_none_or(|l| l.1.is_some() && l.0.elapsed() > LISTING_AGE) {
            if listings.len() >= MAX_LISTINGS {
                listings.retain(|_, l| l.0.elapsed() < LISTING_AGE);
            }
            let old = listings.remove(&target.dir).and_then(|l| l.1);
            listings.insert(target.dir.clone(), (Instant::now(), old));
            let (dir, proxy) = (target.dir.clone(), self.proxy.clone());
            std::thread::spawn(move || {
                let list = suggest::read_dir(&dir);
                let _ = proxy.send_event(UserEvent::Listing(dir, list));
            });
        }
        ready
    }

    /// Recalcula lo que se sugiere para lo que hay escrito en un panel.
    fn suggest(&mut self, id: PaneId) {
        let Some(h) = self.panes.get(&id).map(|p| &p.hint) else { return };
        let Some(line) = h.line.clone() else { return };
        let word = suggest::parse(&line);
        let home = self.memory.home.clone();
        let target = h.dir.as_ref().and_then(|d| word.as_ref()?.target(d, &home));
        let start = word.as_ref().map(|w| w.start);
        let open = h.asked == start || h.typed && target.as_ref().is_some_and(|t| t.navigating);
        let tab = h.tab;
        let mut items = vec![];
        let mut ready = true;
        if let (Some(w), Some(t)) = (&word, &target)
            && (tab || open && h.dismissed != start)
        {
            ready = self.read_folder(t);
            if ready && let Some((_, Some(list))) = self.memory.listings.get(&t.dir) {
                items = w.items(list, t, &self.memory.folders, &home);
            }
        }
        let Some(p) = self.panes.get_mut(&id) else { return };
        let h = &mut p.hint;
        if tab && ready {
            h.tab = false;
            match &items[..] {
                // zsh sabe completar otras cosas.
                [] => return p.send(&b"\t"[..]),
                [only] if only.close => {
                    let only = only.clone();
                    h.typed = true;
                    return self.insert(id, &only);
                },
                _ => {
                    (h.asked, h.dismissed) = (start, None);
                    h.items = items;
                    h.selected = Some(0);
                },
            }
        } else {
            // Si solo queda lo que ya está escrito, la lista no aporta nada.
            if matches!(&items[..], [only] if only.exact) {
                items.clear();
            }
            if items != h.items {
                h.items = items;
                h.selected = None;
            }
        }
        h.update_ghost(&self.memory.history);
        self.redraw();
    }

    /// Escribe texto en la línea de órdenes como si se hubiera tecleado.
    fn type_in(&mut self, id: PaneId, bytes: Vec<u8>) {
        let Some(p) = self.panes.get_mut(&id).filter(|_| !bytes.is_empty()) else { return };
        p.hint.stale = true;
        p.hint.typed = true;
        p.input(bytes);
    }

    fn insert(&mut self, id: PaneId, item: &suggest::Item) {
        let line = self.panes.get(&id).and_then(|p| p.hint.line.as_deref());
        let Some(word) = line.and_then(suggest::parse) else { return };
        let bytes = suggest::edit(word.raw, &item.text);
        self.type_in(id, bytes);
    }

    /// `true` si la tecla era para las sugerencias.
    fn suggest_key(&mut self, key: &Key) -> bool {
        let Some(id) = self.focus() else { return false };
        let Key::Named(key) = key else { return self.accept_with_control(id, key) };
        let Some(p) = self.panes.get_mut(&id) else { return false };
        let h = &mut p.hint;
        if h.line.is_none() || h.stale || self.mods.control_key() {
            return false;
        }
        let (shift, alt, cmd) = (self.mods.shift_key(), self.mods.alt_key(), self.mods.super_key());
        let plain = !(shift || alt || cmd);
        let open = !h.items.is_empty();
        let last = h.items.len().saturating_sub(1);
        match key {
            NamedKey::ArrowRight if !shift && !h.ghost.is_empty() => {
                let text = if alt { suggest::first_word(&h.ghost) } else { &h.ghost };
                let bytes = text.as_bytes().to_vec();
                self.type_in(id, bytes);
                return true;
            },
            NamedKey::Tab if plain => {
                match h.choice().map(|i| h.items[i].clone()) {
                    Some(item) => self.insert(id, &item),
                    None if open => h.selected = Some(0),
                    None => {
                        h.tab = true;
                        self.suggest(id);
                        return true;
                    },
                }
            },
            NamedKey::Tab if shift && open => h.selected = Some(h.selected.map_or(last, |i| i.saturating_sub(1))),
            NamedKey::ArrowDown if plain && open => h.selected = Some(h.selected.map_or(0, |i| (i + 1).min(last))),
            NamedKey::ArrowUp if plain && h.selected.is_some() => {
                h.selected = h.selected.and_then(|i| i.checked_sub(1));
            },
            NamedKey::Enter if plain && h.selected.is_some() => {
                let item = h.items[h.selected.unwrap_or(0).min(last)].clone();
                self.insert(id, &item);
            },
            NamedKey::Escape if plain && open => {
                h.asked = None;
                h.dismissed = h.line.as_deref().and_then(suggest::parse).map(|w| w.start);
                h.clear();
            },
            _ => return false,
        }
        if let Some(p) = self.panes.get_mut(&id) {
            p.hint.update_ghost(&self.memory.history);
        }
        self.redraw();
        true
    }

    /// Ctrl+E y Ctrl+F, como en otras terminales con sugerencias.
    fn accept_with_control(&mut self, id: PaneId, key: &Key) -> bool {
        let accept = self.mods.control_key() && matches!(key, Key::Character(c) if matches!(c.as_str(), "e" | "f"));
        let Some(h) = self.panes.get(&id).map(|p| &p.hint).filter(|_| accept) else { return false };
        if h.stale || h.line.is_none() || h.ghost.is_empty() {
            return false;
        }
        let bytes = h.ghost.clone().into_bytes();
        self.type_in(id, bytes);
        true
    }

    // --- Teclado ------------------------------------------------------------

    /// Atajos con ⌘. Devuelve `true` si la tecla ya se atendió.
    fn shortcut(&mut self, key: &Key, el: &ActiveEventLoop) -> bool {
        let (shift, alt, ctrl) =
            (self.mods.shift_key(), self.mods.alt_key(), self.mods.control_key());
        if let Key::Named(NamedKey::Tab) = key {
            if ctrl {
                self.cycle_tab(!shift);
            }
            return ctrl;
        }
        if !self.mods.super_key() {
            return false;
        }
        if let Key::Named(named) = key {
            let dir = match named {
                NamedKey::ArrowLeft => Dir::Left,
                NamedKey::ArrowRight => Dir::Right,
                NamedKey::ArrowUp => Dir::Up,
                NamedKey::ArrowDown => Dir::Down,
                _ => return false,
            };
            if alt {
                self.move_focus(dir);
            } else if ctrl {
                if let Some(t) = self.tabs.get_mut(self.current) {
                    t.root.nudge(t.focus, dir, 0.04);
                }
                self.relayout();
            } else if shift && matches!(dir, Dir::Left | Dir::Right) {
                self.cycle_tab(dir == Dir::Right);
            } else if !shift && matches!(dir, Dir::Up | Dir::Down) {
                self.step_block(dir == Dir::Up);
            } else {
                return false;
            }
            return true;
        }
        let Key::Character(c) = key else { return false };
        match c.to_lowercase().as_str() {
            "t" => self.new_tab(),
            "w" => {
                if let Some(id) = self.focus() {
                    self.request_close(Some(id), el);
                }
            },
            "d" => self.split(if shift { Axis::Column } else { Axis::Row }),
            "i" => self.open_panel(Panel::Input(String::new())),
            "e" => self.explain(),
            "f" => {
                self.search = self.focus().map(Search::new);
                self.redraw();
            },
            "c" => {
                let text = self.focused().and_then(|p| p.term.lock().selection_to_string());
                if let Some(t) = text.filter(|t| !t.is_empty()) {
                    self.copy(t);
                } else if let Some(b) = self.selected.filter(|s| Some(s.0) == self.focus()) {
                    self.copy_block(b);
                }
            },
            "v" => {
                if let Some(text) = self.clipboard_text() {
                    let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
                    let id = self.focus().unwrap_or(0);
                    if let Some(p) = self.panes.get_mut(&id) {
                        (p.hint.stale, p.hint.typed) = (true, false);
                        p.input(keys::paste(&text, bracketed));
                    }
                }
            },
            "k" => {
                if let Some(p) = self.focused() {
                    p.term.lock().grid_mut().clear_history();
                    p.input(vec![0x0c]);
                }
            },
            "+" | "=" => self.set_zoom(self.zoom + 1.0),
            "-" => self.set_zoom(self.zoom - 1.0),
            "0" => self.set_zoom(0.0),
            "," => {
                if let Err(e) = config::open_in_editor() {
                    self.show_error(format!("No se pudo abrir la configuración: {e}"));
                }
            },
            n => if let Ok(n @ 1..=9) = n.parse::<usize>() { self.select_tab(n - 1) },
        }
        true
    }

    fn key(&mut self, key: &Key, text: Option<&str>, el: &ActiveEventLoop) {
        if self.assistant.is_some() {
            return self.panel_key(key, text, el);
        }
        if self.search.as_ref().is_some_and(|s| Some(s.target) != self.focus()) {
            self.search = None;
        }
        if self.search.is_some() {
            // Con la barra abierta nada se escribe en la shell.
            if !self.search_key(key, text) {
                self.shortcut(key, el);
            }
            return;
        }
        if self.shortcut(key, el) {
            return;
        }
        if self.selected.take().is_some() {
            self.redraw();
            if matches!(key, Key::Named(NamedKey::Escape)) {
                return;
            }
        }
        if self.suggest_key(key) {
            return;
        }
        let bytes = keys::encode(key, text, self.mods, self.mode(), self.cfg.option_as_alt);
        let writes = matches!(key, Key::Character(_) | Key::Named(NamedKey::Space | NamedKey::Backspace));
        if let (Some(b), Some(id)) = (bytes, self.focus())
            && let Some(p) = self.panes.get_mut(&id)
        {
            p.hint.stale = true;
            p.hint.typed = writes && !self.mods.control_key();
            p.input(b);
        }
    }

    /// Teclas de la barra de búsqueda. `false` si es un atajo general.
    fn search_key(&mut self, key: &Key, text: Option<&str>) -> bool {
        let (cmd, shift) = (self.mods.super_key(), self.mods.shift_key());
        if self.mods.control_key() || self.mods.alt_key() && matches!(key, Key::Named(_)) {
            return false;
        }
        let is = |c: &str| cmd && matches!(key, Key::Character(k) if k.to_lowercase() == c);
        let step = match key {
            Key::Named(NamedKey::Enter) => Some(!shift),
            Key::Named(NamedKey::ArrowUp) if !cmd => Some(true),
            Key::Named(NamedKey::ArrowDown) if !cmd => Some(false),
            _ if is("g") => Some(!shift),
            _ => None,
        };
        let pasted = if is("v") { self.clipboard_text() } else { None };
        let Some(s) = &mut self.search else { return false };
        if let Some(older) = step {
            if let Some(p) = self.panes.get(&s.target) {
                s.step(&mut p.term.lock(), older);
            }
            self.redraw();
            return true;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                self.search = None;
                self.redraw();
                return true;
            },
            Key::Named(NamedKey::Backspace) if cmd => s.text.clear(),
            Key::Named(NamedKey::Backspace) => {
                s.text.pop();
            },
            _ if is("f") => return true,
            _ if pasted.is_some() => {
                let line = pasted.as_deref().and_then(|p| p.lines().next()).unwrap_or_default();
                s.text.extend(line.chars().filter(|c| !c.is_control()));
            },
            _ if cmd => return false,
            _ => match text.filter(|t| !t.chars().any(char::is_control)) {
                Some(t) => s.text.push_str(t),
                None => return true,
            },
        }
        self.search_changed();
        true
    }

    fn search_changed(&mut self) {
        if let Some(s) = &mut self.search
            && let Some(p) = self.panes.get(&s.target)
        {
            s.update(&mut p.term.lock());
        }
        self.redraw();
    }

    fn ime(&mut self, ime: Ime) {
        match ime {
            Ime::Preedit(text, _) => self.preedit = text,
            Ime::Commit(text) => {
                self.preedit.clear();
                match &mut self.assistant {
                    Some(Assistant { panel: Panel::Input(input), .. }) => input.push_str(&text),
                    Some(_) => {},
                    None if self.search.is_some() => {
                        if let Some(s) = &mut self.search {
                            s.text.push_str(&text);
                        }
                        self.search_changed();
                    },
                    None => {
                        if let Some(id) = self.focus() {
                            self.type_in(id, text.into_bytes());
                        }
                    },
                }
            },
            Ime::Enabled | Ime::Disabled => self.preedit.clear(),
        }
        self.redraw();
    }

    // --- Ratón --------------------------------------------------------------

    fn pane_under_mouse(&self) -> Option<PaneId> {
        let tab = self.tabs.get(self.current)?;
        let (x, y) = (self.mouse.x, self.mouse.y);
        self.slots(tab).into_iter().find(|(_, r)| r.contains(x, y)).map(|(id, _)| id)
    }

    fn button_under_mouse(&self) -> Option<(BlockId, Action)> {
        // Los botones quedan tapados si el asistente está abierto.
        let buttons = self.drawn.buttons.iter().filter(|_| self.assistant.is_none());
        let (x, y) = (self.mouse.x, self.mouse.y);
        buttons.into_iter().find(|b| b.2.contains(x, y)).map(|b| (b.0, b.1))
    }

    /// Opción de la lista bajo el ratón; `None` dentro si es el borde.
    fn option_under_mouse(&self) -> Option<Option<usize>> {
        let (x, y) = (self.mouse.x, self.mouse.y);
        let inside = self.assistant.is_none() && self.drawn.list.contains(x, y);
        inside.then(|| self.drawn.options.iter().find(|o| o.1.contains(x, y)).map(|o| o.0))
    }

    /// Botones del bloque bajo el ratón y forma del cursor.
    fn update_hover(&mut self) {
        let (x, y) = (self.mouse.x, self.mouse.y);
        let hover = self.drawn.rects.iter().find(|(_, r)| r.contains(x, y)).map(|(id, _)| *id);
        if hover != self.drawn.hover {
            self.drawn.hover = hover;
            self.redraw();
        }
        let icon = if y < self.area().y {
            CursorIcon::Default
        } else if self.option_under_mouse().is_some() || self.button_under_mouse().is_some() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Text
        };
        if icon != self.icon
            && let Some(w) = &self.window
        {
            w.set_cursor(icon);
            self.icon = icon;
        }
    }

    fn report_mouse(&self, id: PaneId, button: u8, pressed: bool) {
        let Some(p) = self.panes.get(&id) else { return };
        let (cell, _) = p.cell_at(self.mouse.x, self.mouse.y);
        let mode = *p.term.lock().mode();
        let b = button
            + 4 * self.mods.shift_key() as u8
            + 8 * self.mods.alt_key() as u8
            + 16 * self.mods.control_key() as u8;
        p.send(mouse_sequence(b, cell.column.0, cell.line, pressed, mode));
    }

    fn mouse_down(&mut self, button: MouseButton) {
        let (x, y) = (self.mouse.x, self.mouse.y);
        if y < self.area().y {
            if button != MouseButton::Left {
                return;
            }
            if let Some(i) = self.tab_rects.iter().position(|r| r.contains(x, y)) {
                self.select_tab(i);
            } else if self.new_button.contains(x, y) {
                self.new_tab();
            } else if self.ai_button.contains(x, y) {
                self.open_panel(Panel::Input(String::new()));
            } else if let Some(w) = &self.window {
                let _ = w.drag_window();
            }
            return;
        }
        if let Some(option) = self.option_under_mouse() {
            let Some(id) = self.focus().filter(|_| button == MouseButton::Left) else { return };
            let hint = self.panes.get(&id).map(|p| &p.hint).filter(|h| !h.stale);
            if let Some(item) = hint.and_then(|h| h.items.get(option?).cloned()) {
                self.insert(id, &item);
            }
            return;
        }
        let Some(id) = self.pane_under_mouse() else { return };
        if self.focus() != Some(id) {
            self.tabs[self.current].focus = id;
            self.redraw();
        }
        if button == MouseButton::Left {
            if let Some((block, action)) = self.button_under_mouse() {
                match action {
                    Action::Copy => self.copy_block(block),
                    Action::Explain => {
                        self.explain_block(block);
                    },
                }
                return;
            }
            self.selected = None;
        }
        let p = &self.panes[&id];
        let code = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            _ => return,
        };
        let mode = *p.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !self.mods.shift_key() && !self.mods.super_key()
        {
            self.mouse.drag = Some((id, true, code));
            self.mouse.last_cell = Some(p.cell_at(x, y).0);
            return self.report_mouse(id, code, true);
        }
        if button != MouseButton::Left {
            return;
        }
        if self.mods.super_key() {
            if let Some(url) = link_at(p, x, y) {
                let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
            }
            return;
        }

        let (cell, _) = p.cell_at(x, y);
        let count = match self.mouse.click {
            Some((t, c, n)) if c == cell && t.elapsed() < Duration::from_millis(400) => n % 3 + 1,
            _ => 1,
        };
        self.mouse.click = Some((Instant::now(), cell, count));
        self.mouse.drag = Some((id, false, 0));
        let (point, side) = p.grid_point(x, y);
        let mut term = p.term.lock();
        match &mut term.selection {
            Some(sel) if self.mods.shift_key() => sel.update(point, side),
            sel => {
                let ty = match count {
                    1 => SelectionType::Simple,
                    2 => SelectionType::Semantic,
                    _ => SelectionType::Lines,
                };
                *sel = Some(Selection::new(ty, point, side));
            },
        }
        drop(term);
        self.redraw();
    }

    fn mouse_up(&mut self) {
        match self.mouse.drag.take() {
            Some((id, true, code)) => self.report_mouse(id, code, false),
            Some((id, false, _)) => {
                if let Some(p) = self.panes.get(&id) {
                    let mut term = p.term.lock();
                    if term.selection.as_ref().is_some_and(Selection::is_empty) {
                        term.selection = None;
                    }
                }
                self.redraw();
            },
            None => {},
        }
    }

    fn mouse_moved(&mut self, x: f32, y: f32) {
        (self.mouse.x, self.mouse.y) = (x, y);
        match self.mouse.drag {
            Some((id, false, _)) => {
                let Some(p) = self.panes.get(&id) else { return };
                if y < p.rect.y {
                    p.term.lock().scroll_display(Scroll::Delta(1));
                } else if y > p.rect.y + p.rect.h {
                    p.term.lock().scroll_display(Scroll::Delta(-1));
                }
                let (point, side) = p.grid_point(x, y);
                if let Some(sel) = &mut p.term.lock().selection {
                    sel.update(point, side);
                }
                self.redraw();
            },
            drag => {
                let over = drag.map(|(id, ..)| id).or_else(|| self.pane_under_mouse());
                let Some((id, p)) = over.and_then(|id| Some((id, self.panes.get(&id)?))) else {
                    return;
                };
                let mode = *p.term.lock().mode();
                let wanted = mode.contains(TermMode::MOUSE_MOTION)
                    || (drag.is_some() && mode.contains(TermMode::MOUSE_DRAG));
                let cell = p.cell_at(x, y).0;
                if wanted && self.mouse.last_cell != Some(cell) {
                    self.mouse.last_cell = Some(cell);
                    self.report_mouse(id, 32 + drag.map_or(3, |(_, _, code)| code), true);
                }
            },
        }
    }

    fn wheel(&mut self, delta: MouseScrollDelta) {
        let Some(id) = self.pane_under_mouse() else { return };
        let cell_h = self.cell().1;
        let Some(p) = self.panes.get_mut(&id) else { return };
        p.scroll_acc += match delta {
            MouseScrollDelta::LineDelta(_, y) => y * 3.0,
            MouseScrollDelta::PixelDelta(d) => d.y as f32 / cell_h,
        };
        let lines = p.scroll_acc.trunc() as i32;
        if lines == 0 {
            return;
        }
        p.scroll_acc -= lines as f32;
        let mode = *p.term.lock().mode();
        let times = lines.unsigned_abs() as usize;
        if mode.intersects(TermMode::MOUSE_MODE) && !self.mods.shift_key() {
            for _ in 0..times {
                self.report_mouse(id, if lines > 0 { 64 } else { 65 }, true);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let seq: &[u8] = if lines > 0 { b"\x1bOA" } else { b"\x1bOB" };
            p.send(seq.repeat(times));
        } else {
            p.term.lock().scroll_display(Scroll::Delta(lines));
            self.redraw();
        }
    }

    // --- Eventos de la terminal ---------------------------------------------

    fn term_event(&mut self, id: PaneId, event: Event, el: &ActiveEventLoop) {
        let visible = self.tabs.get(self.current).is_some_and(|t| t.root.contains(id));
        let Some(p) = self.panes.get_mut(&id) else { return };
        match event {
            Event::Wakeup if visible => {
                let next = self.last_draw + OUTPUT_FRAME;
                if next <= Instant::now() {
                    self.redraw();
                } else {
                    self.drawn.tick = Some(self.drawn.tick.map_or(next, |t| t.min(next)));
                }
            },
            // Un panel oculto no avisa más hasta que se vuelva a dibujar.
            Event::Wakeup => {},
            Event::Title(t) => {
                p.title = macos::compose(&t);
                self.redraw();
            },
            Event::ResetTitle => {
                p.title.clear();
                self.redraw();
            },
            Event::PtyWrite(text) => p.send(text.into_bytes()),
            Event::ColorRequest(i, format) => {
                let set = p.term.lock().colors()[i];
                let color = set.unwrap_or_else(|| view::palette(&self.cfg.theme, i));
                p.send(format(color).into_bytes());
            },
            Event::TextAreaSizeRequest(format) => p.send(format(p.window_size()).into_bytes()),
            Event::ClipboardStore(_, text) => self.copy(text),
            Event::Bell if !self.active => {
                if let Some(w) = &self.window {
                    w.request_user_attention(Some(UserAttentionType::Informational));
                }
            },
            Event::Exit | Event::ChildExit(_) => self.close_pane(id, el),
            _ => {},
        }
    }

    // --- Dibujado -----------------------------------------------------------

    fn draw(&mut self) {
        if self.occluded {
            return;
        }
        let Some(mut r) = self.renderer.take() else { return };
        self.last_draw = Instant::now();
        self.compose(&mut r);
        if let Some(w) = &self.window {
            macos::center_buttons(w, BAR);
        }
        if r.take_overflow() {
            self.compose(&mut r);
        }
        r.present(self.cfg.theme.background.0, self.cfg.opacity);
        self.renderer = Some(r);
    }

    fn compose(&mut self, r: &mut Renderer) {
        let scale = self.scale();
        r.begin();
        let mut drawn = Drawn { tick: self.draw_bar(r, scale), ..Default::default() };
        let Some(tab) = self.tabs.get(self.current) else { return };

        let bar = (BAR * scale).round();
        let (w, h) = r.size();
        let area = Rect { x: 0.0, y: bar, w, h: (h - bar).max(1.0) };
        let mut slots = vec![];
        tab.root.rects(area, scale.round(), &mut slots);
        let theme = &self.cfg.theme;
        if slots.len() > 1 {
            // El color asoma por los huecos entre paneles.
            r.rect(area, view::hairline(theme), 1.0, 0.0);
        }
        for (id, slot) in &slots {
            let Some(p) = self.panes.get(id) else { continue };
            if slots.len() > 1 {
                r.rect(*slot, theme.background.0, 1.0, 0.0);
            }
            p.begin_frame();
            let focused = tab.focus == *id;
            let search = self.search.as_mut().filter(|s| focused && s.target == *id);
            let searching = search.is_some();
            let matches = search.map(|s| s.visible(&p.term.lock())).unwrap_or_default();
            let typing = focused && self.assistant.is_none() && !searching;
            let preedit = if typing { self.preedit.as_str() } else { "" };
            let hint = Some(&p.hint).filter(|h| typing && preedit.is_empty() && self.cfg.suggestions && h.line.is_some());
            let views = self.block_views(*id, *slot, r.cell.h, &mut drawn.tick);
            view::blocks(r, &views, theme, scale);
            view::pane(r, p, &PaneStyle { theme, focused, active: self.active, preedit, cursor: self.cfg.cursor, matches: &matches });
            for v in &views {
                let block = (*id, v.id);
                if v.rect.contains(self.mouse.x, self.mouse.y) {
                    drawn.hover = Some(block);
                }
                drawn.rects.push((block, v.rect));
                let buttons = view::block_tools(r, v, p.rect, theme, scale);
                drawn.buttons.extend(buttons.into_iter().map(|(a, rect)| (block, a, rect)));
            }
            if !focused {
                r.rect(*slot, theme.background.0, 0.3, 0.0);
            }
            if let Some(h) = hint {
                (drawn.list, drawn.options) = view::suggestions(r, p, *slot, h, theme, scale);
            }
            if let Some(s) = self.search.as_ref().filter(|_| searching) {
                let preedit = if self.assistant.is_none() { self.preedit.as_str() } else { "" };
                view::search_bar(r, p.rect, s, preedit, theme, scale);
            }
        }
        if let Some(a) = &self.assistant {
            view::panel(r, &a.panel, &self.preedit, theme, scale);
        }
        self.drawn = drawn;
    }

    /// Devuelve cuándo hay que volver a comprobar los títulos, si hace falta.
    fn draw_bar(&mut self, r: &mut Renderer, scale: f32) -> Option<Instant> {
        let theme = &self.cfg.theme;
        let (fg, bg) = (theme.foreground.0, theme.background.0);
        let dim = view::secondary(theme);
        let (win_w, _) = r.size();
        let bar = (BAR * scale).round();
        let mid = bar / 2.0;
        let line = (scale * 0.5).round().max(1.0);
        r.rect(Rect { x: 0.0, y: 0.0, w: win_w, h: bar }, view::mix(bg, fg, 0.025), 1.0, 0.0);
        r.rect(Rect { x: 0.0, y: bar - line, w: win_w, h: line }, view::hairline(theme), 1.0, 0.0);

        let fullscreen = self.window.as_ref().is_some_and(|w| w.fullscreen().is_some());
        let left = if fullscreen { 12.0 } else { TRAFFIC_LIGHTS } * scale;
        let text_y = (mid - r.line_height(Face::Ui) / 2.0).round();

        let (ask, key, gap) = ("Preguntar", "⌘I", 7.0 * scale);
        let key_w = r.measure(key, Face::Small) + 10.0 * scale;
        let right = (win_w - 14.0 * scale - key_w - gap - r.measure(ask, Face::Ui)).round();
        let used = r.label(ask, Face::Ui, right, text_y, f32::MAX, dim);
        view::keycap(r, key, right + used + gap, mid, theme, scale);
        self.ai_button = Rect { x: right - 8.0 * scale, y: 0.0, w: win_w - right, h: bar };

        // Cada pestaña mide lo que su título; si no caben, se reparten el sitio.
        let (pad, gap) = (12.0 * scale, 4.0 * scale);
        let new_w = 28.0 * scale;
        let room = (right - 16.0 * scale - new_w - left).max(1.0);
        let n = self.tabs.len().max(1) as f32;
        let share = (room / n - gap).max(1.0);
        let mut refresh = None;
        let titles: Vec<_> = self
            .tabs
            .iter()
            .map(|t| {
                let Some(p) = self.panes.get(&t.focus) else { return String::new() };
                if !p.title.trim().is_empty() {
                    return p.title.trim().to_string();
                }
                let (name, again) = p.folder();
                refresh = refresh.into_iter().chain(again).min();
                name
            })
            .collect();
        let natural: Vec<_> = titles
            .iter()
            .map(|t| (r.measure(t, Face::Medium) + pad * 2.0).clamp(44.0 * scale, 220.0 * scale))
            .collect();
        let crowded = natural.iter().sum::<f32>() + gap * n > room;
        self.tab_rects.clear();
        let mut x = left;
        for (i, title) in titles.iter().enumerate() {
            let w = if crowded { natural[i].min(share) } else { natural[i] }.round();
            let h = (27.0 * scale).round();
            let rect = Rect { x: x.round(), y: (mid - h / 2.0).round(), w, h };
            self.tab_rects.push(rect);
            let current = i == self.current;
            if current {
                let edge = Rect { x: rect.x - line, y: rect.y - line, w: w + line * 2.0, h: h + line * 2.0 };
                r.rect(edge, view::mix(bg, fg, 0.14), 1.0, 7.0 * scale + line);
                let fill = if view::is_dark(theme) { view::mix(bg, fg, 0.08) } else { bg };
                r.rect(rect, fill, 1.0, 7.0 * scale);
            }
            let (face, color) = if current { (Face::Medium, fg) } else { (Face::Ui, dim) };
            let text_w = r.measure(title, face).min(w - pad);
            r.label(title, face, rect.x + ((w - text_w) / 2.0).round(), text_y, w - pad, color);
            x += w + gap;
        }
        let (cx, arm, t) = ((x + new_w / 2.0).round(), (5.0 * scale).round(), (1.2 * scale).round());
        let cy = (mid - t / 2.0).round();
        r.rect(Rect { x: cx - arm, y: cy, w: arm * 2.0, h: t }, dim, 1.0, 0.0);
        r.rect(Rect { x: cx - (t / 2.0).round(), y: cy + (t / 2.0).round() - arm, w: t, h: arm * 2.0 }, dim, 1.0, 0.0);
        self.new_button = Rect { x, y: 0.0, w: new_w, h: bar };
        refresh
    }

    fn create_window(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        let loaded = config::load();
        self.cfg_time = config::modified();
        let config_error = loaded.as_ref().err().cloned();
        self.cfg = loaded.unwrap_or_default();
        procs::set_confirm(self.cfg.confirm_close);

        let attributes = Window::default_attributes()
            .with_title("Brasa")
            .with_inner_size(LogicalSize::new(960.0, 620.0))
            .with_min_inner_size(LogicalSize::new(320.0, 200.0))
            .with_theme(window_theme(self.cfg.appearance))
            .with_transparent(self.cfg.opacity < 1.0)
            .with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true);
        let window = Arc::new(el.create_window(attributes).map_err(|e| e.to_string())?);
        window.set_ime_allowed(true);
        self.system_dark = window.theme() == Some(SystemTheme::Dark);
        self.window = Some(window.clone());
        self.apply_theme();
        self.apply_option_key();

        let opaque = self.cfg.opacity >= 1.0;
        let mut font_error = None;
        let renderer = Renderer::new(window.clone(), &self.cfg.font, self.cfg.font_size, self.cfg.line_height, opaque).or_else(|e| {
            font_error = Some(e);
            Renderer::new(window, "Menlo", self.cfg.font_size, self.cfg.line_height, opaque)
        })?;
        self.renderer = Some(renderer);
        self.new_tab();
        if let Some(e) = config_error.or(font_error) {
            self.show_error(format!("Uso la configuración por defecto. {e}"));
        }
        Ok(())
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none()
            && let Err(e) = self.create_window(el) {
                eprintln!("brasa: {e}");
                el.exit();
            }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            // Se vuelven a calcular al dibujar; así no se repite el aviso.
            self.drawn.tick = None;
            self.copied = self.copied.filter(|c| c.1.elapsed() < COPIED);
            self.redraw();
        }
    }

    /// Solo hay temporizador si algo en pantalla cambia con el tiempo.
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let loading =
            matches!(&self.assistant, Some(Assistant { panel: Panel::Loading { .. }, .. }));
        let loading = loading.then(|| Instant::now() + Duration::from_millis(120));
        let copied = self.copied.map(|c| c.1 + COPIED);
        let next = [loading, copied, self.drawn.tick].into_iter().flatten().min();
        el.set_control_flow(match next {
            Some(at) if !self.occluded => ControlFlow::WaitUntil(at),
            _ => ControlFlow::Wait,
        });
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Term(id, event) => self.term_event(id, event, el),
            UserEvent::Ai(generation, reply) => self.ai_reply(generation, reply),
            UserEvent::Quit => self.request_close(None, el),
            UserEvent::Shell(id, event) => self.shell_event(id, event),
            UserEvent::History(saved) => self.memory.history.set_saved(saved),
            UserEvent::Listing(dir, list) => {
                self.memory.listings.insert(dir, (Instant::now(), Some(list)));
                if let Some(id) = self.focus() {
                    self.suggest(id);
                }
            },
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.request_close(None, el),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Resized(PhysicalSize { width, height }) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(width, height);
                }
                self.relayout();
            },
            WindowEvent::ScaleFactorChanged { .. } => self.apply_font(),
            WindowEvent::ThemeChanged(t) => {
                self.system_dark = t == SystemTheme::Dark;
                self.apply_theme();
            },
            WindowEvent::Occluded(hidden) => {
                self.occluded = hidden;
                if let Some(r) = &mut self.renderer {
                    r.invalidate();
                }
                self.redraw();
            },
            WindowEvent::Focused(active) => {
                self.active = active;
                if active {
                    self.reload_config();
                }
                if self.mode().contains(TermMode::FOCUS_IN_OUT)
                    && let Some(p) = self.focused() {
                        p.send(if active { &b"\x1b[I"[..] } else { &b"\x1b[O"[..] });
                    }
                self.redraw();
            },
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. }
                if event.state == ElementState::Pressed =>
            {
                self.key(&event.logical_key, event.text.as_deref(), el);
            },
            WindowEvent::Ime(ime) => self.ime(ime),
            WindowEvent::CursorMoved { position: PhysicalPosition { x, y }, .. } => {
                self.mouse_moved(x as f32, y as f32);
                self.update_hover();
            },
            WindowEvent::CursorLeft { .. } if self.mouse.drag.is_none() => {
                (self.mouse.x, self.mouse.y) = (-1.0, -1.0);
                self.update_hover();
            },
            WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => {
                self.mouse_down(button);
            },
            WindowEvent::MouseInput { state: ElementState::Released, .. } => self.mouse_up(),
            WindowEvent::MouseWheel { delta, .. } => self.wheel(delta),
            _ => {},
        }
    }
}

/// Si es muy largo conserva la primera línea, que suele ser el comando, y el
/// final, donde suele estar el error.
fn shorten(text: &str) -> String {
    let extra = text.chars().count().saturating_sub(MAX_EXPLAIN);
    if extra == 0 {
        return text.into();
    }
    let first: String = text.lines().next().unwrap_or_default().chars().take(500).collect();
    let tail: String = text.chars().skip(extra).collect();
    format!("{first}\n[…]\n{tail}")
}

/// `None` deja que la ventana siga al sistema.
fn window_theme(a: Appearance) -> Option<SystemTheme> {
    match a {
        Appearance::Auto => None,
        Appearance::Light => Some(SystemTheme::Light),
        Appearance::Dark => Some(SystemTheme::Dark),
    }
}

fn mouse_sequence(b: u8, col: usize, line: usize, pressed: bool, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if pressed { 'M' } else { 'm' };
        return format!("\x1b[<{b};{};{}{end}", col + 1, line + 1).into_bytes();
    }
    // El formato antiguo no puede expresar posiciones más allá de 223.
    if col > 222 || line > 222 {
        return vec![];
    }
    let b = if pressed { b } else { b | 3 };
    vec![0x1b, b'[', b'M', 32 + b, 33 + col as u8, 33 + line as u8]
}

/// Enlace http(s) bajo el ratón, explícito (OSC 8) o escrito en la línea.
fn link_at(p: &Pane, x: f32, y: f32) -> Option<String> {
    let (point, _) = p.grid_point(x, y);
    let term = p.term.lock();
    let grid = term.grid();
    let web = |u: &str| u.starts_with("https://") || u.starts_with("http://");
    if let Some(h) = grid[point].hyperlink() {
        return Some(h.uri().to_string()).filter(|u| web(u));
    }
    debug_assert!(point_to_viewport(grid.display_offset(), point).is_some());
    let row = &grid[Line(point.line.0)];
    let chars: Vec<char> = (0..p.size.cols)
        .map(|c| &row[Column(c)])
        .map(|c| if c.flags.contains(Flags::WIDE_CHAR_SPACER) { ' ' } else { c.c })
        .collect();
    url_in(&chars, point.column.0)
}

fn url_in(chars: &[char], col: usize) -> Option<String> {
    let stop = |c: char| c.is_whitespace() || c.is_control() || "\"'<>`{}|│".contains(c);
    if stop(*chars.get(col)?) {
        return None;
    }
    let start = chars[..col].iter().rposition(|c| stop(*c)).map_or(0, |i| i + 1);
    let end = chars[col..].iter().position(|c| stop(*c)).map_or(chars.len(), |i| col + i);
    let word: String = chars[start..end].iter().collect();
    let at = word.find("https://").or_else(|| word.find("http://"))?;
    let mut url = word[at..].trim_end_matches(['.', ',', ';', ':', '!', '?']);
    if !url.contains('(') {
        url = url.trim_end_matches(')');
    }
    Some(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_urls() {
        let c: Vec<char> = "ver (https://a.mx/x?y=1). fin".chars().collect();
        assert_eq!(url_in(&c, 10).as_deref(), Some("https://a.mx/x?y=1"));
        assert_eq!(url_in(&c, 1), None);
        assert_eq!(url_in(&c, 3), None);
    }

    #[test]
    fn long_text_keeps_command_and_ending() {
        assert_eq!(shorten("❯ ls"), "❯ ls");
        let s = shorten(&format!("❯ make\n{}\nerror", "ñ".repeat(MAX_EXPLAIN)));
        assert!(s.starts_with("❯ make\n[…]\n") && s.ends_with("error"));
    }

    #[test]
    fn mouse_formats() {
        assert_eq!(mouse_sequence(0, 4, 2, true, TermMode::SGR_MOUSE), b"\x1b[<0;5;3M");
        assert_eq!(mouse_sequence(0, 4, 2, false, TermMode::SGR_MOUSE), b"\x1b[<0;5;3m");
        assert_eq!(mouse_sequence(0, 0, 0, true, TermMode::NONE), b"\x1b[M !!");
        assert!(mouse_sequence(0, 300, 0, true, TermMode::NONE).is_empty());
    }
}
