//! Finding text in the screen and history.

use alacritty_terminal::{
    grid::Dimensions,
    index::{Boundary, Direction, Point, Side},
    selection::{Selection, SelectionType},
    term::search::{Match, RegexSearch},
};

use crate::Terminal;

/// The current find: its text, compiled, and the match last shown.
pub(crate) struct Search {
    query: String,
    regex: RegexSearch,
    found: Option<Match>,
}

/// Escapes text for a literal regex match.
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl Terminal {
    /// Finds `query` as plain text (case-insensitive unless it has capitals,
    /// as in Alacritty), selects the match and scrolls to it. A new query
    /// starts from the bottom; then `older` moves up through the history and
    /// `!older` back down, wrapping around. Returns whether anything matched.
    pub fn find(&mut self, query: &str, older: bool) -> bool {
        if query.is_empty() {
            self.end_find();
            return false;
        }
        if self.search.as_ref().is_none_or(|s| s.query != query) {
            let Ok(regex) = RegexSearch::new(&literal(query)) else {
                self.end_find();
                return false;
            };
            self.search = Some(Search {
                query: query.to_owned(),
                regex,
                found: None,
            });
        }
        let search = self.search.as_mut().expect("set above");
        let (origin, side, direction) = match &search.found {
            Some(found) if older => (
                found.start().sub(&self.term, Boundary::None, 1),
                Side::Right,
                Direction::Left,
            ),
            Some(found) => (
                found.end().add(&self.term, Boundary::None, 1),
                Side::Left,
                Direction::Right,
            ),
            None => {
                let grid = self.term.grid();
                (
                    Point::new(grid.bottommost_line(), grid.last_column()),
                    Side::Right,
                    Direction::Left,
                )
            }
        };
        let found = self
            .term
            .search_next(&mut search.regex, origin, direction, side, None);
        search.found = found.clone();
        match found {
            Some(found) => {
                let mut selection =
                    Selection::new(SelectionType::Simple, *found.start(), Side::Left);
                selection.update(*found.end(), Side::Right);
                self.term.selection = Some(selection);
                self.term.scroll_to_point(*found.start());
                true
            }
            None => {
                self.term.selection = None;
                false
            }
        }
    }

    /// Forgets the find; the last match stays selected.
    pub fn end_find(&mut self) {
        self.search = None;
    }
}
