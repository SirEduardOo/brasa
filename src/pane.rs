//! Un panel: la shell, su PTY y el estado de la terminal.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config as TermConfig, Term, viewport_to_point};
use alacritty_terminal::tty::{self, Options, Shell};
use winit::event_loop::EventLoopProxy;

use crate::app::UserEvent;
use crate::blocks::{Anchor, Log};
use crate::config::Config;
use crate::layout::{PaneId, Rect};
use crate::macos;
use crate::procs::{self, Session};
use crate::suggest::Hint;

#[derive(Clone)]
pub struct Listener {
    id: PaneId,
    proxy: EventLoopProxy<UserEvent>,
    /// Evita inundar la interfaz: un solo aviso de contenido por fotograma.
    pending: Arc<AtomicBool>,
    log: Arc<Mutex<Log>>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        if matches!(event, Event::Wakeup) && self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Event::ClipboardStore(_, text) = &event {
            let mut log = lock(&self.log);
            if let Some(shell) = log.shell(text) {
                let _ = self.proxy.send_event(UserEvent::Shell(self.id, shell));
                return;
            }
            if log.notice(text) {
                return;
            }
        }
        let _ = self.proxy.send_event(UserEvent::Term(self.id, event));
    }
}

fn lock(log: &Mutex<Log>) -> MutexGuard<'_, Log> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Size {
    pub cols: usize,
    pub lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Pane {
    id: PaneId,
    pub term: Arc<FairMutex<Term<Listener>>>,
    pub title: String,
    pub rect: Rect,
    pub size: Size,
    pub scroll_acc: f32,
    cell: (f32, f32),
    pending: Arc<AtomicBool>,
    tx: EventLoopSender,
    master: File,
    log: Arc<Mutex<Log>>,
    /// Último resultado de `blocks::visible`.
    pub anchor: Cell<Option<Anchor>>,
    folder: RefCell<Option<(Instant, String)>>,
    pub hint: Hint,
}

/// Cada cuánto se vuelve a preguntar al sistema por la carpeta actual.
const FOLDER_AGE: Duration = Duration::from_millis(300);

/// Variables para que zsh cargue el prompt de Brasa (ver `assets/zshenv.zsh`).
fn zsh_env(shell: Option<&str>, key: &str) -> HashMap<String, String> {
    let default = std::env::var("SHELL").unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    let dir = PathBuf::from(home).join("Library/Application Support/Brasa/zsh");
    let write = || {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(".zshenv"), include_str!("../assets/zshenv.zsh"))
    };
    if !shell.unwrap_or(&default).ends_with("/zsh") || write().is_err() {
        return HashMap::new();
    }
    let previous = std::env::var("ZDOTDIR").unwrap_or_default();
    HashMap::from([
        ("ZDOTDIR".into(), dir.to_string_lossy().into_owned()),
        ("BRASA_ZDOTDIR".into(), previous),
        ("BRASA_CLAVE".into(), key.into()),
    ])
}

fn folder_name(d: &Path) -> String {
    if std::env::var_os("HOME").is_some_and(|h| d.as_os_str() == h) {
        return "~".into();
    }
    d.file_name().map_or("/".into(), |n| macos::compose(&n.to_string_lossy()))
}

