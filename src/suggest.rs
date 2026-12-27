//! Sugerencias al escribir: la continuación en gris, sacada del historial, y la
//! lista de carpetas y archivos.
//!
//! zsh avisa de lo que hay escrito (ver `assets/zshenv.zsh`). Aquí no se toca el
//! disco salvo en `read_dir` y `History::load`, que se llaman desde otro hilo.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use unicode_width::UnicodeWidthChar;

use crate::macos;

/// Límites para que una carpeta o un historial enormes no se noten.
const MAX_ENTRIES: usize = 5000;
const MAX_HISTORY: usize = 20_000;
const MAX_HISTORY_BYTES: usize = 8 << 20;
const MAX_FOLDERS: usize = 200;
const MAX_RECENT: usize = 4;

/// Comandos cuyo argumento es una carpeta.
const FOLDERS: &[&str] = &["cd", "pushd", "rmdir"];
/// Comandos cuyos argumentos suelen ser archivos. Con los demás, Tab es de zsh,
/// que conoce ramas de git, opciones, etc.
const FILES: &[&str] = &[
    "ls", "cat", "open", "code", "cursor", "vim", "nvim", "vi", "nano", "less", "more", "head",
    "tail", "cp", "mv", "rm", "mkdir", "touch", "bat", "tree", "source", ".", "du", "stat", "file",
    "chmod", "zip", "unzip", "wc", "ln", "diff", "eza", "subl", "zed", "trash", "ql", "qlmanage",
];
/// Se ponen delante de otro comando.
const PREFIXES: &[&str] = &["sudo", "command", "builtin", "noglob", "time", "nohup", "exec"];

/// Minúsculas y sin acentos: `musica` encuentra «Música».
fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let marks = |c: &char| !matches!(c, '\u{300}'..='\u{36f}');
    macos::decompose(s).chars().filter(marks).flat_map(char::to_lowercase).collect()
}

fn safe(s: &str) -> bool {
    !s.chars().any(char::is_control)
}

/// Estado de las sugerencias de un panel.
#[derive(Default)]
pub struct Hint {
    /// Lo escrito; `None` si no se está en el prompt con el cursor al final.
    pub line: Option<String>,
    /// Se enviaron teclas y zsh aún no ha dicho cómo quedó la línea.
    pub stale: bool,
    /// La última tecla escribía, en vez de recorrer el historial.
    pub typed: bool,
    /// Tab espera a que se lea la carpeta.
    pub tab: bool,
    /// Palabra para la que se pidió la lista, o se cerró.
    pub asked: Option<usize>,
    pub dismissed: Option<usize>,
    pub items: Vec<Item>,
    pub selected: Option<usize>,
    /// Continuación que se muestra en gris.
    pub ghost: String,
    pub dir: Option<PathBuf>,
}

impl Hint {
    pub fn clear(&mut self) {
        self.items.clear();
        self.selected = None;
        self.ghost.clear();
    }

    /// Opción que se insertaría: la elegida o, si ya hay algo escrito, la primera.
    pub fn choice(&self) -> Option<usize> {
        let started = || self.line.as_deref().and_then(parse).is_some_and(|w| w.started());
        self.selected.or_else(|| (!self.items.is_empty() && started()).then_some(0))
    }

    pub fn update_ghost(&mut self, history: &History) {
        self.ghost.clear();
        let Some(line) = &self.line else { return };
        if self.items.is_empty() {
            if let Some(dir) = &self.dir {
                self.ghost.push_str(history.rest(line, dir).unwrap_or_default());
            }
        } else if let (Some(i), Some(w)) = (self.choice(), parse(line)) {
            self.ghost.push_str(rest(w.raw, &self.items[i]));
        }
    }
}

// --- Lo que se está escribiendo ---------------------------------------------

/// Última palabra de la línea y el comando al que pertenece.
#[derive(Debug, PartialEq)]
pub struct Word<'a> {
    command: Option<String>,
    /// Tras `>` o `<`.
    redirect: bool,
    /// Dónde empieza en la línea, en bytes.
    pub start: usize,
    /// Tal como está escrita, con comillas y barras inversas.
    pub raw: &'a str,
    /// Su valor, dividido tras la última `/`.
    folder: String,
    base: String,
    /// Final de la carpeta dentro de `raw`.
    cut: usize,
    /// Comilla sin cerrar y dónde se abrió dentro de `raw`.
    quote: Option<(char, usize)>,
    tilde: bool,
}

