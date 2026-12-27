//! Texto compuesto por macOS: letras que no tiene la fuente elegida (chino,
//! japonés, coreano…) y letras con marcas sueltas, como `e` seguida de `´`.
//!
//! Es más lento que el camino normal, pero cada resultado se guarda en el atlas.

use core_foundation::attributed_string::CFMutableAttributedString;
use core_foundation::base::{CFRange, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::CFString;
use core_graphics::base::{kCGBitmapByteOrder32Little, kCGImageAlphaPremultipliedFirst};
use core_graphics::color_space::CGColorSpace;
use core_graphics::context::CGContext;
use core_graphics::geometry::{CGPoint, CGRect, CGSize};
use core_text::font::{self, CTFont};
use core_text::font_descriptor::{SymbolicTraitAccessors, kCTFontColorGlyphsTrait};
use core_text::line::CTLine;
use core_text::string_attributes::{
    kCTFontAttributeName, kCTForegroundColorFromContextAttributeName,
};

pub struct Bitmap {
    /// Con color propio (cuatro bytes por punto) o solo la forma (uno).
    pub color: bool,
    pub width: u32,
    pub height: u32,
    /// Posición respecto al origen de la letra, sobre la línea base.
    pub left: i32,
    pub top: i32,
    pub pixels: Vec<u8>,
}

fn line(font: &CTFont, text: &str) -> CTLine {
    let mut string = CFMutableAttributedString::new();
    string.replace_str(&CFString::new(text), CFRange::init(0, 0));
    let all = CFRange::init(0, string.char_len());
    // SAFETY: son constantes de CoreText con el tipo de valor que esperan.
    unsafe {
        string.set_attribute(all, kCTFontAttributeName, font);
        let from_context = kCTForegroundColorFromContextAttributeName;
        string.set_attribute(all, from_context, &CFBoolean::true_value());
    }
    CTLine::new_with_attributed_string(string.as_concrete_TypeRef().cast())
}

pub fn width(font: &CTFont, text: &str) -> f64 {
    line(font, text).get_typographic_bounds().width
}

fn context(width: u32, height: u32) -> CGContext {
    CGContext::create_bitmap_context(
        None,
        width as usize,
        height as usize,
        8,
        width as usize * 4,
        &CGColorSpace::create_device_rgb(),
        kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little,
    )
}

pub fn draw(font: &CTFont, text: &str) -> Option<Bitmap> {
    let line = line(font, text);
    let color = line.glyph_runs().iter().any(|run| {
        let Some(attributes) = run.attributes() else { return false };
        // SAFETY: la clave es una constante de CoreText.
        let key = unsafe { CFString::wrap_under_get_rule(kCTFontAttributeName) };
        let used = attributes.find(&key).and_then(|f| f.downcast::<CTFont>());
        used.is_some_and(|f| f.symbolic_traits() & kCTFontColorGlyphsTrait != 0)
    });

    let bounds = line.get_image_bounds(&context(1, 1));
    if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
        return None;
    }
    // Un punto de margen para el suavizado de los bordes.
    let left = bounds.origin.x.floor() as i32 - 1;
    let bottom = bounds.origin.y.floor() as i32 - 1;
    let right = (bounds.origin.x + bounds.size.width).ceil() as i32 + 1;
    let top = (bounds.origin.y + bounds.size.height).ceil() as i32 + 1;
    let (width, height) = ((right - left) as u32, (top - bottom) as u32);
    if width > 512 || height > 512 {
        return None;
    }

    let mut target = context(width, height);
    if !color {
        target.set_rgb_fill_color(0.0, 0.0, 0.0, 1.0);
        let size = CGSize::new(f64::from(width), f64::from(height));
        target.fill_rect(CGRect::new(&CGPoint::new(0.0, 0.0), &size));
    }
    target.set_should_smooth_fonts(false);
    target.set_should_antialias(true);
    target.set_rgb_fill_color(1.0, 1.0, 1.0, 1.0);
    target.set_text_position(f64::from(-left), f64::from(-bottom));
    line.draw(&target);

    let bgra = target.data().as_chunks::<4>().0;
    let pixels = if color {
        bgra.iter().flat_map(|&[b, g, r, a]| [r, g, b, a]).collect()
    } else {
        bgra.iter().map(|p| p[1]).collect()
    };
    Some(Bitmap { color, width, height, left, top, pixels })
}

/// Fuente de una familia con el grosor y la inclinación pedidos.
pub fn font(family: &str, bold: bool, italic: bool, size: f64) -> Option<CTFont> {
    let all = core_text::font_collection::create_for_family(family)?.get_descriptors()?;
    let fonts: Vec<_> = all.iter().map(|d| font::new_from_descriptor(&d, size)).collect();
    let matches = |f: &&CTFont, b, i| {
        let traits = f.symbolic_traits();
        traits.is_bold() == b && traits.is_italic() == i
    };
    let exact = fonts.iter().find(|f| matches(f, bold, italic));
    exact.or_else(|| fonts.iter().find(|f| matches(f, false, false))).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono() -> CTFont {
        font(".AppleSystemUIFontMonospaced", false, false, 26.0).unwrap()
    }

    #[test]
    fn draws_letters_missing_from_the_font() {
        for text in ["日", "語", "中", "한", "ا"] {
            let b = draw(&mono(), text).unwrap();
            assert!(!b.color && b.pixels.iter().any(|&p| p > 200), "{text}");
            assert_eq!(b.pixels.len() as u32, b.width * b.height);
        }
        let emoji = draw(&mono(), "🔥").unwrap();
        assert!(emoji.color && emoji.pixels.len() as u32 == emoji.width * emoji.height * 4);
        assert!(draw(&mono(), " ").is_none());
    }

    #[test]
    fn loose_accents_match_the_composed_letter() {
        for (loose, composed) in [("e\u{301}", "é"), ("n\u{303}", "ñ"), ("u\u{308}", "ü")] {
            let (a, b) = (draw(&mono(), loose).unwrap(), draw(&mono(), composed).unwrap());
            assert_eq!((a.left, a.top, a.width, a.height), (b.left, b.top, b.width, b.height));
            assert_eq!(a.pixels, b.pixels, "{composed}");
        }
    }
}
