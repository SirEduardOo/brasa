//! Bloques: cada comando con su salida, su duración y su resultado.
//!
//! El prompt de Brasa (`assets/zshenv.zsh`) marca sus celdas con enlaces
//! `brasa:clave:tipo:número`. Al vivir en la cuadrícula, las marcas siguen al
//! texto cuando se desplaza, cambia de ancho o se borra.

use std::collections::VecDeque;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;

const MAX_COMMANDS: usize = 2000;

pub struct Command {
    id: u64,
    pub started: Instant,
    /// Saltos de línea dentro del propio comando.
    breaks: usize,
    /// Duración y código de salida, cuando termina.
    pub end: Option<(Duration, i32)>,
}

impl Command {
    /// Ctrl+C (130) y Ctrl+Z (146) son decisiones del usuario, no fallos.
    pub fn failed(&self) -> bool {
        self.end.is_some_and(|(_, code)| !matches!(code, 0 | 130 | 146))
    }

    pub fn outcome(&self) -> Option<String> {
        Some(match self.end?.1 {
            0 => return None,
            126 => "Sin permiso para ejecutarlo".into(),
            127 => "No existe el comando".into(),
            130 => "Interrumpido".into(),
            146 => "En pausa".into(),
            code => format!("Falló, código {code}"),
        })
    }
}

/// Comandos de un panel, del más antiguo al más reciente.
pub struct Log {
    /// Impide que la salida de un programa se haga pasar por el prompt.
    pub key: String,
    commands: VecDeque<Command>,
}

impl Log {
    pub fn new() -> Self {
        let key = format!("{:016x}", RandomState::new().build_hasher().finish());
        Self { key, commands: VecDeque::new() }
    }

    /// Atiende un aviso del prompt. `false` si el texto no es para Brasa.
    pub fn notice(&mut self, text: &str) -> bool {
        let mut words = text.split_whitespace();
        if words.next() != Some(self.key.as_str()) {
            return false;
        }
        let kind = words.next();
        let mut number = || words.next().and_then(|n| n.parse::<u64>().ok());
        let (Some(id), Some(value)) = (number(), number()) else { return true };
        let last = self.commands.back_mut();
        match kind {
            Some("inicio") if last.as_ref().is_none_or(|c| c.id < id) => {
                if self.commands.len() == MAX_COMMANDS {
                    self.commands.pop_front();
                }
                self.commands.push_back(Command {
                    id,
                    started: Instant::now(),
                    breaks: value as usize,
                    end: None,
                });
            },
            Some("fin") => {
                if let Some(c) = last.filter(|c| c.id == id && c.end.is_none()) {
                    c.end = Some((c.started.elapsed(), value as i32));
                }
            },
            _ => {},
        }
        true
    }

    pub fn get(&self, id: u64) -> Option<&Command> {
        self.commands.binary_search_by_key(&id, |c| c.id).ok().map(|i| &self.commands[i])
    }