/// `None` si la última palabra depende de algo que solo sabe la shell.
pub fn parse(line: &str) -> Option<Word<'_>> {
    let mut words: Vec<String> = vec![];
    let mut redirect = false;
    // Palabra actual: dónde empieza, valor, última `/`, y si es incalculable.
    let mut start = None;
    let (mut value, mut slash, mut cut) = (String::new(), 0, 0);
    let mut quote: Option<(char, usize)> = None;
    let (mut escaped, mut opaque) = (false, false);
    for (i, c) in line.char_indices() {
        let open = quote.map(|q| q.0);
        if open.is_none() && !escaped {
            let breaks = matches!(c, ';' | '|' | '&' | '(' | ')' | '\n');
            if breaks || matches!(c, ' ' | '\t' | '<' | '>') {
                if start.take().is_some() {
                    if redirect {
                        redirect = false;
                    } else {
                        words.push(std::mem::take(&mut value));
                    }
                }
                value.clear();
                (slash, cut, opaque) = (0, 0, false);
                if breaks {
                    words.clear();
                }
                redirect = matches!(c, '<' | '>') || redirect && !breaks;
                continue;
            }
        }
        let from = *start.get_or_insert(i);
        if std::mem::take(&mut escaped) {
            // Dentro de comillas dobles la barra solo protege a unos pocos.
            if open == Some('"') && !matches!(c, '"' | '\\' | '$' | '`') {
                value.push('\\');
            }
            value.push(c);
        } else if c == '\\' && open != Some('\'') {
            escaped = true;
            continue;
        } else if open == Some(c) {
            quote = None;
            continue;
        } else if open.is_none() && matches!(c, '\'' | '"') {
            quote = Some((c, i - from));
            continue;
        } else {
            opaque |= open != Some('\'') && matches!(c, '$' | '`');
            opaque |= open.is_none() && matches!(c, '*' | '?' | '[' | '{');
            value.push(c);
        }
        if c == '/' {
            (slash, cut) = (value.len(), i + 1 - from);
        }
    }
    if escaped || opaque {
        return None;
    }
    let start = start.unwrap_or(line.len());
    let raw = &line[start..];
    let assignment = |w: &String| w.split_once('=').is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'));
    let command = words.into_iter().find(|w| !assignment(w) && !PREFIXES.contains(&w.as_str()));
    let base = value.split_off(slash);
    Some(Word { command, redirect, start, raw, folder: value, base, cut, quote, tilde: raw.starts_with('~') })
}

/// Qué se puede ofrecer para una palabra.
#[derive(Debug, PartialEq)]
pub struct Target {
    /// Carpeta que hay que leer.
    pub dir: PathBuf,
    pub only_folders: bool,
    /// `cd`: la lista aparece sola.
    pub navigating: bool,
}

