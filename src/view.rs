//! Qué se dibuja: paneles, pestañas y asistente.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::search::Match;
use alacritty_terminal::term::{TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::ai::{self, Suggestion};
use crate::config::Theme;
use crate::layout::Rect;
use crate::pane::Pane;
use crate::render::{Face, Renderer};
use crate::search::Search;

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
    let block = cursor.shape == CursorShape::Block && s.focused && s.active;
    let cursor_color = resolve(theme, colors, Color::Named(NamedColor::Cursor));

    // Primero los fondos, uniendo celdas contiguas; los glifos van encima.
    let mut run: Option<(Rect, Rgb)> = None;
    let mut next_match = 0;
    let mut cells = Vec::with_capacity(p.size.cols * p.size.lines / 2);
    for cell in content.display_iter {
        let Some(v) = point_to_viewport(offset, cell.point).filter(|v| v.line < p.size.lines)
        else {
            continue;
        };
        let flags = cell.flags;
        let mut fg = resolve(theme, colors, cell.fg);
        let mut bg = resolve(theme, colors, cell.bg);
        if flags.contains(Flags::INVERSE) {
            (fg, bg) = (bg, fg);
        }
        if flags.contains(Flags::DIM) {
            fg = mix(fg, bg, 0.35);
        }
        if content.selection.is_some_and(|sel| sel.contains(cell.point)) {
            bg = theme.selection.0;
        }
        while s.matches.get(next_match).is_some_and(|m| *m.end() < cell.point) {
            next_match += 1;
        }
        if let Some(m) = s.matches.get(next_match).filter(|m| m.contains(&cell.point)) {
            // La coincidencia actual es la que está seleccionada.
            let current = content.selection.is_some_and(|sel| sel.start == *m.start());
            let base = theme.background.0;
            (fg, bg) = if current {
                (base, theme.accent.0)
            } else {
                (theme.foreground.0, mix(base, theme.accent.0, 0.35))
            };
        }
        let (x, y) = at(v.line, v.column.0);
        if bg != default_bg {
            match &mut run {
                Some((rect, c)) if *c == bg && rect.y == y && rect.x + rect.w == x => rect.w += m.w,
                _ => {
                    if let Some((rect, c)) = run.replace((Rect { x, y, w: m.w, h: m.h }, bg)) {
                        r.rect(rect, c, 1.0, 0.0);
                    }
                },
            }
        }
        if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        if block && cursor_at == Some(v) {
            fg = default_bg;
        }
        let lines = Flags::ALL_UNDERLINES | Flags::STRIKEOUT;
        let visible = cell.c != ' ' && cell.c != '\t' && !flags.contains(Flags::HIDDEN);
        if visible || flags.intersects(lines) {
            let ul = cell.underline_color().map_or(fg, |c| resolve(theme, colors, c));
            cells.push((x, y, visible.then_some(cell.c), fg, ul, flags, cell.zerowidth()));
        }
    }
    if let Some((rect, c)) = run {
        r.rect(rect, c, 1.0, 0.0);
    }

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
            match cursor.shape {
                CursorShape::Beam => bar(x, y, t, m.h),
                CursorShape::Underline => bar(x, y + m.h - t, w, t),
                _ => bar(x, y, w, m.h),
            }
        }
    }

    for (x, y, ch, fg, ul, flags, zero) in cells {
        let face = match (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)) {
            (true, true) => Face::BoldItalic,
            (true, false) => Face::Bold,
            (false, true) => Face::Italic,
            _ => Face::Regular,
        };
        if let Some(ch) = ch {
            r.glyph(ch, face, x, y, fg, 1.0);
            // Los selectores de variación no tienen glifo propio.
            for &z in zero.into_iter().flatten().filter(|z| z.width() == Some(0)) {
                if !matches!(z, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}') {
                    r.glyph(z, face, x, y, fg, 1.0);
                }
            }
        }
        let w = if flags.contains(Flags::WIDE_CHAR) { m.w * 2.0 } else { m.w };
        if flags.intersects(Flags::ALL_UNDERLINES) {
            r.rect(Rect { x, y: y + m.underline, w, h: m.line }, ul, 1.0, 0.0);
        }
        if flags.contains(Flags::STRIKEOUT) {
            r.rect(Rect { x, y: y + m.strikeout, w, h: m.line }, fg, 1.0, 0.0);
        }
    }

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
    drop(term);

    if !s.focused {
        r.rect(p.rect, theme.background.0, 0.4, 0.0);
    }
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

