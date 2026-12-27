//! Detecta programas en ejecución y evita que macOS cierre la app sin avisar.

use std::os::fd::RawFd;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use objc2::ffi::class_addMethod;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};
use winit::event_loop::EventLoopProxy;

use crate::app::UserEvent;
use crate::layout::PaneId;

/// Lo necesario para saber qué corre en un panel.
#[derive(Clone, Copy)]
pub struct Session {
    pub id: PaneId,
    pub master: RawFd,
    /// Proceso lanzado por el panel.
    pub child: i32,
    /// El proceso lanzado es `login`, y la shell es hija suya.
    pub login: bool,
}

static SESSIONS: Mutex<Vec<Session>> = Mutex::new(Vec::new());
static CONFIRM: AtomicBool = AtomicBool::new(true);
static PROXY: OnceLock<EventLoopProxy<UserEvent>> = OnceLock::new();

pub fn register(s: Session) {
    SESSIONS.lock().unwrap().push(s);
}

/// Hay que llamarla antes de cerrar el descriptor del panel.
pub fn unregister(id: PaneId) {
    SESSIONS.lock().unwrap().retain(|s| s.id != id);
}

pub fn set_confirm(on: bool) {
    CONFIRM.store(on, Ordering::Relaxed);
}

/// Programas en primer plano que se perderían al cerrar un panel, o todos.
pub fn running(id: Option<PaneId>) -> Vec<String> {
    if !CONFIRM.load(Ordering::Relaxed) {
        return vec![];
    }
    let sessions = SESSIONS.lock().unwrap().clone();
    sessions
        .into_iter()
        .filter(|s| id.is_none_or(|id| s.id == id))
        .filter_map(foreground)
        .map(name)
        .collect()
}

/// Proceso en primer plano, o `None` si es la propia shell esperando órdenes.
fn foreground(s: Session) -> Option<i32> {
    // SAFETY: el descriptor pertenece a un panel registrado y por tanto abierto.
    let pid = unsafe { libc::tcgetpgrp(s.master) };
    let idle = pid <= 0 || pid == s.child || (s.login && parent(pid) == Some(s.child));
    (!idle).then_some(pid)
}

fn parent(pid: i32) -> Option<i32> {
    let len = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: estructura C simple; solo se usa si el kernel la rellenó entera.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let got = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), len);
        (got == len).then_some(info.pbi_ppid as i32)
    }
}

fn name(pid: i32) -> String {
    let out = Command::new("/bin/ps").args(["-o", "comm=", "-p", &pid.to_string()]).output();
    let path = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    match path.rsplit('/').next() {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => "un proceso".into(),
    }
}

/// ⌘Q, el menú, el Dock y el cierre de sesión pasan por
/// `applicationShouldTerminate:`, que winit no implementa. Se añade aquí.
pub fn guard_quit(proxy: EventLoopProxy<UserEvent>) {
    extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: *mut AnyObject) -> usize {
        const CANCEL: usize = 0;
        const NOW: usize = 1;
        if running(None).is_empty() {
            return NOW;
        }
        match PROXY.get().map(|p| p.send_event(UserEvent::Quit)) {
            Some(Ok(())) => CANCEL,
            _ => NOW,
        }
    }

    let _ = PROXY.set(proxy);
    let Some(delegate) = AnyClass::get(c"WinitApplicationDelegate") else { return };
    // SAFETY: la firma coincide con la declarada ("Q@:@": NSUInteger, self,
    // _cmd, objeto) y se ejecuta en el hilo principal antes de arrancar la app.
    // Se reasigna el mismo delegado para que AppKit vea el método nuevo.
    unsafe {
        let imp: Imp = std::mem::transmute::<
            extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> usize,
            Imp,
        >(should_terminate);
        let class = std::ptr::from_ref(delegate).cast_mut();
        class_addMethod(class, sel!(applicationShouldTerminate:), imp, c"Q@:@".as_ptr());
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let current: *mut AnyObject = msg_send![app, delegate];
        let _: () = msg_send![app, setDelegate: current];
    }
}
