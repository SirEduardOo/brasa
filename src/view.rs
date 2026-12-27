//! Qué se dibuja: paneles, pestañas y asistente.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::search::Match;
use alacritty_terminal::term::{TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::ai::{self, Suggestion};
use crate::config::{Cursor, Theme};
use crate::layout::Rect;
use crate::pane::Pane;
use crate::render::{Face, Renderer};
use crate::search::Search;
use crate::suggest::{self, Hint};

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Rgb { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b) }
}

/// Color de la paleta (0–255 y los especiales de `NamedColor`).
pub fn palette(theme: &Theme, i: usize) -> Rgb {
    const FG: usize = NamedColor::Foreground as usize;
    const BG: usize = NamedColor::Background as usize;
    const CURSOR: usize = NamedColor::Cursor as usize;
    const DIM: usize = NamedColor::DimBlack as usize;
    const DIM_END: usize = NamedColor::DimWhite as usize;
    const DIM_FG: usize = NamedColor::DimForeground as usize;
    match i {
        0..=7 => theme.normal[i].0,
        8..=15 => theme.bright[i - 8].0,
        16..=231 => {
            let n = i - 16;
            let level = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
            Rgb { r: level(n / 36), g: level(n / 6 % 6), b: level(n % 6) }
        },
        232..=255 => {
            let v = (8 + (i - 232) * 10) as u8;
            Rgb { r: v, g: v, b: v }
        },
        BG => theme.background.0,
        CURSOR => theme.accent.0,
        DIM..=DIM_END => mix(theme.normal[i - DIM].0, theme.background.0, 0.35),
        DIM_FG => mix(theme.foreground.0, theme.background.0, 0.35),
        FG.. => theme.foreground.0,
    }
}

fn resolve(theme: &Theme, colors: &Colors, c: Color) -> Rgb {
    let i = match c {
        Color::Spec(rgb) => return rgb,
        Color::Named(n) => n as usize,
        Color::Indexed(i) => i as usize,
    };
    colors[i].unwrap_or_else(|| palette(theme, i))
}

pub struct PaneStyle<'a> {
    pub theme: &'a Theme,
    /// El panel recibe el teclado.
    pub focused: bool,
    /// La ventana está activa.
    pub active: bool,
    pub preedit: &'a str,
    pub cursor: Cursor,
    /// Coincidencias visibles de la búsqueda, en orden.
    pub matches: &'a [Match],
}

