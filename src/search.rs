//! Búsqueda de texto en la pantalla y el historial de un panel.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};

use crate::layout::PaneId;

pub struct Search {
    pub target: PaneId,
    pub text: String,
    pub found: bool,
    regex: Option<RegexSearch>,
}

impl Search {
    pub fn new(target: PaneId) -> Self {
        Self { target, text: String::new(), found: true, regex: None }
    }

    /// Tras cambiar el texto, va a la coincidencia más reciente.
    pub fn update<T: EventListener>(&mut self, term: &mut Term<T>) {
        self.regex = (!self.text.is_empty())
            .then(|| RegexSearch::new(&escape(&self.text)).ok())
            .flatten();
        term.selection = None;
        self.found = self.text.is_empty() || self.step(term, true);
    }

    /// Salta a la coincidencia anterior (`older`) o siguiente y la selecciona,
    /// así la posición se mantiene aunque llegue más texto y ⌘C la copia.
    pub fn step<T: EventListener>(&mut self, term: &mut Term<T>, older: bool) -> bool {
        let Some(regex) = &mut self.regex else { return false };
        let current = term.selection.as_ref().and_then(|s| s.to_range(term));
        let last = Point::new(term.bottommost_line(), term.last_column());
        let (origin, direction, side) = match (current, older) {
            (Some(r), true) => {
                (r.start.sub(term, Boundary::None, 1), Direction::Left, Side::Right)
            },
            (Some(r), false) => (r.end.add(term, Boundary::None, 1), Direction::Right, Side::Left),
            (None, _) => (last, Direction::Left, Side::Right),
        };
        let Some(hit) = term.search_next(regex, origin, direction, side, None) else {
            return false;
        };
        let mut selection = Selection::new(SelectionType::Simple, *hit.start(), Side::Left);
        selection.update(*hit.end(), Side::Right);
        term.selection = Some(selection);
        term.scroll_to_point(*hit.start());
        true
    }

    /// Coincidencias en pantalla, en orden.
    pub fn visible<T>(&mut self, term: &Term<T>) -> Vec<Match> {
        let Some(regex) = &mut self.regex else { return vec![] };
        let top = Line(-(term.grid().display_offset() as i32));
        let start = Point::new(top, Column(0));
        let end = Point::new(top + term.screen_lines() - 1, term.last_column());
        RegexIter::new(start, end, Direction::Right, term, regex).collect()
    }
}

/// Se busca el texto tal cual, no como expresión regular.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Size;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(text: &str) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &Size { cols: 20, lines: 3 }, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut t, text.as_bytes());
        t
    }

    fn search(t: &mut Term<VoidListener>, text: &str) -> Search {
        let mut s = Search::new(1);
        s.text = text.into();
        s.update(t);
        s
    }

    fn line(t: &Term<VoidListener>) -> i32 {
        t.selection.as_ref().unwrap().to_range(t).unwrap().start.line.0
    }

    #[test]
    fn walks_history_and_wraps() {
        // Con 3 líneas visibles, «a1» y «a2» quedan en el historial.
        let mut t = term("a1\r\na2\r\nx\r\na3\r\nz");
        let mut s = search(&mut t, "a");
        assert!(s.found);
        assert_eq!(line(&t), 1);
        assert!(s.step(&mut t, true));
        assert_eq!(line(&t), -1);
        assert!(t.grid().display_offset() > 0);
        assert!(s.step(&mut t, true));
        assert_eq!(line(&t), -2);
        assert!(s.step(&mut t, true));
        assert_eq!(line(&t), 1);
        assert!(s.step(&mut t, false));
        assert_eq!(line(&t), -2);
        assert_eq!(t.selection_to_string().as_deref(), Some("a"));
    }

    #[test]
    fn text_is_literal_and_smart_case() {
        let mut t = term("f(x)* [Ñu] fx");
        assert!(search(&mut t, "f(x)*").found);
        assert!(search(&mut t, "[ñu]").found);
        assert!(!search(&mut t, "[ÑU]").found);
        assert!(!search(&mut t, "f.x").found);
        assert!(t.selection.is_none());
    }

    #[test]
    fn visible_lists_every_match_in_order() {
        let mut t = term("ab ab\r\nab");
        let mut s = search(&mut t, "ab");
        let starts: Vec<_> = s.visible(&t).iter().map(|m| (m.start().line.0, m.start().column.0)).collect();
        assert_eq!(starts, [(0, 0), (0, 3), (1, 0)]);
        assert!(search(&mut t, "").visible(&t).is_empty());
    }
}
