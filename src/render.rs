//! Dibujado en GPU: una única lista de rectángulos y glifos en orden de pintado.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use alacritty_terminal::vte::ansi::Rgb;
use crossfont::{
    BitmapBuffer, Error as FontError, FontDesc, FontKey, GlyphKey, Rasterize, Rasterizer,
    Size as FontSize, Slant, Style, Weight,
};
use core_text::font::CTFont;
use winit::window::Window;

use crate::gpu::{self, ATLAS, Gpu, Inst};
use crate::layout::Rect;
use crate::shape;

#[derive(Clone, Copy)]
struct Glyph {
    left: f32,
    top: f32,
    size: [f32; 2],
    uv: [f32; 2],
    kind: u32,
}

/// Variante de fuente. Las cuatro primeras son las de la terminal; `Code` es la
/// misma letra en los paneles y el resto es la letra del sistema.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Face {
    Regular,
    Bold,
    Italic,
    BoldItalic,
    Code,
    Ui,
    Medium,
    Small,
}

const FACES: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub w: f32,
    pub h: f32,
    baseline: f32,
    pub line: f32,
    pub underline: f32,
    pub strikeout: f32,
}

struct Fonts {
    raster: Rasterizer,
    keys: [(FontKey, FontSize); FACES],
    metrics: [Metrics; FACES],
    /// Para medir el texto de interfaz, que no es de ancho fijo.
    ui: [CTFont; 3],
    scale: f32,
    advances: Table<f32>,
    family: String,
    /// Las mismas fuentes para `shape`; se cargan la primera vez que hacen falta.
    shaped: [Option<CTFont>; FACES],
}

/// Datos por carácter y variante. Los ASCII, casi todo lo que se dibuja, van en
/// una tabla directa; el resto, en un mapa.
struct Table<T> {
    ascii: Vec<Option<T>>,
    other: HashMap<u32, T, BuildHasherDefault<CharHasher>>,
}

impl<T: Copy> Table<T> {
    fn new() -> Self {
        Self { ascii: vec![None; 128 * FACES], other: HashMap::default() }
    }

    fn slot(ch: char, face: Face) -> u32 {
        ch as u32 * FACES as u32 + face as u32
    }

    #[inline]
    fn get(&self, ch: char, face: Face) -> Option<T> {
        let i = Self::slot(ch, face);
        match self.ascii.get(i as usize) {
            Some(v) => *v,
            None => self.other.get(&i).copied(),
        }
    }

    fn insert(&mut self, ch: char, face: Face, value: T) {
        let i = Self::slot(ch, face);
        match self.ascii.get_mut(i as usize) {
            Some(v) => *v = Some(value),
            None => {
                self.other.insert(i, value);
            },
        }
    }

    fn clear(&mut self) {
        self.ascii.fill(None);
        self.other.clear();
    }
}

/// Las claves son números pequeños y propios: basta con repartir sus bits.
#[derive(Default)]
struct CharHasher(u64);

impl Hasher for CharHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u32(b.into());
        }
    }
    fn write_u32(&mut self, n: u32) {
        self.0 = (self.0 ^ u64::from(n)).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(26);
    }
}

pub struct Renderer {
    gpu: Gpu,
    size: (u32, u32),
    /// Sitio libre en el atlas de máscaras y en el de color.
    shelves: [(u32, u32, u32); 2],
    overflowed: bool,
    glyphs: Table<Option<Glyph>>,
    /// Letras con marcas sueltas; la clave empieza por la variante.
    clusters: HashMap<String, Option<Glyph>>,
    key: String,
    fonts: Fonts,
    list: Vec<Inst>,
    /// Texto de un panel, que se añade tras sus fondos (ver `text_layer`).
    layer: Vec<Inst>,
    /// Último fotograma mostrado, para no repetirlo si nada cambió.
    shown: Vec<Inst>,
    shown_clear: [f64; 4],
    stale: bool,
    pub cell: Metrics,
}

impl Renderer {
    pub fn new(window: Arc<Window>, font: &str, pt: f32, leading: f32, opaque: bool) -> Result<Self, String> {
        let size = window.inner_size();
        let fonts = load_fonts(font, pt, leading, window.scale_factor() as f32)?;
        let cell = fonts.metrics[0];
        Ok(Self {
            gpu: Gpu::new(window, opaque)?,
            size: (size.width.max(1), size.height.max(1)),
            shelves: [(0, 0, 0); 2],
            overflowed: false,
            glyphs: Table::new(),
            clusters: HashMap::new(),
            key: String::new(),
            fonts,
            list: Vec::new(),
            layer: Vec::new(),
            shown: Vec::new(),
            shown_clear: [0.0; 4],
            stale: true,
            cell,
        })
    }