impl Word<'_> {
    pub fn target(&self, cwd: &Path, home: &Path) -> Option<Target> {
        let command = self.command.as_deref();
        let is = |list: &[&str]| !self.redirect && command.is_some_and(|c| list.contains(&c));
        let only_folders = is(FOLDERS);
        let path = !self.folder.is_empty();
        if !path && (self.tilde || self.raw.starts_with('-')) {
            return None;
        }
        if !(only_folders || path || self.redirect || is(FILES)) {
            return None;
        }
        let dir = match self.folder.strip_prefix("~/") {
            Some(rest) if self.tilde => home.join(rest),
            // Carpeta de otro usuario.
            _ if self.tilde => return None,
            _ => cwd.join(&self.folder),
        };
        Some(Target { dir, only_folders, navigating: !self.redirect && matches!(command, Some("cd" | "pushd")) })
    }

    /// Hay algo con lo que comparar.
    pub fn started(&self) -> bool {
        !self.base.is_empty()
    }

    /// La palabra entera si se elige `name`, sin lo que va detrás.
    fn with(&self, name: &str) -> String {
        let mut out = self.raw[..self.cut].to_string();
        match self.quote {
            Some((q, at)) => {
                if at >= self.cut {
                    out.push(q);
                }
                for c in name.chars() {
                    match (q, c) {
                        ('\'', '\'') => out.push_str("'\\''"),
                        ('"', '"' | '\\' | '$' | '`') => out.extend(['\\', c]),
                        _ => out.push(c),
                    }
                }
            },
            None => escape(name, &mut out),
        }
        out
    }

    fn item(&self, entry: &Entry, exact: bool) -> Item {
        let mut text = self.with(&entry.name);
        if entry.folder {
            text.push('/');
        } else {
            text.extend(self.quote.map(|q| q.0));
            text.push(' ');
        }
        Item { label: entry.name.clone(), text, folder: entry.folder, recent: false, exact, close: false }
    }

    /// Opciones, de la más probable a la menos.
    pub fn items(&self, entries: &[Entry], target: &Target, folders: &Folders, home: &Path) -> Vec<Item> {
        let base = fold(&self.base);
        let visited = folders.inside(&target.dir);
        let mut found: Vec<_> = entries
            .iter()
            .filter(|e| e.folder || !target.only_folders)
            // Los ocultos solo si se piden.
            .filter(|e| !e.name.starts_with('.') || self.base.starts_with('.'))
            .filter_map(|e| Some((rank(&e.name, &e.key, &self.base, &base)?, e)))
            .map(|(rank, e)| {
                let seen = visited.get(&e.name).filter(|_| e.folder).copied().unwrap_or(usize::MAX);
                (rank, seen, e)
            })
            .collect();
        found.sort_by(|a, b| (a.0, a.1, &a.2.key).cmp(&(b.0, b.1, &b.2.key)));
        let mut out: Vec<Item> = found
            .into_iter()
            .map(|(rank, _, e)| Item { close: rank <= 1, ..self.item(e, e.key == base) })
            .collect();

        // Carpetas ya visitadas, estén donde estén.
        if target.navigating && self.started() && self.cut == 0 && self.quote.is_none() {
            let near = |p: &Path| p.parent() == Some(target.dir.as_path()) || p == target.dir;
            let recent = folders.list.iter().filter(|p| !near(p)).filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).map(macos::compose).unwrap_or_default();
                rank(&name, &fold(&name), &self.base, &base).is_some_and(|r| r <= 1)
            });
            for path in recent.filter(|p| p.is_dir()).take(MAX_RECENT) {
                let Some(label) = short(path, home) else { continue };
                let mut text = String::new();
                match label.strip_prefix("~/") {
                    Some(rest) => {
                        text.push_str("~/");
                        escape(rest, &mut text);
                    },
                    None => escape(&label, &mut text),
                }
                text.push('/');
                out.push(Item { label, text, folder: true, recent: true, exact: false, close: true });
            }
        }
        out
    }
}

/// `/Users/yo/Dev` → `~/Dev`.
fn short(path: &Path, home: &Path) -> Option<String> {
    let text = match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.to_str()?),
        Err(_) => path.to_str()?.to_string(),
    };
    Some(macos::compose(&text)).filter(|t| safe(t))
}

fn escape(name: &str, out: &mut String) {
    for c in name.chars() {
        if !c.is_alphanumeric() && !"/._-+,:@%".contains(c) && c.is_ascii() {
            out.push('\\');
        }
        out.push(c);
    }
}

/// Cuánto se parece un nombre a lo escrito; menos es mejor.
fn rank(name: &str, key: &str, base: &str, folded: &str) -> Option<u8> {
    if name.starts_with(base) {
        return Some(0);
    }
    if key.starts_with(folded) {
        return Some(1);
    }
    let at = key.match_indices(folded).map(|(i, _)| i);
    let word = |i: usize| key[..i].ends_with(['-', '_', ' ', '.']);
    match at.map(|i| if word(i) { 2 } else { 3 }).min() {
        Some(r) => Some(r),
        // Letras salteadas: `scr` encuentra «sofis-corner-redesign».
        None if folded.chars().count() > 1 => {
            let mut rest = key.chars();
            folded.chars().all(|c| rest.any(|k| k == c)).then_some(4)
        },
        None => None,
    }
}

/// Una opción de la lista.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    /// Sustituye a la palabra entera.
    pub text: String,
    pub folder: bool,
    pub recent: bool,
    /// Ya está escrita entera.
    pub exact: bool,
    /// Empieza por lo escrito.
    pub close: bool,
}

/// Teclas que convierten lo escrito en `new`.
pub fn edit(raw: &str, new: &str) -> Vec<u8> {
    let same: usize = raw.chars().zip(new.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    // zsh borra cada letra junto con sus acentos sueltos.
    let extra = raw[same..].chars().filter(|c| c.width() != Some(0)).count();
    let mut out = vec![0x7f; extra];
    out.extend_from_slice(&new.as_bytes()[same..]);
    out
}

/// Lo que falta por escribir de una opción, si basta con añadir.
pub fn rest<'a>(raw: &str, item: &'a Item) -> &'a str {
    item.text.strip_prefix(raw).unwrap_or_default().trim_end()
}

