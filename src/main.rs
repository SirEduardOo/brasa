//! Brasa: una terminal pequeña para macOS.

mod ai;
mod app;
mod blocks;
mod config;
mod gpu;
mod keys;
mod layout;
mod macos;
mod pane;
mod procs;
mod render;
mod search;
mod shape;
mod suggest;
mod view;

use objc2_foundation::{NSUserDefaults, ns_string};
use winit::event_loop::EventLoop;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let defaults = NSUserDefaults::standardUserDefaults();
    // Sin esto macOS muestra el menú de acentos en vez de repetir la tecla.
    defaults.setBool_forKey(false, ns_string!("ApplePressAndHoldEnabled"));
    // Letra con su grosor real, sin el refuerzo que macOS le añade.
    defaults.setInteger_forKey(0, ns_string!("AppleFontSmoothing"));

    alacritty_terminal::tty::setup_env();
    // SAFETY: todavía no existe ningún otro hilo que lea el entorno.
    unsafe {
        std::env::set_var("TERM_PROGRAM", "Brasa");
        std::env::set_var("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        std::env::remove_var("TERM_SESSION_ID");
        // Una app abierta desde el Finder no tiene LANG, y sin él fallan los acentos.
        if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
            let system = defaults.stringForKey(ns_string!("AppleLocale")).map(|s| s.to_string());
            std::env::set_var("LANG", locale(system.as_deref()));
        }
    }

    let event_loop = EventLoop::with_user_event().build()?;
    procs::guard_quit(event_loop.create_proxy());
    let mut app = app::App::new(event_loop.create_proxy());
    event_loop.run_app(&mut app)?;
    Ok(())
}

fn locale(system: Option<&str>) -> String {
    system
        .map(|s| format!("{}.UTF-8", s.split('@').next().unwrap_or(s)))
        .filter(|l| std::path::Path::new("/usr/share/locale").join(l).exists())
        .unwrap_or_else(|| "en_US.UTF-8".into())
}