    pub fn set_font(&mut self, font: &str, pt: f32, leading: f32, scale: f32) -> Result<(), String> {
        self.fonts = load_fonts(font, pt, leading, scale)?;
        self.cell = self.fonts.metrics[0];
        self.clear_atlas();
        Ok(())
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w > 0 && h > 0 && (w, h) != self.size {
            self.size = (w, h);
            self.gpu.resize(w, h);
            self.stale = true;
        }
    }

    pub fn size(&self) -> (f32, f32) {
        (self.size.0 as f32, self.size.1 as f32)
    }

    /// Obliga a mostrar el próximo fotograma aunque sea igual al anterior.
    pub fn invalidate(&mut self) {
        self.stale = true;
    }

    /// Entre `text_layer` y `end_text_layer`, lo que se dibuja queda aparte y
    /// `under` pinta debajo. Así basta recorrer una vez las celdas.
    pub fn text_layer(&mut self) {
        std::mem::swap(&mut self.list, &mut self.layer);
    }

    pub fn under(&mut self, r: Rect, color: Rgb) {
        self.layer.push(shape(r, color, 1.0, 0.0));
    }

    pub fn end_text_layer(&mut self) {
        std::mem::swap(&mut self.list, &mut self.layer);
    }

    pub fn put_text_layer(&mut self) {
        self.list.append(&mut self.layer);
    }

    pub fn begin(&mut self) {
        self.list.clear();
    }

    /// Indica (una vez) que el atlas se llenó y hay que repetir el fotograma.
    pub fn take_overflow(&mut self) -> bool {
        std::mem::take(&mut self.overflowed)
    }

    pub fn rect(&mut self, r: Rect, color: Rgb, alpha: f32, radius: f32) {
        self.list.push(shape(r, color, alpha, radius));
    }

    /// Sombra difusa alrededor de un rectángulo redondeado.
    pub fn shadow(&mut self, r: Rect, color: Rgb, alpha: f32, radius: f32, blur: f32) {
        self.list.push(Inst {
            pos: [r.x - blur, r.y - blur],
            size: [r.w + blur * 2.0, r.h + blur * 2.0],
            uv: [radius, blur],
            color: rgba(color, alpha),
            kind: gpu::SHADOW,
        });
    }

    /// Dibuja un carácter en la celda cuya esquina superior izquierda es (x, y).
    pub fn glyph(&mut self, ch: char, face: Face, x: f32, y: f32, color: Rgb, alpha: f32) {
        // Cuadros y bloques (U+2500–U+259F) de la terminal.
        let drawn = matches!(ch, '\u{2500}'..='\u{259f}') && (face as usize) < 4;
        if drawn && (self.block(ch, x, y, color, alpha) || self.lines(ch, x, y, color, alpha)) {
            return;
        }
        if let Some(g) = self.lookup(ch, face) {
            self.push_glyph(g, face, x, y, color, alpha);
        }
    }

    /// Letra seguida de marcas que se dibujan sobre ella, como los acentos sueltos.
    pub fn cluster(&mut self, ch: char, marks: &[char], face: Face, x: f32, y: f32, color: Rgb) {
        let mut key = std::mem::take(&mut self.key);
        key.clear();
        key.push((b'0' + face as u8) as char);
        key.push(ch);
        key.extend(marks);
        let glyph = match self.clusters.get(&key) {
            Some(g) => *g,
            None => {
                let g = self.shape(&key[1..], ch, face);
                self.clusters.insert(key.clone(), g);
                g
            },
        };
        self.key = key;
        if let Some(g) = glyph {
            self.push_glyph(g, face, x, y, color, 1.0);
        }
    }

    fn push_glyph(&mut self, g: Glyph, face: Face, x: f32, y: f32, color: Rgb, alpha: f32) {
        let m = &self.fonts.metrics[face as usize];
        self.list.push(Inst {
            pos: [x + g.left, y + m.baseline - g.top],
            size: g.size,
            uv: g.uv,
            color: rgba(color, alpha),
            kind: g.kind,
        });
    }

    pub fn line_height(&self, face: Face) -> f32 {
        self.fonts.metrics[face as usize].h
    }