pub fn pane(r: &mut Renderer, p: &Pane, s: &PaneStyle) {
    let theme = s.theme;
    let m = r.cell;
    let at = |line: usize, col: usize| (p.rect.x + col as f32 * m.w, p.rect.y + line as f32 * m.h);

    let term = p.term.lock();
    let content = term.renderable_content();
    let (colors, offset) = (content.colors, content.display_offset);
    let default_bg = resolve(theme, colors, Color::Named(NamedColor::Background));

    let cursor = content.cursor;
    let cursor_at = point_to_viewport(offset, cursor.point)
        .filter(|c| cursor.shape != CursorShape::Hidden && c.line < p.size.lines);
    // En la línea de órdenes el cursor es una barra; vim y similares conservan
    // el bloque, que ahí distingue los modos.
    let shape = match cursor.shape {
        CursorShape::Block if s.cursor == Cursor::Beam && !content.mode.contains(TermMode::ALT_SCREEN) => {
            CursorShape::Beam
        },
        other => other,
    };
    let block = shape == CursorShape::Block && s.focused && s.active;
    let cursor_color = resolve(theme, colors, Color::Named(NamedColor::Cursor));

    // Los fondos se unen por celdas contiguas y quedan debajo del texto.
    let grid = term.grid();
    let default = Color::Named(NamedColor::Background);
    let marked = content.selection.is_some() || !s.matches.is_empty();
    let lines = Flags::ALL_UNDERLINES | Flags::STRIKEOUT;
    let mut run: Option<(Rect, Rgb)> = None;
    let mut next_match = 0;
    // Casi todas las celdas repiten el color de la anterior.
    let mut last = (default, default_bg);
    r.text_layer();
    for line in 0..p.size.lines.min(grid.screen_lines()) {
        let row = Line(line as i32 - offset as i32);
        for (col, cell) in grid[row][..].iter().take(p.size.cols).enumerate() {
            let flags = cell.flags;
            let blank = matches!(cell.c, ' ' | '\t');
            if blank && !marked && cell.bg == default && (flags - Flags::WRAPLINE).is_empty() {
                continue;
            }
            if cell.fg != last.0 {
                last = (cell.fg, resolve(theme, colors, cell.fg));
            }
            let mut fg = last.1;
            let mut bg = if cell.bg == default { default_bg } else { resolve(theme, colors, cell.bg) };
            if flags.contains(Flags::INVERSE) {
                (fg, bg) = (bg, fg);
            }
            if flags.contains(Flags::DIM) {
                fg = mix(fg, bg, 0.35);
            }
            if marked {
                let point = Point::new(row, Column(col));
                if content.selection.is_some_and(|sel| sel.contains(point)) {
                    bg = theme.selection.0;
                }
                while s.matches.get(next_match).is_some_and(|m| *m.end() < point) {
                    next_match += 1;
                }
                if let Some(m) = s.matches.get(next_match).filter(|m| m.contains(&point)) {
                    // La coincidencia actual es la que está seleccionada.
                    let current = content.selection.is_some_and(|sel| sel.start == *m.start());
                    let base = theme.background.0;
                    (fg, bg) = if current {
                        (base, theme.accent.0)
                    } else {
                        (theme.foreground.0, mix(base, theme.accent.0, 0.35))
                    };
                }
            }
            let (x, y) = at(line, col);
            if bg != default_bg {
                match &mut run {
                    Some((rect, c)) if *c == bg && rect.y == y && rect.x + rect.w == x => rect.w += m.w,
                    _ => {
                        if let Some((rect, c)) = run.replace((Rect { x, y, w: m.w, h: m.h }, bg)) {
                            r.under(rect, c);
                        }
                    },
                }
            }
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            if block && cursor_at == Some(Point::new(line, Column(col))) {
                fg = default_bg;
            }
            if !blank && !flags.contains(Flags::HIDDEN) {
                let face = match (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)) {
                    (true, true) => Face::BoldItalic,
                    (true, false) => Face::Bold,
                    (false, true) => Face::Italic,
                    _ => Face::Regular,
                };
                // Los selectores de variación y las uniones invisibles no se dibujan.
                let mark = |z: &char| {
                    z.width() == Some(0) && !matches!(z, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}')
                };
                match cell.zerowidth() {
                    Some(z) if z.iter().any(mark) => {
                        let marks: Vec<char> = z.iter().copied().filter(mark).collect();
                        r.cluster(cell.c, &marks, face, x, y, fg);
                    },
                    _ => r.glyph(cell.c, face, x, y, fg, 1.0),
                }
            }
            if flags.intersects(lines) {
                let w = if flags.contains(Flags::WIDE_CHAR) { m.w * 2.0 } else { m.w };
                if flags.intersects(Flags::ALL_UNDERLINES) {
                    let ul = cell.underline_color().map_or(fg, |c| resolve(theme, colors, c));
                    r.rect(Rect { x, y: y + m.underline, w, h: m.line }, ul, 1.0, 0.0);
                }
                if flags.contains(Flags::STRIKEOUT) {
                    r.rect(Rect { x, y: y + m.strikeout, w, h: m.line }, fg, 1.0, 0.0);
                }
            }
        }
    }
    if let Some((rect, c)) = run {
        r.under(rect, c);
    }
    r.end_text_layer();

    if let Some(c) = cursor_at {
        let (x, y) = at(c.line, c.column.0);
        let wide = term.grid()[cursor.point].flags.contains(Flags::WIDE_CHAR);
        let w = if wide { m.w * 2.0 } else { m.w };
        let t = (m.line * 1.5).round().max(2.0);
        let mut bar = |x, y, w, h| r.rect(Rect { x, y, w, h }, cursor_color, 1.0, 0.0);
        if !(s.focused && s.active) {
            bar(x, y, w, m.line);
            bar(x, y + m.h - m.line, w, m.line);
            bar(x, y, m.line, m.h);
            bar(x + w - m.line, y, m.line, m.h);
        } else {
            match shape {
                CursorShape::Beam => bar(x, y, t, m.h),
                CursorShape::Underline => bar(x, y + m.h - t, w, t),
                _ => bar(x, y, w, m.h),
            }
        }
    }

    r.put_text_layer();

    // Tecla muerta o método de entrada a medio componer.
    if s.focused && !s.preedit.is_empty()
        && let Some(c) = cursor_at {
            let (x, y) = at(c.line, c.column.0);
            let w = s.preedit.width().max(1) as f32 * m.w;
            r.rect(Rect { x, y, w, h: m.h }, theme.selection.0, 1.0, 0.0);
            let mut cx = x;
            for ch in s.preedit.chars() {
                r.glyph(ch, Face::Regular, cx, y, theme.foreground.0, 1.0);
                cx += ch.width().unwrap_or(0) as f32 * m.w;
            }
            r.rect(Rect { x, y: y + m.underline, w, h: m.line }, theme.accent.0, 1.0, 0.0);
        }

    // Posición en el historial, solo mientras se está desplazado.
    let history = term.grid().history_size();
    if offset > 0 && history > 0 && !term.mode().contains(TermMode::ALT_SCREEN) {
        let total = (history + p.size.lines) as f32;
        let h = (p.rect.h * p.size.lines as f32 / total).max(m.h);
        let y = p.rect.y + (p.rect.h - h) * (1.0 - offset as f32 / history as f32);
        let w = m.line * 3.0;
        let x = p.rect.x + p.rect.w - w;
        r.rect(Rect { x, y, w, h }, theme.foreground.0, 0.35, w / 2.0);
    }
}

