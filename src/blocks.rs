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

/// Lo que zsh cuenta de la línea de órdenes, para las sugerencias.
#[derive(Debug, PartialEq)]
pub enum Shell {
    /// Lo escrito, con el cursor al final. Vacía al empezar un prompt.
    Line(String),
    /// Se está haciendo otra cosa: mover el cursor, buscar con Ctrl+R…
    Busy,
    /// Se lanzó este comando.
    Run(String),
    /// Archivo del historial.
    History(String),
}

/// Comandos de un panel, del más antiguo al más reciente.
pub struct Log {
    /// Impide que la salida de un programa se haga pasar por el prompt.
    pub key: String,
    /// Cambia con cada aviso; mientras no lo haga no hay prompts nuevos.
    pub revision: u64,
    commands: VecDeque<Command>,
}

impl Log {
    pub fn new() -> Self {
        let key = format!("{:016x}", RandomState::new().build_hasher().finish());
        Self { key, revision: 0, commands: VecDeque::new() }
    }

    /// Aviso sobre la línea de órdenes, si lo es.
    pub fn shell(&self, text: &str) -> Option<Shell> {
        let rest = text.strip_prefix(self.key.as_str())?.strip_prefix(' ')?;
        let (kind, value) = rest.split_once(' ').unwrap_or((rest, ""));
        // El valor puede acabar en espacios: «\x1f» marca dónde termina.
        let value = value.rsplit_once('\x1f').map(|v| v.0.to_string());
        Some(match (kind, value) {
            ("linea", Some(v)) => Shell::Line(v),
            ("orden", Some(v)) => Shell::Run(v),
            ("historial", Some(v)) => Shell::History(v),
            ("nada", _) => Shell::Busy,
            _ => return None,
        })
    }

    /// Atiende un aviso del prompt. `false` si el texto no es para Brasa.
    pub fn notice(&mut self, text: &str) -> bool {
        let mut words = text.split_whitespace();
        if words.next() != Some(self.key.as_str()) {
            return false;
        }
        self.revision += 1;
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

/// Agrupa las filas dadas, en orden, hasta `to`.
fn walk<T>(term: &Term<T>, key: &str, rows: impl Iterator<Item = i32>, to: Line) -> Vec<Block> {
    let mut out: Vec<Block> = vec![];
    let mut header = None;
    for line in rows.map(Line) {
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

/// Dónde estaba la cabecera del primer bloque visible. Sin esto, con una salida
/// larga habría que recorrer el historial entero en cada fotograma.
#[derive(Clone, Copy)]
pub struct Anchor {
    /// Aviso y tamaño para los que vale: ambos pueden mover las filas.
    valid: (u64, usize, usize),
    /// `None`: no hay ninguna cabecera.
    header: Option<(Line, u64)>,
    /// Hasta esta fila no hay otra cabecera.
    seen: Line,
    /// No había ninguna otra más abajo, hasta el final.
    last: bool,
}

/// Bloques en pantalla. El primero puede empezar más arriba.
pub fn visible<T>(term: &Term<T>, key: &str, revision: u64, anchor: &mut Option<Anchor>) -> Vec<Block> {
    let offset = term.grid().display_offset();
    let top = Line(-(offset as i32));
    let first = term.topmost_line();
    let header = |l: Line| mark(term, l, key).filter(|m| m.0).map(|m| m.1);
    let climb = |from: Line, until: Line| (until.0..=from.0).rev().map(Line).find_map(|l| Some((l, header(l)?)));

    let valid = (revision, term.columns(), term.screen_lines());
    let known = anchor.filter(|a| a.valid == valid && header(top).is_none());
    let found = match known {
        Some(Anchor { header: None, last: true, .. }) => None,
        Some(Anchor { header: Some((l, id)), seen, .. })
            if l >= first && l <= top && header(l) == Some(id) =>
        {
            climb(top, seen.clamp(l, top) + 1i32).or(Some((l, id)))
        },
        // Llegó más texto y la cabecera subió.
        Some(Anchor { header: Some((l, _)), last: true, .. }) => climb(l.min(top), first),
        _ => climb(top, first),
    };
    // Si ocupa varias filas, empieza en la primera.
    let found = found.map(|(mut l, id)| {
        while l > first && header(l - 1i32) == Some(id) {
            l -= 1i32;
        }
        (l, id)
    });

    let bottom: Line = top + term.screen_lines() - 1;
    // Lo que hay entre la cabecera y la pantalla es salida: no hace falta mirarlo.
    let start = found.map_or(top, |f| f.0);
    let head = start.0..top.0.min(start.0 + 64);
    let out = walk(term, key, head.chain(top.0..=bottom.0), bottom);
    let last = offset == 0 && out.len() == found.is_some() as usize;
    *anchor = Some(Anchor { valid, header: found, seen: top, last });
    out
}

pub fn all<T>(term: &Term<T>, key: &str) -> Vec<Block> {
    let (first, last) = (term.topmost_line(), term.bottommost_line());
    walk(term, key, first.0..=last.0, last)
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
    fn shell_notices_keep_spaces_and_need_the_key() {
        let log = Log::new();
        let say = |t: &str| log.shell(&format!("{} {t}", log.key));
        assert_eq!(say("linea cd \x1f  "), Some(Shell::Line("cd ".into())));
        assert_eq!(say("linea \x1f "), Some(Shell::Line(String::new())));
        assert_eq!(say("orden a\nb\x1f"), Some(Shell::Run("a\nb".into())));
        assert_eq!(say("nada  "), Some(Shell::Busy));
        assert_eq!(say("inicio 3 0"), None);
        assert_eq!(log.shell("otra linea cd\x1f"), None);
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
        assert_eq!(visible(&t, KEY, 0, &mut None)[0].id, 1);
        t.resize(Size { cols: 9, lines: 5 });
        assert_eq!(output(&t, 1, 0), before);
        t.resize(Size { cols: 40, lines: 5 });
        assert_eq!(output(&t, 1, 0), before);
    }

    /// Con memoria o sin ella, el resultado tiene que ser siempre el mismo.
    #[test]
    fn anchor_never_changes_the_result() {
        use alacritty_terminal::grid::Scroll;
        let config = Config { scrolling_history: 60, ..Default::default() };
        let mut t = Term::new(config, &Size { cols: 30, lines: 8 }, VoidListener);
        let mut parser: Processor = Processor::new();
        let (mut anchor, mut revision, mut seed) = (None, 0, 7u32);
        let mut random = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        let mut id = 1;
        parser.advance(&mut t, prompt(id, "").as_bytes());
        for step in 0..10_000 {
            match random(12) {
                0 => {
                    // El comando termina: aviso y prompt nuevo.
                    revision += 1;
                    id += 1;
                    parser.advance(&mut t, format!("\r\n{}", prompt(id, "x")).as_bytes());
                },
                1..=4 => {
                    let rows = "salida\r\n".repeat(random(if step % 9 == 0 { 90 } else { 7 }) as usize);
                    parser.advance(&mut t, format!("\r\n{rows}").as_bytes());
                },
                5 => t.resize(Size { cols: 4 + random(30) as usize, lines: 3 + random(9) as usize }),
                6 => t.scroll_display(Scroll::Bottom),
                7 => parser.advance(&mut t, b"\x1b[H\x1b[2J\x1b[3J"),
                _ => t.scroll_display(Scroll::Delta(random(25) as i32 - 12)),
            }
            let quick = visible(&t, KEY, revision, &mut anchor);
            assert_eq!(quick, visible(&t, KEY, revision, &mut None), "paso {step}");
        }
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