    pub fn advance(&mut self, c: char, face: Face) -> f32 {
        use unicode_width::UnicodeWidthChar;
        if let Some(w) = self.fonts.advances.get(c, face) {
            return w;
        }
        let cols = c.width().unwrap_or(0) as f32;
        let i = face as usize;
        if i < Face::Ui as usize {
            return cols * self.fonts.metrics[i].w;
        }
        let ui = &self.fonts.ui[i - Face::Ui as usize];
        // Se mide sin escalar: la letra del sistema se espacia según su tamaño.
        let own = advance(ui, c);
        let w = own.unwrap_or_else(|| shape::width(ui, c.encode_utf8(&mut [0; 4])) as f32) * self.fonts.scale;
        self.fonts.advances.insert(c, face, w);
        w
    }

    pub fn measure(&mut self, text: &str, face: Face) -> f32 {
        text.chars().map(|c| self.advance(c, face)).sum()
    }

    /// Texto de interfaz; se recorta con «…» y devuelve el ancho usado.
    pub fn label(&mut self, text: &str, face: Face, x: f32, y: f32, max_w: f32, color: Rgb) -> f32 {
        let fits = self.measure(text, face) <= max_w + 0.5;
        let room = if fits { f32::MAX } else { max_w - self.advance('…', face) };
        let mut used = 0.0;
        for c in text.chars() {
            let w = self.advance(c, face);
            if used + w > room {
                self.glyph('…', face, (x + used).round(), y, color, 1.0);
                return used + self.advance('…', face);
            }
            self.glyph(c, face, (x + used).round(), y, color, 1.0);
            used += w;
        }
        used
    }

    /// Líneas de cuadros dibujadas a mano: con interlineado, las de la fuente
    /// quedarían cortadas entre una fila y la siguiente.
    fn lines(&mut self, ch: char, x: f32, y: f32, color: Rgb, alpha: f32) -> bool {
        let Metrics { w, h, line: t, .. } = self.cell;
        let corner = match ch {
            '╭' => 0.0,
            '╮' => 1.0,
            '╰' => 2.0,
            '╯' => 3.0,
            _ => -1.0,
        };
        let (cx, cy) = (((w - t) / 2.0).floor(), ((h - t) / 2.0).floor());
        if corner >= 0.0 {
            self.list.push(Inst {
                pos: [x, y],
                size: [w, h],
                // Qué esquina es y el grosor del trazo.
                uv: [corner, t],
                color: rgba(color, alpha),
                kind: gpu::CORNER,
            });
            return true;
        }
        // Grosor hacia arriba, derecha, abajo e izquierda.
        let arms: [u8; 4] = match ch {
            '─' => [0, 1, 0, 1],
            '│' => [1, 0, 1, 0],
            '┌' => [0, 1, 1, 0],
            '┐' => [0, 0, 1, 1],
            '└' => [1, 1, 0, 0],
            '┘' => [1, 0, 0, 1],
            '├' => [1, 1, 1, 0],
            '┤' => [1, 0, 1, 1],
            '┬' => [0, 1, 1, 1],
            '┴' => [1, 1, 0, 1],
            '┼' => [1, 1, 1, 1],
            '╴' => [0, 0, 0, 1],
            '╵' => [1, 0, 0, 0],
            '╶' => [0, 1, 0, 0],
            '╷' => [0, 0, 1, 0],
            '━' => [0, 2, 0, 2],
            '┃' => [2, 0, 2, 0],
            '┏' => [0, 2, 2, 0],
            '┓' => [0, 0, 2, 2],
            '┗' => [2, 2, 0, 0],
            '┛' => [2, 0, 0, 2],
            '┣' => [2, 2, 2, 0],
            '┫' => [2, 0, 2, 2],
            '┳' => [0, 2, 2, 2],
            '┻' => [2, 2, 0, 2],
            '╋' => [2, 2, 2, 2],
            '═' | '║' | '╔' | '╗' | '╚' | '╝' | '╠' | '╣' | '╦' | '╩' | '╬' => {
                self.double(ch, x, y, color, alpha);
                return true;
            },
            _ => return false,
        };
        let thick = arms.contains(&2);
        let (d, o) = if thick { (t * 2.0, (t / 2.0).floor()) } else { (t, 0.0) };
        let (cx, cy) = (cx - o, cy - o);
        let [up, right, down, left] = arms.map(|a| a > 0);
        if left || right {
            let x0 = if left { 0.0 } else { cx };
            let x1 = if right { w } else { cx + d };
            self.rect(Rect { x: x + x0, y: y + cy, w: x1 - x0, h: d }, color, alpha, 0.0);
        }
        if up || down {
            let y0 = if up { 0.0 } else { cy };
            let y1 = if down { h } else { cy + d };
            self.rect(Rect { x: x + cx, y: y + y0, w: d, h: y1 - y0 }, color, alpha, 0.0);
        }
        true
    }