/// Filas de la lista de sugerencias a la vez.
const MAX_ROWS: usize = 8;

/// Continuación en gris y lista de opciones, junto al cursor. Devuelve la zona
/// de la lista y la de cada opción.
pub fn suggestions(
    r: &mut Renderer,
    p: &Pane,
    slot: Rect,
    h: &Hint,
    theme: &Theme,
    scale: f32,
) -> (Rect, Vec<(usize, Rect)>) {
    let none = (Rect::default(), vec![]);
    let Some(line) = &h.line else { return none };
    let m = r.cell;
    let (row, col, free) = {
        let term = p.term.lock();
        let grid = term.grid();
        let at = grid.cursor.point;
        if grid.display_offset() > 0 || term.mode().contains(TermMode::ALT_SCREEN) || at.line.0 < 0 {
            return none;
        }
        let cells = &grid[at.line];
        // Si la pantalla aún no refleja lo escrito, este fotograma no dibuja nada.
        let typed = line.chars().next_back().filter(|c| c.width() == Some(1));
        if let Some(c) = typed.filter(|_| at.column.0 > 0 && !grid.cursor.input_needs_wrap)
            && cells[at.column - 1].c != c
        {
            return none;
        }
        let from = at.column.0 + grid.cursor.input_needs_wrap as usize;
        let free = (from..p.size.cols).take_while(|&c| matches!(cells[Column(c)].c, ' ' | '\t')).count();
        (at.line.0 as usize, at.column.0, free)
    };
    let (x, y) = (p.rect.x + col as f32 * m.w, p.rect.y + row as f32 * m.h);

    let color = mix(theme.foreground.0, theme.background.0, 0.58);
    let long = h.ghost.width() > free;
    let mut cx = 0;
    for ch in h.ghost.chars() {
        let w = ch.width().unwrap_or(0);
        if long && cx + w + 1 > free {
            if cx < free {
                r.glyph('…', Face::Regular, x + cx as f32 * m.w, y, color, 1.0);
            }
            break;
        }
        r.glyph(ch, Face::Regular, x + cx as f32 * m.w, y, color, 1.0);
        cx += w;
    }
    if h.items.is_empty() {
        return none;
    }

    // Las filas visibles siguen a la elegida.
    let shown = h.items.len().min(MAX_ROWS);
    let first = h.selected.map_or(0, |i| (i + 1).saturating_sub(shown));
    let rows = first..first + shown;
    let (pad, inset) = ((10.0 * scale).round(), (4.0 * scale).round());
    let row_h = (m.h * 1.2).round();
    let foot = (r.line_height(Face::Small) + 12.0 * scale).round();
    let keys: &[Keys] = if h.selected.is_some() {
        &[("↵", "elegir"), ("esc", "cerrar")]
    } else {
        &[("tab", "completar"), ("↑↓", "elegir")]
    };
    const RECENT: &str = "reciente";
    let tag = r.measure(RECENT, Face::Small) + 16.0 * scale;
    let count = if h.items.len() > shown { format!("{} de {}", h.choice().unwrap_or(0) + 1, h.items.len()) } else { String::new() };
    let foot_w = hints_width(r, keys, scale) + r.measure(&count, Face::Small);
    let widest = h.items[rows.clone()]
        .iter()
        .map(|i| (i.label.width() + 1) as f32 * m.w + if i.recent { tag } else { 0.0 })
        .fold(foot_w, f32::max);
    let w = (widest + (pad + inset) * 2.0).min(slot.w - 16.0 * scale).max(60.0 * scale).round();
    let height = |n: usize| inset * 2.0 + row_h * n as f32 + foot;
    let gap = (6.0 * scale).round();
    let (below, above) = (slot.y + slot.h - (y + m.h) - gap, y - m.h - slot.y - gap);
    let full = height(shown);
    // Por encima deja a la vista la carpeta y la rama, que van en la fila anterior.
    let up = below < full && above > below;
    let fit = (((if up { above } else { below }) - height(0)) / row_h).max(0.0) as usize;
    let shown = shown.min(fit);
    if shown == 0 {
        return none;
    }
    let first = h.selected.map_or(0, |i| (i + 1).saturating_sub(shown));
    let word = suggest::parse(line).map_or(0, |w| w.raw.width());
    let left = x - word as f32 * m.w - pad - inset;
    let left = left.min(slot.x + slot.w - w - 8.0 * scale).max(slot.x + 8.0 * scale).round();
    let top = if up { y - m.h - gap - height(shown) } else { y + m.h + gap }.round();
    let area = Rect { x: left, y: top, w, h: height(shown) };
    card(r, area, mix(theme.background.0, theme.foreground.0, 0.16), theme, scale);

    let mut hits = vec![];
    for (n, (i, item)) in h.items.iter().enumerate().skip(first).take(shown).enumerate() {
        let rect = Rect { x: left + inset, y: top + inset + n as f32 * row_h, w: w - inset * 2.0, h: row_h };
        // Más suave la que insertaría Tab sin haberla elegido.
        if h.choice() == Some(i) {
            let strong = if is_dark(theme) { 0.16 } else { 0.08 };
            let amount = if h.selected.is_some() { strong } else { strong * 0.5 };
            r.rect(rect, mix(theme.background.0, theme.foreground.0, amount), 1.0, 6.0 * scale);
        }
        let mut room = rect.w - pad * 2.0;
        if item.recent {
            let ty = (rect.y + (row_h - r.line_height(Face::Small)) / 2.0).round();
            r.label(RECENT, Face::Small, rect.x + rect.w - pad - tag + 16.0 * scale, ty, tag, secondary(theme));
            room -= tag;
        }
        // De una ruta larga importa el final.
        let cells = (room / m.w).max(1.0) as usize;
        let mut text = item.label.clone();
        if item.folder {
            text.push('/');
        }
        if text.width() > cells {
            let mut skip = text.width() + 1 - cells;
            text = std::iter::once('…').chain(text.chars().skip_while(|c| {
                let hide = skip > 0;
                skip = skip.saturating_sub(c.width().unwrap_or(0));
                hide
            })).collect();
        }
        let ty = (rect.y + (row_h - m.h) / 2.0).round();
        let color = if item.folder { theme.foreground.0 } else { secondary(theme) };
        let mut tx = rect.x + pad;
        for ch in text.chars() {
            r.glyph(ch, Face::Regular, tx.round(), ty, color, 1.0);
            tx += ch.width().unwrap_or(0) as f32 * m.w;
        }
        hits.push((i, rect));
    }
    let line_y = top + area.h - foot;
    r.rect(Rect { x: left, y: line_y, w, h: (scale * 0.5).round().max(1.0) }, hairline(theme), 1.0, 0.0);
    let mid = line_y + foot / 2.0;
    let ty = (mid - r.line_height(Face::Small) / 2.0).round();
    r.label(&count, Face::Small, left + pad + inset, ty, w, secondary(theme));
    if foot_w + (pad + inset) * 2.0 <= w + 1.0 {
        hints(r, keys, left + w - pad, mid, theme, scale);
    }
    (area, hits)
}