impl Pane {
    pub fn new(
        id: PaneId,
        cfg: &Config,
        cwd: Option<PathBuf>,
        size: Size,
        cell: (f32, f32),
        proxy: EventLoopProxy<UserEvent>,
    ) -> std::io::Result<Self> {
        let log = Log::new();
        let cwd = cwd.or_else(|| std::env::var_os("HOME").map(PathBuf::from));
        let folder = cwd.as_deref().map(|d| (Instant::now(), folder_name(d)));
        let options = Options {
            shell: cfg.shell.clone().map(|s| Shell::new(s, vec!["-l".into()])),
            working_directory: cwd,
            drain_on_exit: true,
            env: if cfg.prompt { zsh_env(cfg.shell.as_deref(), &log.key) } else { HashMap::new() },
        };
        let pty = tty::new(&options, window_size(size, cell), id)?;
        let master = pty.file().try_clone()?;
        let child = pty.child().id() as i32;
        let pending = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(log));
        let listener = Listener { id, proxy, pending: pending.clone(), log: log.clone() };
        let term_cfg = TermConfig { scrolling_history: cfg.scrollback, ..Default::default() };
        let term = Arc::new(FairMutex::new(Term::new(term_cfg, &size, listener.clone())));
        let io = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let tx = io.channel();
        // El hilo termina solo al recibir `Shutdown` o al salir la shell.
        drop(io.spawn());
        let login = cfg.shell.is_none();
        procs::register(Session { id, master: master.as_raw_fd(), child, login });
        Ok(Self {
            id,
            term,
            title: String::new(),
            rect: Rect::default(),
            size,
            scroll_acc: 0.0,
            cell,
            pending,
            tx,
            master,
            log,
            anchor: Cell::new(None),
            folder: RefCell::new(folder),
            hint: Hint::default(),
        })
    }

    /// Se llama antes de dibujar para volver a recibir avisos de contenido.
    pub fn begin_frame(&self) {
        self.pending.store(false, Ordering::Release);
    }

    /// Comandos lanzados. Si también hace falta `term`, se bloquea antes.
    pub fn log(&self) -> MutexGuard<'_, Log> {
        lock(&self.log)
    }

    pub fn send(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            let _ = self.tx.send(Msg::Input(bytes));
        }
    }

    /// Entrada del usuario: además vuelve al final y quita la selección.
    pub fn input(&self, bytes: Vec<u8>) {
        {
            let mut term = self.term.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        self.send(bytes);
    }

    pub fn resize(&mut self, size: Size, cell: (f32, f32)) {
        if size == self.size && cell == self.cell {
            return;
        }
        self.size = size;
        self.cell = cell;
        self.term.lock().resize(size);
        let _ = self.tx.send(Msg::Resize(window_size(size, cell)));
    }

    pub fn window_size(&self) -> WindowSize {
        window_size(self.size, self.cell)
    }

    /// Celda de pantalla (fila, columna) y mitad bajo un punto en píxeles.
    pub fn cell_at(&self, x: f32, y: f32) -> (Point<usize>, Side) {
        let fx = ((x - self.rect.x) / self.cell.0).max(0.0);
        let line = ((y - self.rect.y) / self.cell.1).max(0.0) as usize;
        let beyond = fx >= self.size.cols as f32;
        let side = if beyond || fx.fract() >= 0.5 { Side::Right } else { Side::Left };
        let col = (fx as usize).min(self.size.cols - 1);
        (Point::new(line.min(self.size.lines - 1), Column(col)), side)
    }

    pub fn grid_point(&self, x: f32, y: f32) -> (Point, Side) {
        let (p, side) = self.cell_at(x, y);
        (viewport_to_point(self.term.lock().grid().display_offset(), p), side)
    }

    /// Nombre de la carpeta actual y, si es un dato reciente pero no de ahora,
    /// cuándo conviene comprobarlo.
    pub fn folder(&self) -> (String, Option<Instant>) {
        let mut folder = self.folder.borrow_mut();
        if let Some((at, name)) = folder.as_ref().filter(|(at, _)| at.elapsed() < FOLDER_AGE) {
            return (name.clone(), Some(*at + FOLDER_AGE));
        }
        let cwd = self.cwd();
        let gone = cwd.is_none();
        let name = match cwd {
            Some(d) => folder_name(&d),
            // El programa acaba de empezar o de terminar: vale el nombre anterior.
            None => folder.take().map_or("Terminal".into(), |(_, name)| name),
        };
        let now = Instant::now();
        *folder = Some((now, String::clone(&name)));
        (name, gone.then_some(now + FOLDER_AGE))
    }

    /// Carpeta del proceso en primer plano, para abrir ahí los paneles nuevos.
    pub fn cwd(&self) -> Option<PathBuf> {
        use std::ffi::CStr;
        // SAFETY: `info` es una estructura C simple cuyo tamaño exacto se pasa
        // al kernel; solo se lee si este confirma haberla rellenado entera.
        unsafe {
            let pid = libc::tcgetpgrp(self.master.as_raw_fd());
            if pid <= 0 {
                return None;
            }
            let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
            let len = size_of::<libc::proc_vnodepathinfo>() as i32;
            let got = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&raw mut info).cast(),
                len,
            );
            if got != len {
                return None;
            }
            let path = CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast());
            Some(PathBuf::from(path.to_str().ok()?)).filter(|p| p.is_dir())
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        procs::unregister(self.id);
        let _ = self.tx.send(Msg::Shutdown);
    }
}

fn window_size(size: Size, cell: (f32, f32)) -> WindowSize {
    WindowSize {
        num_lines: size.lines as u16,
        num_cols: size.cols as u16,
        cell_width: cell.0 as u16,
        cell_height: cell.1 as u16,
    }
}