    /// Último comando lanzado, si falló.
    pub fn last_failed(&self) -> Option<u64> {
        self.commands.back().filter(|c| c.failed()).map(|c| c.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Block {
    pub id: u64,
    /// Primera fila: carpeta y rama.
    pub top: Line,
    /// Fila del `❯`.
    pub prompt: Line,
    /// Última fila, sin la línea en blanco que lo separa del siguiente.
    pub end: Line,
}

/// Marca de una fila: si es la cabecera (y no el `❯`) y número de bloque.
fn mark<T>(term: &Term<T>, line: Line, key: &str) -> Option<(bool, u64)> {
    let link = term.grid()[line][Column(0)].hyperlink()?;
    let (kind, id) = link.uri().strip_prefix("brasa:")?.strip_prefix(key)?.strip_prefix(':')?.split_once(':')?;
    Some((kind == "p", id.parse().ok()?))
}

fn blank<T>(term: &Term<T>, line: Line) -> bool {
    let row = &term.grid()[line];
    (0..term.columns()).all(|c| matches!(row[Column(c)].c, ' ' | '\t'))
}

fn walk<T>(term: &Term<T>, key: &str, from: Line, to: Line) -> Vec<Block> {
    let mut out: Vec<Block> = vec![];
    let mut header = None;
    for line in (from.0..=to.0).map(Line) {
        let found = mark(term, line, key);
        match found {
            // Una carpeta larga puede ocupar varias filas seguidas.
            Some((true, id)) if header != Some(id) => {
                if let Some(b) = out.last_mut() {
                    let gap = line - 1i32;
                    b.end = if gap > b.prompt && blank(term, gap) { gap - 1i32 } else { gap };
                }
                out.push(Block { id, top: line, prompt: line, end: to });
            },
            Some((false, id)) => {
                if let Some(b) = out.last_mut().filter(|b| b.id == id && b.prompt == b.top) {
                    b.prompt = line;
                }
            },
            _ => {},
        }
        header = found.filter(|f| f.0).map(|f| f.1);
    }
    out
}

/// Bloques en pantalla. El primero puede empezar más arriba.
pub fn visible<T>(term: &Term<T>, key: &str) -> Vec<Block> {
    let top = Line(-(term.grid().display_offset() as i32));
    let header = |l: Line| mark(term, l, key).filter(|m| m.0).map(|m| m.1);
    let mut from = top;
    while from > term.topmost_line() && header(from).is_none() {
        from -= 1i32;
    }
    while from > term.topmost_line() && header(from).is_some() && header(from - 1i32) == header(from) {
        from -= 1i32;
    }
    walk(term, key, from, top + term.screen_lines() - 1)
}

pub fn all<T>(term: &Term<T>, key: &str) -> Vec<Block> {
    walk(term, key, term.topmost_line(), term.bottommost_line())
}

/// Primera fila de la salida: tras el comando, que puede ocupar varias.
pub fn output_start<T>(term: &Term<T>, b: &Block, c: &Command) -> Line {
    let mut line = b.prompt;
    let mut left = c.breaks + 1;
    while line <= b.end {
        let wraps = term.grid()[line][term.last_column()].flags.contains(Flags::WRAPLINE);
        line += 1i32;
        left -= !wraps as usize;
        if left == 0 {
            break;
        }
    }
    line
}

/// Texto desde una fila hasta el final del bloque.
pub fn text<T>(term: &Term<T>, from: Line, b: &Block) -> String {
    if from > b.end {
        return String::new();
    }
    let text = term.bounds_to_string(Point::new(from, Column(0)), Point::new(b.end, term.last_column()));
    text.trim_end().to_string()
}

/// Tiempo legible. Vacío si fue instantáneo.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0 if d.as_millis() < 100 => String::new(),
        0..=9 => format!("{:.1} s", (d.as_millis() / 100) as f32 / 10.0),
        10..=59 => format!("{s} s"),
        60..=3599 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, s / 60 % 60),
    }
}