/// Acción de un botón de bloque.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Explain,
    Copy,
}

/// Bloque visible, listo para dibujar.
pub struct BlockView {
    pub id: u64,
    /// Zona que ocupa, de lado a lado del panel.
    pub rect: Rect,
    /// Tiene otro bloque encima, del que lo separa una línea.
    pub divided: bool,
    /// Altura de la cabecera, si está en pantalla.
    pub header: Option<f32>,
    pub outcome: Option<String>,
    pub failed: bool,
    pub time: String,
    pub selected: bool,
    pub buttons: Vec<(Action, &'static str)>,
}

fn block_fill(b: &BlockView, theme: &Theme) -> Rgb {
    let (bg, dark) = (theme.background.0, is_dark(theme));
    let base = if b.failed { mix(bg, theme.normal[1].0, if dark { 0.08 } else { 0.045 }) } else { bg };
    if b.selected { mix(base, theme.foreground.0, if dark { 0.06 } else { 0.035 }) } else { base }
}

/// Fondo y separación de los bloques; va debajo del texto.
pub fn blocks(r: &mut Renderer, blocks: &[BlockView], theme: &Theme, scale: f32) {
    let line = (scale * 0.5).round().max(1.0);
    for b in blocks {
        let fill = block_fill(b, theme);
        if fill != theme.background.0 {
            r.rect(b.rect, fill, 1.0, 0.0);
        }
        if b.divided {
            r.rect(Rect { h: line, ..b.rect }, hairline(theme), 1.0, 0.0);
        }
        if b.failed || b.selected {
            let color = if b.selected { theme.accent.0 } else { theme.normal[1].0 };
            r.rect(Rect { w: (2.0 * scale).round(), ..b.rect }, color, 1.0, 0.0);
        }
    }
}

/// Resultado, duración y botones, a la derecha de la cabecera. Si esta quedó
/// fuera de la vista, los botones se muestran en la primera fila visible.
pub fn block_tools(
    r: &mut Renderer,
    b: &BlockView,
    pane: Rect,
    theme: &Theme,
    scale: f32,
) -> Vec<(Action, Rect)> {
    let mut hits = vec![];
    if b.header.is_none() && b.buttons.is_empty() {
        return hits;
    }
    let (gap, pad) = (12.0 * scale, 8.0 * scale);
    let outcome = b.outcome.as_deref().unwrap_or_default();
    let mut parts = vec![];
    if !outcome.is_empty() {
        let color = if b.failed { theme.normal[1].0 } else { secondary(theme) };
        parts.push((outcome, color, None));
    }
    if !b.time.is_empty() {
        parts.push((b.time.as_str(), secondary(theme), None));
    }
    parts.extend(b.buttons.iter().map(|(a, text)| (*text, theme.foreground.0, Some(*a))));
    let widths: Vec<_> = parts
        .iter()
        .map(|(text, _, a)| r.measure(text, Face::Small) + if a.is_some() { pad * 2.0 } else { 0.0 })
        .collect();
    let total = widths.iter().sum::<f32>() + gap * parts.len().saturating_sub(1) as f32;
    if parts.is_empty() || total + gap > pane.w {
        return hits;
    }

    let row = r.cell.h;
    let y = b.header.unwrap_or(pane.y);
    let mut x = (pane.x + pane.w - total).round();
    // Tapa el texto que quede debajo.
    r.rect(Rect { x: x - gap, y, w: total + gap, h: row }, block_fill(b, theme), 1.0, 0.0);
    let ty = (y + (row - r.line_height(Face::Small)) / 2.0).round();
    let edge = (scale * 0.5).round().max(1.0);
    for ((text, color, action), w) in parts.into_iter().zip(widths) {
        let mut tx = x;
        if let Some(a) = action {
            let rect = Rect { x: x.round(), y: y - scale, w: w.round(), h: row + 2.0 * scale };
            let inner = Rect { x: rect.x + edge, y: rect.y + edge, w: rect.w - edge * 2.0, h: rect.h - edge * 2.0 };
            let (bg, fg) = (theme.background.0, theme.foreground.0);
            r.rect(rect, mix(bg, fg, 0.18), 1.0, 5.0 * scale);
            r.rect(inner, if is_dark(theme) { mix(bg, fg, 0.09) } else { bg }, 1.0, 5.0 * scale - edge);
            hits.push((a, rect));
            tx += pad;
        }
        r.label(text, Face::Small, tx, ty, f32::MAX, color);
        x += w + gap;
    }
    hits
}

pub enum Panel {
    Input(String),
    Loading { label: &'static str, since: std::time::Instant },
    Suggest(Suggestion),
    Text { text: String, scroll: usize },
    Error(String),
    /// Programas que se detendrían; `all` si se cierra toda la app.
    Confirm { running: Vec<String>, all: bool },
}

/// Superficie flotante con borde fino y sombra.
fn card(r: &mut Renderer, rect: Rect, border: Rgb, theme: &Theme, scale: f32) {
    let radius = 10.0 * scale;
    let edge = (scale * 0.5).round().max(1.0);
    let black = Rgb { r: 0, g: 0, b: 0 };
    let below = Rect { y: rect.y + 6.0 * scale, ..rect };
    r.shadow(below, black, if is_dark(theme) { 0.55 } else { 0.16 }, radius, 22.0 * scale);
    let outer = Rect {
        x: rect.x - edge,
        y: rect.y - edge,
        w: rect.w + edge * 2.0,
        h: rect.h + edge * 2.0,
    };
    r.rect(outer, border, 1.0, radius + edge);
    let fill = if is_dark(theme) { mix(theme.background.0, theme.foreground.0, 0.06) } else { theme.background.0 };
    r.rect(rect, fill, 1.0, radius);
}

pub fn is_dark(theme: &Theme) -> bool {
    let c = theme.background.0;
    c.r as u32 * 3 + c.g as u32 * 6 + (c.b as u32) < 1280
}

pub fn secondary(theme: &Theme) -> Rgb {
    mix(theme.foreground.0, theme.background.0, 0.38)
}

pub fn hairline(theme: &Theme) -> Rgb {
    mix(theme.background.0, theme.foreground.0, 0.11)
}

/// Tecla y lo que hace.
type Keys = (&'static str, &'static str);

/// Dibuja una tecla en su recuadro, centrada en `mid`; devuelve el ancho.
pub fn keycap(r: &mut Renderer, key: &str, x: f32, mid: f32, theme: &Theme, scale: f32) -> f32 {
    let pad = 5.0 * scale;
    let w = (r.measure(key, Face::Small) + pad * 2.0).round();
    let h = (r.line_height(Face::Small) + 3.0 * scale).round();
    let rect = Rect { x: x.round(), y: (mid - h / 2.0).round(), w, h };
    r.rect(rect, mix(theme.background.0, theme.foreground.0, 0.1), 1.0, 4.0 * scale);
    let ty = (mid - r.line_height(Face::Small) / 2.0).round();
    r.label(key, Face::Small, rect.x + pad, ty, w, secondary(theme));
    w
}

fn hints_width(r: &mut Renderer, hints: &[Keys], scale: f32) -> f32 {
    hints
        .iter()
        .map(|(key, what)| r.measure(key, Face::Small) + r.measure(what, Face::Small) + 30.0 * scale)
        .sum()
}

/// Teclas disponibles, alineadas por la derecha.
fn hints(r: &mut Renderer, hints: &[Keys], right: f32, mid: f32, theme: &Theme, scale: f32) {
    let mut x = right - hints_width(r, hints, scale) + 14.0 * scale;
    let ty = (mid - r.line_height(Face::Small) / 2.0).round();
    for (key, what) in hints {
        x += keycap(r, key, x, mid, theme, scale) + 6.0 * scale;
        x += r.label(what, Face::Small, x, ty, f32::MAX, secondary(theme)) + 14.0 * scale;
    }
}

fn caret(r: &mut Renderer, x: f32, y: f32, h: f32, theme: &Theme, scale: f32) {
    r.rect(Rect { x: x.round(), y, w: (1.5 * scale).round(), h }, theme.accent.0, 1.0, 0.0);
}

/// Asistente: tarjeta sobre la parte inferior de la ventana.
pub fn panel(r: &mut Renderer, panel: &Panel, preedit: &str, theme: &Theme, scale: f32) {
    let (win_w, win_h) = r.size();
    let (fg, dim, danger) = (theme.foreground.0, secondary(theme), theme.normal[1].0);
    let line_h = (r.line_height(Face::Ui) * 1.3).round();
    let pad = (16.0 * scale).round();
    let w = (640.0 * scale).min(win_w - 32.0 * scale).max(120.0 * scale).round();
    let inner = w - pad * 2.0;
    let max_lines = (((win_h * 0.55) / line_h) as usize).max(3);

    let mut lines: Vec<(String, Face, Rgb)> = vec![];
    let mut add = |r: &mut Renderer, text: &str, face: Face, color: Rgb, skip: Skip| {
        let all = wrap(text, inner, |c| r.advance(c, face));
        let hidden = all.len().saturating_sub(max_lines);
        let from = match skip {
            Skip::ToEnd => hidden,
            Skip::Lines(n) => n.min(hidden),
        };
        lines.extend(all.into_iter().skip(from).take(max_lines).map(|l| (l, face, color)));
    };
    const TOP: Skip = Skip::Lines(0);
    const CLOSE: Keys = ("esc", "cerrar");
    const COPY: Keys = ("⌘C", "copiar");

    let mut writing = false;
    let (title, keys): (&str, &[Keys]) = match panel {
        Panel::Input(text) => {
            writing = !text.is_empty() || !preedit.is_empty();
            if writing {
                add(r, &format!("{text}{preedit}"), Face::Ui, fg, Skip::ToEnd);
            } else {
                add(r, "¿Qué comando necesitas?", Face::Ui, dim, TOP);
            }
            ("", &[("↵", "preguntar"), CLOSE])
        },
        Panel::Loading { label, since } => {
            let n = (since.elapsed().as_millis() / 240) as usize % 4;
            add(r, &format!("{label}{}", ".".repeat(n)), Face::Ui, fg, TOP);
            ("", &[("esc", "cancelar")])
        },
        Panel::Suggest(s) => {
            let empty = s.command.trim().is_empty();
            if !empty {
                add(r, &s.command, Face::Code, fg, TOP);
            }
            if s.destructive {
                add(r, "Cuidado: puede borrar o sobrescribir datos.", Face::Medium, danger, TOP);
            }
            add(r, &s.explanation, Face::Ui, dim, TOP);
            match (ai::insertable(&s.command).is_some(), empty) {
                (true, _) => ("Comando sugerido", &[("↵", "insertar sin ejecutar"), COPY, CLOSE]),
                (_, false) => ("Comando sugerido, de varias líneas", &[COPY, CLOSE]),
                _ => ("Sin comando", &[CLOSE]),
            }
        },
        Panel::Text { text, scroll } => {
            add(r, text, Face::Ui, fg, Skip::Lines(*scroll));
            ("Explicación", &[("↑↓", "desplazar"), COPY, CLOSE])
        },
        Panel::Error(e) => {
            add(r, e, Face::Ui, fg, TOP);
            ("Algo falló", &[CLOSE])
        },
        Panel::Confirm { running, all } => {
            let text = format!("Sigue en ejecución: {}. Se detendrá al cerrar.", running.join(", "));
            add(r, &text, Face::Ui, fg, TOP);
            if *all {
                ("¿Salir de Brasa?", &[("↵", "salir"), ("esc", "cancelar")])
            } else {
                ("¿Cerrar este panel?", &[("↵", "cerrar"), ("esc", "cancelar")])
            }
        },
    };

    let head = if title.is_empty() { 0.0 } else { (line_h * 1.25).round() };
    let foot = (r.line_height(Face::Small) + 20.0 * scale).round();
    let h = pad + head + line_h * lines.len() as f32 + (10.0 * scale).round() + foot;
    let x = ((win_w - w) / 2.0).round();
    let y = (win_h - h - 20.0 * scale).round();
    let border = if matches!(panel, Panel::Error(_)) { danger } else { mix(theme.background.0, fg, 0.16) };
    card(r, Rect { x, y, w, h }, border, theme, scale);

    let tx = x + pad;
    let mut ty = y + pad;
    if !title.is_empty() {
        r.label(title, Face::Medium, tx, ty, inner, fg);
        ty += head;
    }
    let mut end = (tx, ty);
    for (text, face, color) in &lines {
        // Deja sitio al cursor delante del texto de ayuda.
        let shift = if matches!(panel, Panel::Input(_)) && !writing { 4.0 * scale } else { 0.0 };
        let used = r.label(text, *face, tx + shift, ty, inner, *color);
        end = (if writing { tx + used } else { tx }, ty);
        ty += line_h;
    }
    if matches!(panel, Panel::Input(_)) {
        let line = r.line_height(Face::Ui);
        caret(r, end.0, end.1, line, theme, scale);
    }
    let top = y + h - foot;
    r.rect(Rect { x, y: top, w, h: (scale * 0.5).round().max(1.0) }, hairline(theme), 1.0, 0.0);
    hints(r, keys, x + w - pad, top + foot / 2.0, theme, scale);
}

/// Qué parte se muestra de un texto que no cabe entero.
enum Skip {
    ToEnd,
    Lines(usize),
}

/// Barra de búsqueda en la esquina superior derecha del panel.
pub fn search_bar(r: &mut Renderer, pane: Rect, s: &Search, preedit: &str, theme: &Theme, scale: f32) {
    let pad = (12.0 * scale).round();
    let line = r.line_height(Face::Ui);
    let w = (360.0 * scale).min(pane.w).round();
    let h = (line + 18.0 * scale).round();
    let (x, y) = ((pane.x + pane.w - w).round(), pane.y);
    card(r, Rect { x, y, w, h }, mix(theme.background.0, theme.foreground.0, 0.16), theme, scale);

    let mid = y + h / 2.0;
    let ty = (mid - line / 2.0).round();
    let keys: &[Keys] = &[("↑↓", "saltar"), ("esc", "cerrar")];
    let mut side = if s.found { hints_width(r, keys, scale) } else { r.measure("Sin resultados", Face::Small) };
    if w - side < 160.0 * scale {
        side = 0.0;
    } else if s.found {
        hints(r, keys, x + w - pad, mid, theme, scale);
    } else {
        let sy = (mid - r.line_height(Face::Small) / 2.0).round();
        r.label("Sin resultados", Face::Small, x + w - pad - side, sy, side + 1.0, theme.normal[1].0);
    }

    // Si no cabe se muestra el final, que es donde se escribe.
    let room = w - pad * 2.5 - side;
    let mut text = format!("{}{preedit}", s.text);
    if text.is_empty() {
        r.label("Buscar", Face::Ui, x + pad + 4.0 * scale, ty, room, secondary(theme));
        return caret(r, x + pad, ty, line, theme, scale);
    }
    while r.measure(&text, Face::Ui) > room && !text.is_empty() {
        text.remove(0);
    }
    let used = r.label(&text, Face::Ui, x + pad, ty, room, theme.foreground.0);
    caret(r, x + pad + used, ty, line, theme, scale);
}

/// Parte el texto por palabras en líneas que no pasen de `max`.
pub fn wrap(text: &str, max: f32, mut advance: impl FnMut(char) -> f32) -> Vec<String> {
    let mut out = vec![];
    for paragraph in text.lines() {
        let (mut line, mut width) = (String::new(), 0.0);
        for word in paragraph.split_inclusive(' ') {
            let needed: f32 = word.trim_end().chars().map(&mut advance).sum();
            if width > 0.0 && width + needed > max {
                out.push(std::mem::take(&mut line));
                width = 0.0;
            }
            for c in word.chars() {
                let w = advance(c);
                if width + w > max && !line.is_empty() {
                    if c == ' ' {
                        continue;
                    }
                    out.push(std::mem::take(&mut line));
                    width = 0.0;
                }
                line.push(c);
                width += w;
            }
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_respects_width() {
        let wrap = |text, max| wrap(text, max, |c| c.width().unwrap_or(0) as f32);
        assert_eq!(wrap("uno dos tres", 7.0), ["uno dos", "tres"]);
        assert_eq!(wrap("abcdefgh", 3.0), ["abc", "def", "gh"]);
        assert_eq!(wrap("a\n\nb", 5.0), ["a", "", "b"]);
        assert!(wrap("ñandú 日本語 comando", 6.0).iter().all(|l| l.trim_end().width() <= 6));
    }

    #[test]
    fn palette_covers_every_index() {
        let t = Theme::dark();
        for i in 0..alacritty_terminal::term::color::COUNT {
            palette(&t, i);
        }
        assert_eq!(palette(&t, 16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(palette(&t, 231), Rgb { r: 255, g: 255, b: 255 });
        assert_eq!(palette(&t, NamedColor::Background as usize), t.background.0);
    }
}
