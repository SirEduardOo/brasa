//! Traduce teclas a los bytes que espera un programa de terminal.

use alacritty_terminal::term::TermMode;
use winit::keyboard::{Key, ModifiersState, NamedKey};

/// `alt_prefix`: Option actúa como Meta en lugar de componer caracteres.
pub fn encode(
    key: &Key,
    text: Option<&str>,
    mods: ModifiersState,
    mode: TermMode,
    alt_prefix: bool,
) -> Option<Vec<u8>> {
    let (shift, ctrl, alt, cmd) =
        (mods.shift_key(), mods.control_key(), mods.alt_key(), mods.super_key());

    if let Key::Named(named) = key
        && let Some(seq) = named_key(*named, shift, ctrl, alt, cmd, mode) {
            return Some(seq);
        }
    if cmd {
        return None;
    }

    if ctrl {
        let c = match key {
            Key::Character(s) => s.chars().next()?,
            Key::Named(NamedKey::Space) => ' ',
            _ => return None,
        };
        let byte = match c.to_ascii_lowercase() {
            c @ 'a'..='z' => c as u8 & 0x1f,
            ' ' | '@' | '2' => 0x00,
            '[' | '3' => 0x1b,
            '\\' | '4' => 0x1c,
            ']' | '5' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '-' | '/' | '7' => 0x1f,
            '?' | '8' => 0x7f,
            _ => return None,
        };
        return Some(if alt { vec![0x1b, byte] } else { vec![byte] });
    }

    let text = text.filter(|t| !t.is_empty() && !t.chars().any(char::is_control))?;
    let mut out = Vec::with_capacity(text.len() + 1);
    if alt && alt_prefix {
        out.push(0x1b);
    }
    out.extend_from_slice(text.as_bytes());
    Some(out)
}

fn named_key(
    key: NamedKey,
    shift: bool,
    ctrl: bool,
    alt: bool,
    cmd: bool,
    mode: TermMode,
) -> Option<Vec<u8>> {
    use NamedKey::*;

    // Atajos de edición habituales de macOS.
    let fixed: Option<&[u8]> = match key {
        ArrowLeft if cmd => Some(b"\x01"),
        ArrowRight if cmd => Some(b"\x05"),
        Backspace if cmd => Some(b"\x15"),
        _ if cmd => return None,
        ArrowLeft if alt && !shift && !ctrl => Some(b"\x1bb"),
        ArrowRight if alt && !shift && !ctrl => Some(b"\x1bf"),
        Backspace if alt => Some(b"\x1b\x7f"),
        Backspace if ctrl => Some(b"\x08"),
        Backspace => Some(b"\x7f"),
        // Lo interpretan como salto de línea sin enviar Claude Code y otros.
        Enter if shift || alt => Some(b"\x1b\r"),
        Enter => Some(b"\r"),
        Tab if shift => Some(b"\x1b[Z"),
        Tab => Some(b"\t"),
        Escape => Some(b"\x1b"),
        _ => None,
    };
    if let Some(seq) = fixed {
        return Some(seq.to_vec());
    }

    let m = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let letter = |c: char, app: bool| {
        if m > 1 {
            format!("\x1b[1;{m}{c}")
        } else if app {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        }
    };
    let tilde = |n: u8| if m > 1 { format!("\x1b[{n};{m}~") } else { format!("\x1b[{n}~") };
    let app = mode.contains(TermMode::APP_CURSOR);
    let seq = match key {
        ArrowUp => letter('A', app),
        ArrowDown => letter('B', app),
        ArrowRight => letter('C', app),
        ArrowLeft => letter('D', app),
        Home => letter('H', app),
        End => letter('F', app),
        F1 => letter('P', true),
        F2 => letter('Q', true),
        F3 => letter('R', true),
        F4 => letter('S', true),
        Insert => tilde(2),
        Delete => tilde(3),
        PageUp => tilde(5),
        PageDown => tilde(6),
        F5 => tilde(15),
        F6 => tilde(17),
        F7 => tilde(18),
        F8 => tilde(19),
        F9 => tilde(20),
        F10 => tilde(21),
        F11 => tilde(23),
        F12 => tilde(24),
        _ => return None,
    };
    Some(seq.into_bytes())
}

/// Prepara texto pegado: sin caracteres de control que puedan cerrar el modo
/// «bracketed paste» o inyectar secuencias.
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    let clean: String = text
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .collect();
    if bracketed {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(key: Key, text: Option<&str>, mods: ModifiersState) -> Option<Vec<u8>> {
        encode(&key, text, mods, TermMode::default(), false)
    }

    #[test]
    fn control_and_text() {
        let c = Key::Character("c".into());
        assert_eq!(enc(c.clone(), Some("c"), ModifiersState::CONTROL), Some(vec![3]));
        assert_eq!(enc(c.clone(), Some("c"), ModifiersState::empty()), Some(b"c".to_vec()));
        assert_eq!(enc(c, Some("c"), ModifiersState::SUPER), None);
        let n = Key::Character("ñ".into());
        assert_eq!(enc(n, Some("ñ"), ModifiersState::empty()), Some("ñ".as_bytes().to_vec()));
    }

    #[test]
    fn option_composes_unless_configured() {
        let at = Key::Character("@".into());
        assert_eq!(enc(at.clone(), Some("@"), ModifiersState::ALT), Some(b"@".to_vec()));
        let meta = encode(&at, Some("@"), ModifiersState::ALT, TermMode::default(), true);
        assert_eq!(meta, Some(b"\x1b@".to_vec()));
    }

    #[test]
    fn arrows_follow_app_cursor_mode() {
        let up = Key::Named(NamedKey::ArrowUp);
        let none = ModifiersState::empty();
        assert_eq!(enc(up.clone(), None, none), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode(&up, None, none, TermMode::APP_CURSOR, false), Some(b"\x1bOA".to_vec()));
        assert_eq!(enc(up, None, ModifiersState::CONTROL), Some(b"\x1b[1;5A".to_vec()));
    }

    #[test]
    fn paste_cannot_escape_brackets() {
        let evil = "ls\x1b[201~\nrm";
        assert_eq!(paste(evil, true), b"\x1b[200~ls[201~\nrm\x1b[201~");
        assert_eq!(paste("a\r\nb", false), b"a\rb");
    }
}