/// Primera palabra de la continuación, para aceptarla por partes.
pub fn first_word(ghost: &str) -> &str {
    let body = ghost.len() - ghost.trim_start().len();
    let end = ghost[body..].find([' ', '/']).map(|i| body + i + 1);
    &ghost[..end.unwrap_or(ghost.len())]
}

// --- Carpetas ---------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub struct Entry {
    name: String,
    /// Nombre para comparar.
    key: String,
    folder: bool,
}

pub fn read_dir(dir: &Path) -> Vec<Entry> {
    let Ok(list) = std::fs::read_dir(dir) else { return vec![] };
    list.flatten()
        .take(MAX_ENTRIES)
        .filter_map(|e| {
            let name = macos::compose(e.file_name().to_str()?);
            // Un nombre con saltos de línea ejecutaría lo que lleve detrás.
            if !safe(&name) {
                return None;
            }
            let kind = e.file_type().ok()?;
            let folder = kind.is_dir() || kind.is_symlink() && e.path().is_dir();
            Some(Entry { key: fold(&name), name, folder })
        })
        .collect()
}

/// Carpetas visitadas, de la más reciente a la más antigua.
#[derive(Default)]
pub struct Folders {
    list: Vec<PathBuf>,
}

impl Folders {
    pub fn file(home: &Path) -> PathBuf {
        home.join("Library/Application Support/Brasa/carpetas")
    }

    pub fn load(file: &Path) -> Self {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let list = text.lines().filter(|l| l.starts_with('/')).take(MAX_FOLDERS).map(PathBuf::from).collect();
        Self { list }
    }

    /// `false` si ya era la última.
    pub fn visit(&mut self, dir: &Path, home: &Path) -> bool {
        // Un disco externo o de red puede no estar luego.
        let skip = dir == home || dir.parent().is_none() || dir.starts_with("/Volumes");
        if skip || !dir.to_str().is_some_and(safe) || self.list.first().is_some_and(|d| d == dir) {
            return false;
        }
        self.list.retain(|d| d != dir);
        self.list.insert(0, dir.to_path_buf());
        self.list.truncate(MAX_FOLDERS);
        true
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        let lines: Vec<_> = self.list.iter().filter_map(|d| d.to_str()).collect();
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(file, lines.join("\n"))
    }

    /// Las visitadas que están en `dir`, y su orden.
    fn inside(&self, dir: &Path) -> HashMap<String, usize> {
        let here = self.list.iter().enumerate().filter(|(_, d)| d.parent() == Some(dir));
        here.filter_map(|(i, d)| Some((macos::compose(d.file_name()?.to_str()?), i))).collect()
    }
}

// --- Historial --------------------------------------------------------------

/// Comandos anteriores, del más antiguo al más reciente.
#[derive(Default)]
pub struct History {
    saved: Vec<String>,
    /// Los de esta sesión, con la carpeta donde se lanzaron.
    session: Vec<(PathBuf, String)>,
}

impl History {
    /// Lee el historial de zsh.
    pub fn load(file: &Path) -> Vec<String> {
        let data = std::fs::read(file).unwrap_or_default();
        parse_history(&data[data.len().saturating_sub(MAX_HISTORY_BYTES)..])
    }

    pub fn set_saved(&mut self, saved: Vec<String>) {
        self.saved = saved;
    }

    pub fn push(&mut self, dir: &Path, command: &str) {
        // Un espacio delante es la forma habitual de no dejar rastro.
        let command = command.trim_end();
        if command.is_empty() || command.starts_with(' ') || !safe(command) {
            return;
        }
        self.session.retain(|(d, c)| d != dir || c != command);
        self.session.push((dir.to_path_buf(), command.into()));
        if self.session.len() > MAX_HISTORY {
            self.session.remove(0);
        }
    }

    /// Lo que falta del último comando que empieza así, mejor si fue aquí.
    pub fn rest(&self, line: &str, dir: &Path) -> Option<&str> {
        if line.trim().is_empty() {
            return None;
        }
        let rest = |c: &'_ String| c.len() > line.len() && c.starts_with(line);
        let here = self.session.iter().rev().filter(|(d, _)| d == dir).map(|(_, c)| c).find(|c| rest(c));
        // Un `cd` relativo de otra carpeta seguramente no existe en esta.
        let anywhere = |c: &&String| match c.strip_prefix("cd ") {
            Some(to) => to.starts_with(['/', '~']),
            None => true,
        };
        let session = self.session.iter().rev().map(|(_, c)| c);
        let found = here.or_else(|| session.chain(self.saved.iter().rev()).filter(anywhere).find(|c| rest(c)))?;
        Some(&found[line.len()..])
    }
}

