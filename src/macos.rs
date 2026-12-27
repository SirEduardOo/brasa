//! Ajustes de la ventana que winit no ofrece.

use objc2::encode::{Encode, Encoding};
use objc2::msg_send;
use objc2::runtime::AnyObject;
use objc2_foundation::NSString;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Frame {
    origin: Point,
    size: Point,
}

// SAFETY: misma disposición en memoria que CGPoint, CGSize y CGRect.
unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: ver arriba.
unsafe impl Encode for Frame {
    const ENCODING: Encoding = Encoding::Struct(
        "CGRect",
        &[Point::ENCODING, Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING])],
    );
}

/// Une cada letra con su acento si vienen separados, como en algunos nombres
/// de archivo.
pub fn compose(text: &str) -> String {
    if text.is_ascii() {
        return text.into();
    }
    NSString::from_str(text).precomposedStringWithCanonicalMapping().to_string()
}

/// Lo contrario: cada acento detrás de su letra.
pub fn decompose(text: &str) -> String {
    NSString::from_str(text).decomposedStringWithCanonicalMapping().to_string()
}

/// Centra los botones de cerrar, minimizar y ampliar en una barra de `bar`
/// puntos. macOS los recoloca a menudo, así que se llama en cada dibujado.
pub fn center_buttons(window: &Window, bar: f32) {
    if window.fullscreen().is_some() {
        return;
    }
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    // SAFETY: la vista pertenece a una ventana viva y estamos en el hilo
    // principal; los tipos coinciden con los de AppKit.
    unsafe {
        let view: *mut AnyObject = h.ns_view.as_ptr().cast();
        let ns: *mut AnyObject = msg_send![view, window];
        if ns.is_null() {
            return;
        }
        // Cerrar, minimizar y ampliar, en ese orden.
        for (i, kind) in [0usize, 1, 2].into_iter().enumerate() {
            let button: *mut AnyObject = msg_send![ns, standardWindowButton: kind];
            if button.is_null() {
                return;
            }
            let parent: *mut AnyObject = msg_send![button, superview];
            if parent.is_null() {
                return;
            }
            let own: Frame = msg_send![button, frame];
            let outer: Frame = msg_send![parent, frame];
            let origin = Point {
                x: 14.0 + i as f64 * 22.0,
                y: (outer.size.y - (bar as f64 + own.size.y) / 2.0).round(),
            };
            if (own.origin.x, own.origin.y) != (origin.x, origin.y) {
                let _: () = msg_send![button, setFrameOrigin: origin];
            }
        }
    }
}