    fn double(&mut self, ch: char, x: f32, y: f32, color: Rgb, alpha: f32) {
        let Metrics { w, h, line: t, .. } = self.cell;
        let (up, right, down, left) = (
            "║╚╝╠╣╩╬".contains(ch),
            "═╔╚╠╦╩╬".contains(ch),
            "║╔╗╠╣╦╬".contains(ch),
            "═╗╝╣╦╩╬".contains(ch),
        );
        // Dos trazos separados `t` a cada lado del centro.
        let (xa, ya) = (((w - 3.0 * t) / 2.0).floor(), ((h - 3.0 * t) / 2.0).floor());
        let (xb, yb) = (xa + 2.0 * t, ya + 2.0 * t);
        let mut bar = |x0: f32, y0: f32, x1: f32, y1: f32| {
            self.rect(Rect { x: x + x0, y: y + y0, w: x1 - x0, h: y1 - y0 }, color, alpha, 0.0);
        };
        for (yy, open) in [(ya, up), (yb, down)] {
            if left {
                bar(0.0, yy, if open { xa + t } else if right { w } else { xb + t }, yy + t);
            }
            if right && !(left && !open) {
                bar(if open { xb } else { xa }, yy, w, yy + t);
            }
        }
        for (xx, open) in [(xa, left), (xb, right)] {
            if up {
                bar(xx, 0.0, xx + t, if open { ya + t } else if down { h } else { yb + t });
            }
            if down && !(up && !open) {
                bar(xx, if open { yb } else { ya }, xx + t, h);
            }
        }
    }

    /// Bloques U+2580–U+259F dibujados a mano para que encajen sin costuras.
    fn block(&mut self, ch: char, x: f32, y: f32, color: Rgb, alpha: f32) -> bool {
        let Metrics { w, h, .. } = self.cell;
        let mut part = |x0: f32, y0: f32, x1: f32, y1: f32, a: f32| {
            let (x0, x1) = ((x0 * w).round(), (x1 * w).round());
            let (y0, y1) = ((y0 * h).round(), (y1 * h).round());
            let r = Rect { x: x + x0, y: y + y0, w: x1 - x0, h: y1 - y0 };
            self.rect(r, color, alpha * a, 0.0);
        };
        let n = ch as u32;
        match n {
            0x2580 => part(0., 0., 1., 0.5, 1.),
            0x2581..=0x2588 => part(0., 1. - (n - 0x2580) as f32 / 8., 1., 1., 1.),
            0x2589..=0x258f => part(0., 0., (0x2590 - n) as f32 / 8., 1., 1.),
            0x2590 => part(0.5, 0., 1., 1., 1.),
            0x2591..=0x2593 => part(0., 0., 1., 1., (n - 0x2590) as f32 / 4.),
            0x2594 => part(0., 0., 1., 0.125, 1.),
            0x2595 => part(0.875, 0., 1., 1., 1.),
            0x2596..=0x259f => {
                // Bits: superior izq., superior der., inferior izq., inferior der.
                let q = [4u8, 8, 1, 13, 9, 7, 11, 2, 6, 14][(n - 0x2596) as usize];
                for (bit, qx, qy) in [(1, 0., 0.), (2, 0.5, 0.), (4, 0., 0.5), (8, 0.5, 0.5)] {
                    if q & bit != 0 {
                        part(qx, qy, qx + 0.5, qy + 0.5, 1.);
                    }
                }
            },
            _ => return false,
        }
        true
    }