fn parse_history(data: &[u8]) -> Vec<String> {
    // zsh guarda algunos bytes como 0x83 seguido del byte cambiado.
    let mut plain = Vec::with_capacity(data.len());
    let mut bytes = data.iter();
    while let Some(&b) = bytes.next() {
        plain.push(if b == 0x83 { bytes.next().map_or(b, |n| n ^ 32) } else { b });
    }
    let mut out = vec![];
    let mut seen = HashSet::new();
    let mut continued = false;
    for line in plain.split(|&b| b == b'\n') {
        // Los comandos de varias líneas no caben en una sugerencia.
        let part = std::mem::replace(&mut continued, line.ends_with(b"\\"));
        if part || continued {
            continue;
        }
        let Ok(mut text) = std::str::from_utf8(line) else { continue };
        // Formato extendido: «: 1700000000:0;comando».
        if let Some((_, command)) = text.strip_prefix(": ").and_then(|t| t.split_once(';')) {
            text = command;
        }
        let text = text.trim_end();
        if !text.is_empty() && !text.starts_with(' ') && safe(text) {
            out.push(text.to_string());
        }
    }
    // De los repetidos queda el último.
    let mut i = out.len();
    out.reverse();
    out.retain(|c| {
        i -= 1;
        seen.len() < MAX_HISTORY && seen.insert(c.clone())
    });
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/Users/yo";

    fn entries(names: &[&str]) -> Vec<Entry> {
        let entry = |n: &&str| {
            let name = n.trim_end_matches('/');
            Entry { name: name.into(), key: fold(name), folder: n.ends_with('/') }
        };
        names.iter().map(entry).collect()
    }

    fn texts(line: &str, names: &[&str]) -> Vec<String> {
        let w = parse(line).unwrap();
        let t = w.target(Path::new("/x"), Path::new(HOME)).unwrap();
        w.items(&entries(names), &t, &Folders::default(), Path::new(HOME)).into_iter().map(|i| i.text).collect()
    }

    fn dir(line: &str) -> Option<PathBuf> {
        Some(parse(line)?.target(Path::new("/x"), Path::new(HOME))?.dir)
    }

    #[test]
    fn finds_the_folder_to_read() {
        let is = |line, d: &str| assert_eq!(dir(line), Some(PathBuf::from(d)), "{line}");
        is("cd ", "/x");
        is("cd Dev/bra", "/x/Dev/");
        is("cd ~/Dev/", "/Users/yo/Dev/");
        is("cd /us", "/");
        is("cd ../", "/x/../");
        is("cd Mis\\ cosas/a", "/x/Mis cosas/");
        is("cd \"Mis cosas/a", "/x/Mis cosas/");
        is("make && cd a", "/x");
        is("sudo cat b", "/x");
        is("A=1 ls b", "/x");
        is("git add src/ma", "/x/src/");
        is("echo hola > no", "/x");
        is("./tar", "/x/./");
        for none in ["", "gi", "git ch", "cd -", "cd ~", "cd ~otro/x", "cd $HOME/", "ls *.r", "cd a\\", "echo a; b"] {
            assert_eq!(dir(none), None, "{none}");
        }
    }

    #[test]
    fn only_cd_opens_by_itself() {
        let t = |l| parse(l).unwrap().target(Path::new("/x"), Path::new(HOME)).unwrap();
        assert!(t("cd a").navigating && t("cd a").only_folders);
        assert!(!t("ls a").navigating && !t("ls a").only_folders);
        assert!(t("rmdir a").only_folders && !t("rmdir a").navigating);
    }

    #[test]
    fn orders_and_filters() {
        let all = ["Zeta/", "dev/", "Descargas/", "nota.txt", ".git/", "mi-dev/"];
        assert_eq!(texts("cd ", &all), ["Descargas/", "dev/", "mi-dev/", "Zeta/"]);
        assert_eq!(texts("cd de", &all), ["dev/", "Descargas/", "mi-dev/"]);
        assert_eq!(texts("cd .", &all), [".git/"]);
        assert_eq!(texts("ls no", &all), ["nota.txt "]);
        assert_eq!(texts("cd musica", &["Música/"]), ["Música/"]);
        assert_eq!(texts("cd scr", &["sofis-corner-redesign/"]), ["sofis-corner-redesign/"]);
        assert!(texts("cd xyz", &all).is_empty());
    }

    #[test]
    fn protects_special_names() {
        assert_eq!(texts("cd Mi", &["Mi casa/"]), ["Mi\\ casa/"]);
        assert_eq!(texts("cd \"Mi c", &["Mi casa/"]), ["\"Mi casa/"]);
        assert_eq!(texts("cat 'a b", &["a b.txt"]), ["'a b.txt' "]);
        assert_eq!(texts("cat x", &["x;rm -rf $HOME"]), ["x\\;rm\\ -rf\\ \\$HOME "]);
        assert_eq!(texts("cd a/b", &["b(1)/"]), ["a/b\\(1\\)/"]);
        // Lo escrito se vuelve a leer igual.
        for name in ["a b", "a'b", "a\"b", "a$b", "a`b", "a\\b", "~a", "#a", "ñ (1)", "a&b", "a*b", "a!b"] {
            for open in ["", "'", "\""] {
                let line = format!("ls {open}");
                let text = parse(&line).unwrap().with(name);
                let line = format!("ls {text}");
                let w = parse(&line).unwrap();
                if open == "'" && name.contains('\'') { continue }
                assert_eq!(w.base, name, "{line}");
            }
        }
    }

    #[test]
    fn edits_only_what_changes() {
        assert_eq!(edit("De", "Dev/"), b"v/");
        assert_eq!(edit("de", "Dev/"), b"\x7f\x7fDev/");
        assert_eq!(edit("cancio", "canción/"), "\x7fón/".as_bytes());
        assert_eq!(edit("e\u{301}", "x"), b"\x7fx");
        assert_eq!(first_word(" commit -m"), " commit ");
        assert_eq!(first_word("ev/brasa/"), "ev/");
        assert_eq!(first_word("tatus"), "tatus");
    }

    #[test]
    fn remembers_folders() {
        let home = Path::new(HOME);
        let mut f = Folders::default();
        assert!(f.visit(Path::new("/tmp/a"), home) && f.visit(Path::new("/tmp/b"), home));
        assert!(!f.visit(Path::new("/tmp/b"), home) && !f.visit(home, home));
        assert!(!f.visit(Path::new("/Volumes/usb"), home) && !f.visit(Path::new("/tmp/a\nb"), home));
        assert!(f.visit(Path::new("/tmp/a"), home));
        assert_eq!(f.list, [Path::new("/tmp/a"), Path::new("/tmp/b")]);
        assert_eq!(short(Path::new("/Users/yo/Dev"), home).as_deref(), Some("~/Dev"));
        // Entre las de aquí, primero las visitadas.
        let w = parse("cd ").unwrap();
        let t = w.target(Path::new("/tmp"), home).unwrap();
        let first = w.items(&entries(&["a/", "b/", "c/"]), &t, &f, home);
        assert_eq!(first.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        f.visit(Path::new("/tmp/c"), home);
        assert_eq!(w.items(&entries(&["a/", "b/", "c/"]), &t, &f, home)[0].label, "c");
        // Una carpeta visitada sale desde cualquier sitio.
        let mut f = Folders::default();
        f.visit(Path::new("/usr/bin"), home);
        let w = parse("cd bi").unwrap();
        let t = w.target(Path::new("/x"), home).unwrap();
        let items = w.items(&[], &t, &f, home);
        assert!(items.len() == 1 && items[0].recent && items[0].text == "/usr/bin/");
    }

    #[test]
    fn history_prefers_this_folder() {
        let (a, b) = (Path::new("/a"), Path::new("/b"));
        let mut h = History::default();
        h.set_saved(parse_history(b": 17:0;git pull\nls\nfor x\\\ndone\n secreto\necho \x83\xe3\x83\x91\ngit pull\ncd rel\ncd ~/abs\n"));
        assert_eq!(h.saved.len(), 5);
        assert!(h.saved.contains(&"echo ñ".into()), "{:?}", h.saved);
        assert_eq!(h.rest("git p", a), Some("ull"));
        h.push(a, "git push");
        h.push(b, "git prune");
        assert_eq!(h.rest("git p", a), Some("ush"));
        assert_eq!(h.rest("git p", b), Some("rune"));
        assert_eq!(h.rest("cd ", a), Some("~/abs"));
        h.push(a, "cd rel");
        assert_eq!(h.rest("cd r", a), Some("el"));
        assert_eq!(h.rest("cd r", b), None);
        h.push(a, " token");
        assert_eq!((h.rest(" ", a), h.rest("git push", a), h.rest(" t", a)), (None, None, None));
    }
}