/// Tiempo de un comando en marcha y cuánto falta para que cambie.
pub fn running(d: Duration) -> (String, Duration) {
    let s = d.as_secs();
    let (text, step) = match s {
        0 => (String::new(), 1),
        1..=59 => (format!("{s} s"), 1),
        60..=3599 => (format!("{} min", s / 60), 60),
        _ => (format!("{} h {} min", s / 3600, s / 60 % 60), 60),
    };
    (text, Duration::from_secs((s / step + 1) * step) - d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Size;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    const KEY: &str = "k";

    fn prompt(id: u64, command: &str) -> String {
        let gap = if id > 1 { "\r\n" } else { "" };
        format!(
            "{gap}\x1b]8;;brasa:k:p:{id}\x07~/dev\x1b]8;;\x07\r\n\
             \x1b]8;;brasa:k:c:{id}\x07❯\x1b]8;;\x07 {command}"
        )
    }

    fn term(cols: usize, lines: usize, text: &str) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &Size { cols, lines }, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut t, text.as_bytes());
        t
    }

    fn command(breaks: usize) -> Command {
        Command { id: 1, started: Instant::now(), breaks, end: None }
    }

    fn output(t: &Term<VoidListener>, id: u64, breaks: usize) -> String {
        let b = all(t, KEY).into_iter().find(|b| b.id == id).unwrap();
        text(t, output_start(t, &b, &command(breaks)), &b)
    }

    #[test]
    fn splits_commands_and_output() {
        let s = prompt(1, "ls\r\na\r\n\r\nb\r\n") + &prompt(2, "true\r\n") + &prompt(3, "");
        let t = term(30, 20, &s);
        let ids: Vec<_> = all(&t, KEY).iter().map(|b| (b.id, b.top.0, b.prompt.0, b.end.0)).collect();
        assert_eq!(ids, [(1, 0, 1, 4), (2, 6, 7, 7), (3, 9, 10, 19)]);
        assert_eq!(output(&t, 1, 0), "a\n\nb");
        assert_eq!(output(&t, 2, 0), "");
    }

    #[test]
    fn long_and_multiline_commands_are_not_output() {
        let s = prompt(1, "echo uno dos tres cuatro\r\nsalida\r\n") + &prompt(2, "a\r\nb\r\nfin\r\n") + &prompt(3, "");
        let t = term(12, 30, &s);
        assert_eq!(output(&t, 1, 0), "salida");
        assert_eq!(output(&t, 2, 1), "fin");
    }

    #[test]
    fn survives_scroll_and_resize() {
        let long: String = (0..12).map(|n| format!("fila {n} con texto\r\n")).collect();
        let s = prompt(1, &format!("x\r\n{long}")) + &prompt(2, "");
        let mut t = term(30, 5, &s);
        let before = output(&t, 1, 0);
        assert!(before.starts_with("fila 0") && before.ends_with("fila 11 con texto"));
        // Con la cabecera fuera de la vista, el bloque se sigue reconociendo.
        t.scroll_display(alacritty_terminal::grid::Scroll::Delta(4));
        assert_eq!(visible(&t, KEY)[0].id, 1);
        t.resize(Size { cols: 9, lines: 5 });
        assert_eq!(output(&t, 1, 0), before);
        t.resize(Size { cols: 40, lines: 5 });
        assert_eq!(output(&t, 1, 0), before);
    }

    #[test]
    fn ignores_foreign_marks() {
        let t = term(30, 5, "\x1b]8;;brasa:otra:p:1\x07~\x1b]8;;\x07\r\n\x1b]8;;https://a.mx\x07x\x1b]8;;\x07");
        assert!(all(&t, KEY).is_empty());
        let mut log = Log::new();
        assert!(!log.notice("texto copiado por un programa"));
        assert!(log.commands.is_empty());
    }

    #[test]
    fn log_tracks_results() {
        let mut log = Log::new();
        let k = log.key.clone();
        assert!(log.notice(&format!("{k} inicio 3 0  ")));
        assert!(log.get(3).unwrap().end.is_none());
        assert!(log.notice(&format!("{k} fin 3 1")));
        assert_eq!(log.last_failed(), Some(3));
        // Un aviso repetido no cambia nada.
        log.notice(&format!("{k} fin 3 0"));
        assert!(log.get(3).unwrap().failed());
        log.notice(&format!("{k} inicio 5 0"));
        log.notice(&format!("{k} fin 5 130"));
        assert_eq!(log.last_failed(), None);
        assert!(log.get(4).is_none());
        for id in 6..6 + MAX_COMMANDS as u64 {
            log.notice(&format!("{k} inicio {id} 0"));
        }
        assert_eq!(log.commands.len(), MAX_COMMANDS);
    }

    #[test]
    fn durations() {
        let ms = Duration::from_millis;
        assert_eq!(duration(ms(40)), "");
        assert_eq!(duration(ms(1290)), "1.2 s");
        assert_eq!(duration(ms(125_000)), "2 min 5 s");
        assert_eq!(running(ms(300)), (String::new(), ms(700)));
        assert_eq!(running(ms(61_000)), ("1 min".into(), ms(59_000)));
    }
}