/// Asistente: tarjeta sobre la parte inferior de la ventana.
pub fn panel(r: &mut Renderer, panel: &Panel, preedit: &str, theme: &Theme, scale: f32) {
    let (win_w, win_h) = r.size();
    let m = r.ui;
    let (fg, bg, accent) = (theme.foreground.0, theme.background.0, theme.accent.0);
    let dim = mix(fg, bg, 0.45);
    let danger = theme.normal[1].0;
    let line_h = (m.h * 1.35).round();
    let pad = (14.0 * scale).round();
    let w = (720.0 * scale).min(win_w - 32.0 * scale).max(m.w * 10.0).round();
    let cols = ((w - pad * 2.0) / m.w) as usize;
    let max_lines = (((win_h * 0.6) / line_h) as usize).max(3);

    let mut lines: Vec<(String, Rgb)> = vec![];
    let (title, hint) = match panel {
        Panel::Input(text) => {
            let wrapped = wrap(&format!("{text}{preedit}▏"), cols);
            let skip = wrapped.len().saturating_sub(max_lines);
            lines.extend(wrapped.into_iter().skip(skip).map(|l| (l, fg)));
            ("¿Qué comando necesitas?", "↵ preguntar   esc cerrar")
        },
        Panel::Loading { label, since } => {
            let n = (since.elapsed().as_millis() / 120) as usize;
            let bar: String = (0..5).map(|i| if i == n % 5 { '●' } else { '·' }).collect();
            lines.push((bar, accent));
            (*label, "esc cancelar")
        },
        Panel::Suggest(s) => {
            let ok = ai::insertable(&s.command).is_some();
            if !s.command.trim().is_empty() {
                lines.extend(wrap(&s.command, cols).into_iter().map(|l| (l, accent)));
            }
            if s.destructive {
                lines.push(("Cuidado: puede borrar o sobrescribir datos.".into(), danger));
            }
            lines.extend(wrap(&s.explanation, cols).into_iter().map(|l| (l, dim)));
            match (ok, s.command.trim().is_empty()) {
                (true, _) => ("Comando sugerido", "↵ insertar sin ejecutar   ⌘C copiar   esc cerrar"),
                (_, false) => ("Comando sugerido (varias líneas)", "⌘C copiar   esc cerrar"),
                _ => ("Sin comando", "esc cerrar"),
            }
        },
        Panel::Text { text, scroll } => {
            let wrapped = wrap(text, cols);
            let start = (*scroll).min(wrapped.len().saturating_sub(max_lines));
            lines.extend(wrapped.into_iter().skip(start).take(max_lines).map(|l| (l, fg)));
            ("Explicación", "↑↓ desplazar   ⌘C copiar   esc cerrar")
        },
        Panel::Error(e) => {
            lines.extend(wrap(e, cols).into_iter().take(max_lines).map(|l| (l, fg)));
            ("Algo falló", "esc cerrar")
        },
        Panel::Confirm { running, all } => {
            let text = format!("Sigue en ejecución: {}. Se detendrá al cerrar.", running.join(", "));
            lines.extend(wrap(&text, cols).into_iter().take(max_lines).map(|l| (l, fg)));
            if *all {
                ("¿Salir de Brasa?", "↵ salir   esc cancelar")
            } else {
                ("¿Cerrar este panel?", "↵ cerrar   esc cancelar")
            }
        },
    };

    let h = pad * 2.0 + line_h * (lines.len() as f32 + 1.0) + pad * 0.5;
    let x = ((win_w - w) / 2.0).round();
    let y = (win_h - h - 16.0 * scale).round();
    let radius = 10.0 * scale;
    let edge = scale.round();
    let border = if matches!(panel, Panel::Error(_)) { danger } else { mix(bg, fg, 0.25) };
    let outer = Rect { x: x - edge, y: y - edge, w: w + edge * 2.0, h: h + edge * 2.0 };
    r.rect(outer, border, 1.0, radius + edge);
    r.rect(Rect { x, y, w, h }, mix(bg, fg, 0.06), 1.0, radius);

    let tx = x + pad;
    let mut ty = y + pad;
    let inner = w - pad * 2.0;
    let used = r.label(title, tx, ty, inner, fg, 1.0);
    let hint_w = hint.width() as f32 * m.w;
    if used + hint_w + m.w * 2.0 < inner {
        r.label(hint, x + w - pad - hint_w, ty, hint_w + 1.0, dim, 1.0);
    }
    ty += line_h + pad * 0.5;
    for (text, color) in &lines {
        r.label(text, tx, ty, inner + 1.0, *color, 1.0);
        ty += line_h;
    }
}

