//! Links under the pointer: OSC 8 hyperlinks and plain URLs.

use alacritty_terminal::index::Column;

use crate::{Terminal, is_spacer};

fn is_openable(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
        && !uri.chars().any(char::is_control)
}

/// The `http(s)://` URL covering column `col` of a row, without trailing
/// punctuation (and a closing bracket only if the URL opened one).
fn url_at(text: &[char], col: usize) -> Option<String> {
    let line: String = text.iter().collect();
    let mut from = 0;
    while let Some(found) = line[from..].find("http") {
        let start = from + found;
        from = start + 4;
        let rest = &line[start..];
        if !(rest.starts_with("http://") || rest.starts_with("https://")) {
            continue;
        }
        let mut end = start
            + rest
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
                .unwrap_or(rest.len());
        while end > start {
            let last = line[..end].chars().next_back()?;
            let unbalanced = match last {
                ')' => {
                    line[start..end].matches('(').count() < line[start..end].matches(')').count()
                }
                ']' => {
                    line[start..end].matches('[').count() < line[start..end].matches(']').count()
                }
                '.' | ',' | ';' | ':' | '!' | '?' => true,
                _ => false,
            };
            if !unbalanced {
                break;
            }
            end -= last.len_utf8();
        }
        // Columns are chars here (one per cell).
        let start_col = line[..start].chars().count();
        let end_col = line[..end].chars().count();
        if (start_col..end_col).contains(&col) {
            let url = &line[start..end];
            return (url.len() > "https://".len()).then(|| url.to_owned());
        }
    }
    None
}

impl Terminal {
    /// The link under a visible cell, for ⌘-click: an OSC 8 hyperlink, or a
    /// plain `http(s)://` URL in the row's text. Only web and mail links are
    /// returned, so a server can't make a click launch other handlers.
    pub fn link_at(&self, col: u16, row: u16) -> Option<String> {
        let point = self.point(col, row);
        let line = &self.term.grid()[point.line];
        if let Some(link) = line[point.column].hyperlink() {
            let uri = link.uri();
            return is_openable(uri).then(|| uri.to_owned());
        }
        let text: Vec<char> = (0..self.size.cols)
            .map(|c| {
                let cell = &line[Column(usize::from(c))];
                if is_spacer(cell) { ' ' } else { cell.c }
            })
            .collect();
        url_at(&text, usize::from(col))
    }
}