    fn lookup(&mut self, ch: char, face: Face) -> Option<Glyph> {
        if ch == ' ' || ch.is_control() {
            return None;
        }
        if let Some(g) = self.glyphs.get(ch, face) {
            return g;
        }
        let (font_key, size) = self.fonts.keys[face as usize];
        let key = GlyphKey { character: ch, font_key, size };
        let raster = match self.fonts.raster.get_glyph(key) {
            Ok(g) => g,
            Err(FontError::MissingGlyph(_)) => {
                let glyph = self.shape(ch.encode_utf8(&mut [0; 4]), ch, face);
                self.glyphs.insert(ch, face, glyph);
                return glyph;
            },
            Err(_) => return None,
        };
        let (w, h) = (raster.width.max(0) as u32, raster.height.max(0) as u32);
        let glyph = if w == 0 || h == 0 || w >= ATLAS || h >= ATLAS {
            None
        } else {
            let (kind, pixels) = match raster.buffer {
                BitmapBuffer::Rgb(b) => (gpu::MASK, b.as_chunks::<3>().0.iter().map(|p| p[1]).collect()),
                BitmapBuffer::Rgba(b) => (gpu::IMAGE, b),
            };
            let (u, v) = self.upload(kind, w, h, &pixels);
            Some(Glyph {
                left: raster.left as f32,
                top: raster.top as f32,
                size: [w as f32, h as f32],
                uv: [u as f32, v as f32],
                kind,
            })
        };
        self.glyphs.insert(ch, face, glyph);
        glyph
    }

    /// Compone un texto con macOS y lo centra en las celdas que ocupa `ch`.
    fn shape(&mut self, text: &str, ch: char, face: Face) -> Option<Glyph> {
        use unicode_width::UnicodeWidthChar;
        let i = face as usize;
        if self.fonts.shaped[i].is_none() {
            self.fonts.shaped[i] = self.fonts.shaped_font(face);
        }
        let mut font = self.fonts.shaped[i].clone()?;
        let mut shift = 0.0;
        if i < Face::Ui as usize {
            let room = f64::from(ch.width().unwrap_or(1).max(1) as f32 * self.fonts.metrics[i].w);
            let natural = shape::width(&font, text);
            // Una letra más ancha que su sitio taparía a la siguiente.
            let fit = if natural > room * 1.1 { room / natural } else { 1.0 };
            if fit < 1.0 {
                font = font.clone_with_font_size(font.pt_size() * fit);
            }
            shift = ((room - natural * fit) / 2.0).round().max(0.0) as f32;
        }
        let b = shape::draw(&font, text)?;
        let kind = if b.color { gpu::IMAGE } else { gpu::MASK };
        let (u, v) = self.upload(kind, b.width, b.height, &b.pixels);
        Some(Glyph {
            left: b.left as f32 + shift,
            top: b.top as f32,
            size: [b.width as f32, b.height as f32],
            uv: [u as f32, v as f32],
            kind,
        })
    }

    fn upload(&mut self, kind: u32, w: u32, h: u32, pixels: &[u8]) -> (u32, u32) {
        let shelf = (kind == gpu::IMAGE) as usize;
        let (mut x, mut y, mut row) = self.shelves[shelf];
        if x + w > ATLAS {
            (x, y, row) = (0, y + row + 1, 0);
        }
        if y + h > ATLAS {
            self.clear_atlas();
            self.overflowed = true;
            (x, y, row) = (0, 0, 0);
        }
        self.gpu.upload(kind, [x, y], [w, h], pixels);
        self.shelves[shelf] = (x + w + 1, y, row.max(h));
        (x, y)
    }

    fn clear_atlas(&mut self) {
        self.gpu.finish();
        self.glyphs.clear();
        self.clusters.clear();
        self.shelves = [(0, 0, 0); 2];
        self.stale = true;
    }

    pub fn present(&mut self, background: Rgb, opacity: f32) {
        let c = |v: u8| f64::from(v) / 255.0 * f64::from(opacity);
        let clear = [c(background.r), c(background.g), c(background.b), f64::from(opacity)];
        let (new, old): (&[u8], &[u8]) =
            (bytemuck::cast_slice(&self.list), bytemuck::cast_slice(&self.shown));
        let same = new == old;
        if same && clear == self.shown_clear && !self.stale {
            return;
        }
        let (w, h) = self.size();
        let shown = objc2::rc::autoreleasepool(|_| self.gpu.draw(&self.list, [w, h], clear));
        self.stale = !shown;
        self.shown_clear = clear;
        std::mem::swap(&mut self.list, &mut self.shown);
    }
}

fn shape(r: Rect, color: Rgb, alpha: f32, radius: f32) -> Inst {
    Inst {
        pos: [r.x, r.y],
        size: [r.w, r.h],
        uv: [radius, 0.0],
        color: rgba(color, alpha),
        kind: gpu::SHAPE,
    }
}

fn rgba(c: Rgb, alpha: f32) -> [u8; 4] {
    [c.r, c.g, c.b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8]
}