/// Barra de búsqueda en la esquina superior derecha del panel.
pub fn search_bar(r: &mut Renderer, pane: Rect, s: &Search, preedit: &str, theme: &Theme, scale: f32) {
    let m = r.ui;
    let (fg, bg) = (theme.foreground.0, theme.background.0);
    let (hint, hint_color) = if s.found {
        ("↑↓ saltar  esc", mix(fg, bg, 0.45))
    } else {
        ("Sin resultados", theme.normal[1].0)
    };
    let pad = (10.0 * scale).round();
    let hint_w = hint.width() as f32 * m.w;
    let w = (380.0 * scale).min(pane.w).round();
    let h = (m.h + pad * 1.4).round();
    let (x, y) = ((pane.x + pane.w - w).round(), pane.y);
    let edge = scale.round();
    let outer = Rect { x: x - edge, y: y - edge, w: w + edge * 2.0, h: h + edge * 2.0 };
    r.rect(outer, mix(bg, fg, 0.25), 1.0, 8.0 * scale + edge);
    r.rect(Rect { x, y, w, h }, mix(bg, fg, 0.06), 1.0, 8.0 * scale);

    let ty = (y + (h - m.h) / 2.0).round();
    let show_hint = w > hint_w + pad * 2.0 + m.w * 14.0;
    let room = w - pad * 2.0 - if show_hint { hint_w + m.w } else { 0.0 };
    // Si no cabe se muestra el final, que es donde se escribe.
    let cols = (room / m.w) as usize;
    let mut text = format!("{}{preedit}▏", s.text);
    while text.width() > cols && !text.is_empty() {
        text.remove(0);
    }
    r.label(&text, x + pad, ty, room + 1.0, fg, 1.0);
    if show_hint {
        r.label(hint, x + w - pad - hint_w, ty, hint_w + 1.0, hint_color, 1.0);
    }
}

/// Parte el texto en líneas de como máximo `cols` columnas, por palabras.
pub fn wrap(text: &str, cols: usize) -> Vec<String> {
    let cols = cols.max(1);
    let mut out = vec![];
    for paragraph in text.lines() {
        let (mut line, mut width) = (String::new(), 0);
        for word in paragraph.split_inclusive(' ') {
            if width > 0 && width + word.trim_end().width() > cols {
                out.push(std::mem::take(&mut line));
                width = 0;
            }
            for c in word.chars() {
                let w = c.width().unwrap_or(0);
                if width + w > cols {
                    if c == ' ' {
                        continue;
                    }
                    out.push(std::mem::take(&mut line));
                    width = 0;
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
        assert_eq!(wrap("uno dos tres", 7), ["uno dos", "tres"]);
        assert_eq!(wrap("abcdefgh", 3), ["abc", "def", "gh"]);
        assert_eq!(wrap("a\n\nb", 5), ["a", "", "b"]);
        assert!(wrap("ñandú 日本語 comando", 6).iter().all(|l| l.trim_end().width() <= 6));
    }

    #[test]
    fn palette_covers_every_index() {
        let t = Theme::default();
        for i in 0..alacritty_terminal::term::color::COUNT {
            palette(&t, i);
        }
        assert_eq!(palette(&t, 16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(palette(&t, 231), Rgb { r: 255, g: 255, b: 255 });
        assert_eq!(palette(&t, NamedColor::Background as usize), t.background.0);
    }
}