const SYSTEM: &str = ".AppleSystemUIFont";
const SYSTEM_MONO: &str = ".AppleSystemUIFontMonospaced";

fn load_fonts(name: &str, pt: f32, leading: f32, scale: f32) -> Result<Fonts, String> {
    let mut raster = Rasterizer::new().map_err(|e| e.to_string())?;
    // macOS trae SF Mono, pero solo la ofrece con este nombre interno.
    let family = if name == "SF Mono" { SYSTEM_MONO } else { name };
    let size = FontSize::new(pt * scale);
    let desc = |slant, weight| FontDesc::new(family, Style::Description { slant, weight });
    let regular = raster
        .load_font(&desc(Slant::Normal, Weight::Normal), size)
        .map_err(|_| format!("No encuentro la fuente «{name}»"))?;
    let mut variant = |slant, weight| raster.load_font(&desc(slant, weight), size).unwrap_or(regular);
    let bold = variant(Slant::Normal, Weight::Bold);
    let italic = variant(Slant::Italic, Weight::Normal);
    let bold_italic = variant(Slant::Italic, Weight::Bold);

    let code_size = FontSize::new(13.0 * scale);
    let code = raster
        .load_font(&desc(Slant::Normal, Weight::Normal), code_size)
        .map_err(|e| e.to_string())?;
    let mut keys = vec![(regular, size), (bold, size), (italic, size), (bold_italic, size), (code, code_size)];
    let mut ui = vec![];
    for (style, pt) in [("Regular", 13.0f32), ("Medium", 13.0), ("Regular", 11.0)] {
        let size = FontSize::new(pt * scale);
        let desc = FontDesc::new(SYSTEM, Style::Specific(style.into()));
        keys.push((raster.load_font(&desc, size).map_err(|e| e.to_string())?, size));
        ui.push(system_font(style, f64::from(pt)).ok_or("Falta la letra del sistema")?);
    }

    let mut metrics = vec![];
    for (i, &(key, size)) in keys.iter().enumerate() {
        let m = raster.metrics(key, size).map_err(|e| e.to_string())?;
        let natural = m.line_height as f32;
        let h = (natural * if i < 4 { leading } else { 1.0 }).round().max(1.0);
        // El interlineado se reparte por encima y por debajo de la letra.
        let baseline = (natural + m.descent + (h - natural) / 2.0).round();
        let line = m.underline_thickness.round().max(1.0);
        metrics.push(Metrics {
            w: (m.average_advance as f32).floor().max(1.0),
            h,
            baseline,
            line,
            underline: (baseline - m.underline_position).round().min(h - line),
            strikeout: (baseline - m.strikeout_position).round(),
        });
    }
    Ok(Fonts {
        raster,
        keys: keys.try_into().unwrap(),
        metrics: metrics.try_into().unwrap(),
        scale,
        ui: ui.try_into().map_err(|_| "Falta la letra del sistema")?,
        advances: Table::new(),
        family: family.into(),
        shaped: Default::default(),
    })
}

impl Fonts {
    fn shaped_font(&self, face: Face) -> Option<CTFont> {
        let size = f64::from(self.keys[face as usize].1.as_pt());
        let (bold, italic) = match face {
            Face::Regular | Face::Code => (false, false),
            Face::Bold => (true, false),
            Face::Italic => (false, true),
            Face::BoldItalic => (true, true),
            Face::Ui | Face::Small => return system_font("Regular", size),
            Face::Medium => return system_font("Medium", size),
        };
        shape::font(&self.family, bold, italic, size)
    }
}

fn system_font(style: &str, size: f64) -> Option<CTFont> {
    let all = core_text::font_collection::create_for_family(SYSTEM)?.get_descriptors()?;
    let found = all.iter().find(|d| d.style_name() == style)?;
    Some(core_text::font::new_from_descriptor(&found, size))
}

/// Ancho de un carácter, o `None` si la fuente no lo tiene.
fn advance(font: &CTFont, c: char) -> Option<f32> {
    let mut utf16 = [0u16; 2];
    let n = c.encode_utf16(&mut utf16).len() as isize;
    let mut glyphs = [0u16; 2];
    // SAFETY: ambos búferes tienen sitio para los `n` elementos indicados.
    unsafe {
        font.get_glyphs_for_characters(utf16.as_ptr(), glyphs.as_mut_ptr(), n)
            .then(|| font.get_advances_for_glyphs(0, glyphs.as_ptr(), std::ptr::null_mut(), 1) as f32)
    }
}
