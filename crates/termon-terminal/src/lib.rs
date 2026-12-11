//! Terminal emulation for Termon, on `alacritty_terminal`. GPUI-free.
//!
//! [`Terminal`] owns the grid and the escape-sequence parser. Feed it the
//! remote output with [`Terminal::advance`], which returns the [`Effect`]s the
//! UI must carry out (replies to write back to the server, title changes,
//! the bell). [`Terminal::screen`] takes a render snapshot: rows of styled
//! runs with resolved colors, plus the cursor.
//!
//! Clipboard access from the remote side (OSC 52) is disabled: a server can
//! neither read nor silently replace the user's clipboard.

mod keys;
mod mouse;
mod palette;

use std::sync::{Arc, Mutex};

use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Boundary, Direction},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{
        Config, Osc52, Term, TermMode,
        cell::Flags,
        search::{Match, RegexSearch},
    },
    vte::ansi::{Color, CursorShape as VteCursor, NamedColor, Processor},
};

pub use keys::{Key, Mods, encode as encode_key, paste as encode_paste};
pub use mouse::{
    MouseButton, MouseEncoding, MouseEvent, MouseReport, MouseTracking, encode as encode_mouse,
};
pub use palette::{Palette, Rgb};

/// Lines of history kept by default.
pub const DEFAULT_SCROLLBACK: usize = 10_000;
/// Upper bound on configurable history, to bound memory per tab.
pub const MAX_SCROLLBACK: usize = 100_000;

/// A grid size in cells. Both dimensions are at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
}

impl GridSize {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols: cols.max(1),
            rows: rows.max(1),
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.rows)
    }

    fn columns(&self) -> usize {
        usize::from(self.cols)
    }
}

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

/// Something the UI has to do in response to output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Bytes to send back to the server (answers to terminal queries).
    Reply(Vec<u8>),
    /// The title the application set; `None` resets it.
    Title(Option<String>),
    Bell,
}

#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        if let Ok(mut events) = self.0.lock() {
            events.push(event);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    /// Character by character.
    Simple,
    /// Whole words (double click).
    Word,
    /// Whole lines (triple click).
    Line,
}

pub struct Terminal {
    term: Term<Listener>,
    parser: Processor,
    events: Listener,
    size: GridSize,
    palette: Palette,
    cell_pixels: (u16, u16),
    search: Option<Search>,
}

/// The current find: its text, compiled, and the match last shown.
struct Search {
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
    pub fn new(size: GridSize, scrollback: usize, palette: Palette) -> Self {
        let events = Listener::default();
        let config = Config {
            scrolling_history: scrollback.min(MAX_SCROLLBACK),
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &size, events.clone()),
            parser: Processor::new(),
            events,
            size,
            palette,
            cell_pixels: (0, 0),
            search: None,
        }
    }

    /// Changes how many lines of history are kept; shrinking drops the oldest.
    pub fn set_scrollback(&mut self, lines: usize) {
        self.term.set_options(Config {
            scrolling_history: lines.min(MAX_SCROLLBACK),
            osc52: Osc52::Disabled,
            ..Config::default()
        });
    }

    pub fn size(&self) -> GridSize {
        self.size
    }

    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    pub fn set_palette(&mut self, palette: Palette) {
        self.palette = palette;
    }

    /// Cell size in pixels, reported to applications that ask for it.
    pub fn set_cell_pixels(&mut self, width: u16, height: u16) {
        self.cell_pixels = (width, height);
    }

    /// Parses output from the server.
    pub fn advance(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.parser.advance(&mut self.term, bytes);
        let events = self
            .events
            .0
            .lock()
            .map(|mut events| std::mem::take(&mut *events))
            .unwrap_or_default();
        events
            .into_iter()
            .filter_map(|event| self.effect(event))
            .collect()
    }

    fn effect(&self, event: Event) -> Option<Effect> {
        Some(match event {
            Event::PtyWrite(text) => Effect::Reply(text.into_bytes()),
            Event::ColorRequest(index, format) => {
                let color = self.term.colors()[index]
                    .map(Rgb::from)
                    .unwrap_or_else(|| self.named(index));
                let rgb = alacritty_terminal::vte::ansi::Rgb {
                    r: color.r,
                    g: color.g,
                    b: color.b,
                };
                Effect::Reply(format(rgb).into_bytes())
            }
            Event::TextAreaSizeRequest(format) => Effect::Reply(
                format(WindowSize {
                    num_lines: self.size.rows,
                    num_cols: self.size.cols,
                    cell_width: self.cell_pixels.0,
                    cell_height: self.cell_pixels.1,
                })
                .into_bytes(),
            ),
            Event::Title(title) => Effect::Title(Some(title)),
            Event::ResetTitle => Effect::Title(None),
            Event::Bell => Effect::Bell,
            _ => return None,
        })
    }

    /// A palette entry by alacritty's color index (0–255, then named colors).
    fn named(&self, index: usize) -> Rgb {
        match index {
            0..=255 => self.palette.indexed(index as u8),
            i if i == NamedColor::Background as usize => self.palette.background,
            i if i == NamedColor::Cursor as usize => self.palette.cursor,
            _ => self.palette.foreground,
        }
    }

    pub fn resize(&mut self, size: GridSize) {
        if size != self.size {
            self.size = size;
            self.term.resize(size);
        }
    }

    /// Scrolls the view by `lines` (positive: back into history).
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_page(&mut self, up: bool) {
        self.term
            .scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// Lines scrolled back from the live screen.
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Lines of history above the screen.
    pub fn history_len(&self) -> usize {
        self.term.grid().history_size()
    }

    fn mode(&self, mode: TermMode) -> bool {
        self.term.mode().contains(mode)
    }

    /// DECCKM: arrows send application sequences.
    pub fn app_cursor(&self) -> bool {
        self.mode(TermMode::APP_CURSOR)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.mode(TermMode::BRACKETED_PASTE)
    }

    pub fn alt_screen(&self) -> bool {
        self.mode(TermMode::ALT_SCREEN)
    }

    /// A shell's line editor is waiting for a command: bracketed paste is on
    /// (readline and zle turn it on at the prompt and off while a command
    /// runs) and no full-screen program has the alternate screen.
    pub fn at_prompt(&self) -> bool {
        self.bracketed_paste() && !self.alt_screen()
    }

    /// The cursor's `(column, row)` on the live screen.
    pub fn cursor_position(&self) -> (u16, u16) {
        let point = self.term.grid().cursor.point;
        (
            point.column.0.min(usize::from(self.size.cols - 1)) as u16,
            point.line.0.clamp(0, i32::from(self.size.rows - 1)) as u16,
        )
    }

    /// The text of live-screen `row` from column `from` up to `to`
    /// (exclusive). Wide characters count once; trailing blanks are kept.
    pub fn row_text(&self, row: u16, from: u16, to: u16) -> String {
        let row = row.min(self.size.rows - 1);
        let to = to.min(self.size.cols);
        let line = &self.term.grid()[Line(i32::from(row))];
        let mut text = String::new();
        for col in from..to {
            let cell = &line[Column(usize::from(col))];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            text.push(if cell.c == '\t' { ' ' } else { cell.c });
            if let Some(extra) = cell.zerowidth() {
                text.extend(extra);
            }
        }
        text
    }

    /// The program asked for a blinking cursor (DECSCUSR or mode 12).
    pub fn cursor_blinking(&self) -> bool {
        self.term.cursor_style().blinking
    }

    /// Focus reporting (mode 1004): send `CSI I` / `CSI O` on focus changes.
    pub fn reports_focus(&self) -> bool {
        self.mode(TermMode::FOCUS_IN_OUT)
    }

    /// The bytes to send when the terminal gains or loses focus, if the
    /// program asked for them.
    pub fn focus_report(&self, focused: bool) -> Option<&'static [u8]> {
        self.reports_focus()
            .then_some(if focused { b"\x1b[I" } else { b"\x1b[O" })
    }

    /// Which pointer events the program wants (xterm mouse modes).
    pub fn mouse_tracking(&self) -> Option<MouseTracking> {
        let mode = self.term.mode();
        let report = if mode.contains(TermMode::MOUSE_MOTION) {
            MouseReport::Motion
        } else if mode.contains(TermMode::MOUSE_DRAG) {
            MouseReport::Drag
        } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
            MouseReport::Click
        } else {
            return None;
        };
        Some(MouseTracking {
            report,
            encoding: if mode.contains(TermMode::SGR_MOUSE) {
                MouseEncoding::Sgr
            } else if mode.contains(TermMode::UTF8_MOUSE) {
                MouseEncoding::Utf8
            } else {
                MouseEncoding::Normal
            },
        })
    }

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
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    ' '
                } else {
                    cell.c
                }
            })
            .collect();
        url_at(&text, usize::from(col))
    }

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

    /// Selects everything: history and screen.
    pub fn select_all(&mut self) {
        let grid = self.term.grid();
        let top = Point::new(grid.topmost_line(), Column(0));
        let bottom = Point::new(grid.bottommost_line(), grid.last_column());
        let mut selection = Selection::new(SelectionType::Simple, top, Side::Left);
        selection.update(bottom, Side::Right);
        self.term.selection = Some(selection);
    }

    /// Drops the scrollback; the screen stays.
    pub fn clear_history(&mut self) {
        self.term.selection = None;
        self.term.grid_mut().clear_history();
    }

    /// In the alternate screen, the wheel should send arrow keys.
    pub fn alternate_scroll(&self) -> bool {
        self.mode(TermMode::ALT_SCREEN) && self.mode(TermMode::ALTERNATE_SCROLL)
    }

    fn point(&self, col: u16, row: u16) -> Point {
        let col = usize::from(col.min(self.size.cols - 1));
        let row = i32::from(row.min(self.size.rows - 1));
        Point::new(Line(row - self.display_offset() as i32), Column(col))
    }

    /// Starts a selection at a visible cell. `right_half`: the pointer is over
    /// the cell's right half.
    pub fn select_start(&mut self, col: u16, row: u16, right_half: bool, kind: SelectionKind) {
        let ty = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Word => SelectionType::Semantic,
            SelectionKind::Line => SelectionType::Lines,
        };
        let side = if right_half { Side::Right } else { Side::Left };
        self.term.selection = Some(Selection::new(ty, self.point(col, row), side));
    }

    pub fn select_update(&mut self, col: u16, row: u16, right_half: bool) {
        let point = self.point(col, row);
        let side = if right_half { Side::Right } else { Side::Left };
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, side);
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// Everything visible, one line per row with trailing spaces trimmed.
    pub fn visible_text(&self) -> String {
        self.screen()
            .lines
            .iter()
            .map(|line| {
                line.runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A render snapshot of the visible rows.
    pub fn screen(&self) -> Screen {
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        let palette = &self.palette;
        let colors = content.colors;
        let resolve = |color: Color, bold: bool| -> Rgb {
            match color {
                Color::Spec(rgb) => rgb.into(),
                Color::Indexed(i) => {
                    let i = if bold && i < 8 { i + 8 } else { i };
                    colors[usize::from(i)]
                        .map(Rgb::from)
                        .unwrap_or_else(|| palette.indexed(i))
                }
                Color::Named(name) => {
                    let index = name as usize;
                    let index = if bold && index < 8 { index + 8 } else { index };
                    if let Some(rgb) = colors[index] {
                        return rgb.into();
                    }
                    match name {
                        NamedColor::Foreground | NamedColor::BrightForeground => palette.foreground,
                        NamedColor::Background => palette.background,
                        NamedColor::Cursor => palette.cursor,
                        NamedColor::DimForeground => palette.foreground.dim(),
                        n if (n as usize) < 16 => palette.ansi[index.min(15)],
                        // DimBlack … DimWhite follow the dim foreground.
                        n => palette.ansi[(n as usize - NamedColor::DimBlack as usize) % 8].dim(),
                    }
                }
            }
        };

        let mut lines: Vec<ScreenLine> =
            (0..self.size.rows).map(|_| ScreenLine::default()).collect();
        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset;
            let Some(line) = usize::try_from(row).ok().and_then(|r| lines.get_mut(r)) else {
                continue;
            };
            let cell = indexed.cell;
            let flags = cell.flags;
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let bold = flags.contains(Flags::BOLD);
            let mut fg = resolve(cell.fg, bold);
            let mut bg = resolve(cell.bg, false);
            if flags.contains(Flags::DIM) {
                fg = fg.dim();
            }
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if content.selection.is_some_and(|s| s.contains(indexed.point)) {
                bg = palette.selection;
            }
            let style = Style {
                fg,
                bg,
                bold,
                italic: flags.contains(Flags::ITALIC),
                underline: flags.intersects(Flags::ALL_UNDERLINES),
                strike: flags.contains(Flags::STRIKEOUT),
            };
            let wide = flags.contains(Flags::WIDE_CHAR);
            let col = indexed.point.column.0 as u16;
            let extends = line.runs.last().is_some_and(|run| {
                !wide && !run.wide && run.style == style && run.col + run.cols == col
            });
            if !extends {
                line.runs.push(Run {
                    col,
                    cols: 0,
                    // Most runs are short; avoid regrowing for typical words.
                    text: String::with_capacity(16),
                    style,
                    wide,
                });
            }
            if let Some(run) = line.runs.last_mut() {
                run.text.push(if cell.c == '\t' { ' ' } else { cell.c });
                if let Some(extra) = cell.zerowidth() {
                    run.text.extend(extra);
                }
                run.cols += if wide { 2 } else { 1 };
            }
        }

        let cursor = content.cursor;
        let cursor_row = cursor.point.line.0 + offset;
        let cursor = (cursor.shape != VteCursor::Hidden
            && (0..i32::from(self.size.rows)).contains(&cursor_row))
        .then(|| CursorView {
            col: cursor.point.column.0 as u16,
            row: cursor_row as u16,
            shape: match cursor.shape {
                VteCursor::Underline => CursorShape::Underline,
                VteCursor::Beam => CursorShape::Beam,
                VteCursor::HollowBlock => CursorShape::Hollow,
                _ => CursorShape::Block,
            },
            color: colors[NamedColor::Cursor as usize]
                .map(Rgb::from)
                .unwrap_or(palette.cursor),
        });

        Screen {
            size: self.size,
            background: palette.background,
            lines,
            cursor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// Consecutive cells with one style. A wide (CJK, emoji) character is always
/// its own run, two cells wide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub col: u16,
    pub cols: u16,
    pub text: String,
    pub style: Style,
    pub wide: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenLine {
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
    Hollow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorView {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    pub color: Rgb,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub size: GridSize,
    pub background: Rgb,
    pub lines: Vec<ScreenLine>,
    pub cursor: Option<CursorView>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(cols: u16, rows: u16) -> Terminal {
        Terminal::new(GridSize::new(cols, rows), 100, Palette::default())
    }

    #[test]
    fn text_lands_on_the_grid_and_the_cursor_follows() {
        let mut t = term(20, 3);
        t.advance(b"hello\r\nworld");
        assert_eq!(t.visible_text(), "hello\nworld\n");
        let cursor = t.screen().cursor.unwrap();
        assert_eq!((cursor.col, cursor.row), (5, 1));
    }

    #[test]
    fn sgr_colors_split_runs() {
        let mut t = term(20, 1);
        t.advance(b"a\x1b[31mb\x1b[1;31mc\x1b[0m\x1b[38;2;1;2;3md\x1b[7me");
        let screen = t.screen();
        let runs = &screen.lines[0].runs;
        let p = Palette::default();
        assert_eq!(runs[0].text, "a");
        assert_eq!(runs[0].style.fg, p.foreground);
        assert_eq!(runs[1].style.fg, p.ansi[1]);
        assert_eq!(runs[2].style.fg, p.ansi[9], "bold uses the bright color");
        assert!(runs[2].style.bold);
        assert_eq!(runs[3].style.fg, Rgb::new(1, 2, 3));
        assert_eq!(runs[4].style.bg, Rgb::new(1, 2, 3), "inverse swaps");
    }

    #[test]
    fn wide_characters_take_two_cells_in_their_own_run() {
        let mut t = term(10, 1);
        t.advance("a界b".as_bytes());
        let runs = &t.screen().lines[0].runs;
        assert_eq!(
            (runs[0].col, runs[0].cols, runs[0].text.as_str()),
            (0, 1, "a")
        );
        assert_eq!((runs[1].col, runs[1].cols, runs[1].wide), (1, 2, true));
        assert_eq!((runs[2].col, runs[2].text.chars().next()), (3, Some('b')));
    }

    #[test]
    fn queries_are_answered_through_effects() {
        let mut t = term(10, 2);
        // Device status report: where is the cursor?
        let effects = t.advance(b"ab\x1b[6n");
        assert_eq!(effects, vec![Effect::Reply(b"\x1b[1;3R".to_vec())]);
        let effects = t.advance(b"\x1b]0;my title\x07\x07");
        assert_eq!(
            effects,
            vec![Effect::Title(Some("my title".into())), Effect::Bell]
        );
    }

    #[test]
    fn remote_clipboard_access_is_ignored() {
        let mut t = term(10, 2);
        // OSC 52 set ("aGk=" is "hi") and query.
        assert!(t.advance(b"\x1b]52;c;aGk=\x07\x1b]52;c;?\x07").is_empty());
    }

    #[test]
    fn scrollback_and_resize() {
        let mut t = term(10, 3);
        for i in 0..10 {
            t.advance(format!("line{i}\r\n").as_bytes());
        }
        assert_eq!(t.history_len(), 8);
        t.scroll(2);
        assert_eq!(t.display_offset(), 2);
        assert!(t.visible_text().starts_with("line6"));
        assert!(t.screen().cursor.is_none(), "the cursor is below the view");
        t.scroll_to_bottom();
        assert_eq!(t.display_offset(), 0);

        t.resize(GridSize::new(20, 5));
        assert_eq!(t.screen().lines.len(), 5);
        assert_eq!(t.size(), GridSize::new(20, 5));
    }

    #[test]
    fn links_are_found_under_the_pointer_and_limited_to_web_schemes() {
        let mut t = term(60, 3);
        t.advance(b"see (https://example.com/a_(b)). ok\r\n");
        t.advance(b"\x1b]8;;https://docs.example.org/x\x1b\\docs\x1b]8;;\x1b\\ ");
        t.advance(b"\x1b]8;;file:///etc/passwd\x1b\\evil\x1b]8;;\x1b\\");
        assert_eq!(
            t.link_at(10, 0).as_deref(),
            Some("https://example.com/a_(b)")
        );
        assert_eq!(t.link_at(0, 0), None);
        assert_eq!(t.link_at(33, 0), None, "the trailing ). isn't part of it");
        assert_eq!(
            t.link_at(1, 1).as_deref(),
            Some("https://docs.example.org/x")
        );
        assert_eq!(t.link_at(6, 1), None, "file: links aren't opened");
    }

    #[test]
    fn find_walks_matches_from_newest_to_oldest_and_back() {
        let mut t = term(20, 3);
        for i in 0..12 {
            t.advance(format!("row{i} Error.\r\n").as_bytes());
        }
        t.advance(b"a+b (x)");
        assert!(t.find("error", true));
        assert_eq!(t.selection_text().as_deref(), Some("Error"));
        assert!(t.find("error", true));
        assert!(t.find("error", true));
        // Newest first: the third match up is on row 9.
        t.find("row9 error", true);
        assert_eq!(t.selection_text().as_deref(), Some("row9 Error"));
        assert!(
            t.find("row1 Error", true),
            "capitals make it case-sensitive"
        );
        assert!(t.display_offset() > 0, "scrolled to the match");
        assert!(!t.find("row1 error.x", true));
        assert!(t.find("a+b (x)", true), "regex characters are literal");
        assert!(t.find("Error", true));
        let first = t.selection_text();
        assert!(t.find("Error", true));
        assert!(t.find("Error", false), "back down");
        assert_eq!(t.selection_text(), first);
        assert!(!t.find("", true));
    }

    #[test]
    fn select_all_clear_history_and_scrollback_limit() {
        let mut t = term(10, 3);
        for i in 0..10 {
            t.advance(format!("line{i}\r\n").as_bytes());
        }
        t.select_all();
        let all = t.selection_text().unwrap();
        assert!(all.starts_with("line0") && all.contains("line9"), "{all:?}");
        t.set_scrollback(3);
        assert_eq!(t.history_len(), 3);
        t.clear_history();
        assert_eq!(t.history_len(), 0);
        assert!(t.visible_text().contains("line9"), "the screen stays");
        assert_eq!(t.selection_text(), None);
    }

    #[test]
    fn focus_reports_cursor_blink_and_mouse_modes_follow_the_program() {
        let mut t = term(10, 2);
        assert_eq!(t.focus_report(true), None);
        assert!(!t.cursor_blinking());
        assert_eq!(t.mouse_tracking(), None);
        t.advance(b"\x1b[?1004h\x1b[5 q\x1b[?1002h\x1b[?1006h");
        assert_eq!(t.focus_report(true), Some(&b"\x1b[I"[..]));
        assert_eq!(t.focus_report(false), Some(&b"\x1b[O"[..]));
        assert!(t.cursor_blinking());
        assert_eq!(
            t.mouse_tracking(),
            Some(MouseTracking {
                report: MouseReport::Drag,
                encoding: MouseEncoding::Sgr
            })
        );
        t.advance(b"\x1b[?1002l\x1b[2 q");
        assert_eq!(t.mouse_tracking(), None);
        assert!(!t.cursor_blinking());
    }

    #[test]
    fn modes_track_the_application() {
        let mut t = term(10, 2);
        assert!(!t.app_cursor() && !t.bracketed_paste() && !t.alt_screen());
        t.advance(b"\x1b[?1h\x1b[?2004h\x1b[?1049h");
        assert!(t.app_cursor() && t.bracketed_paste() && t.alt_screen());
        assert!(t.alternate_scroll(), "alternate scroll is on by default");
    }

    #[test]
    fn selection_copies_text_and_highlights_cells() {
        let mut t = term(20, 2);
        t.advance(b"hello world");
        t.select_start(6, 0, false, SelectionKind::Simple);
        t.select_update(10, 0, true);
        assert_eq!(t.selection_text().as_deref(), Some("world"));
        let palette = Palette::default();
        let runs = &t.screen().lines[0].runs;
        assert!(
            runs.iter()
                .any(|r| r.text == "world" && r.style.bg == palette.selection)
        );

        t.select_start(1, 0, false, SelectionKind::Word);
        assert_eq!(t.selection_text().as_deref(), Some("hello"));
        t.clear_selection();
        assert_eq!(t.selection_text(), None);
    }

    #[test]
    fn the_prompt_line_can_be_read_back() {
        let mut term = Terminal::new(GridSize::new(40, 5), 100, Palette::default());
        term.advance(b"$ git st");
        assert!(!term.at_prompt(), "no line editor announced itself");
        term.advance(b"\x1b[?2004h");
        assert!(term.at_prompt());
        assert_eq!(term.cursor_position(), (8, 0));
        assert_eq!(term.row_text(0, 2, 8), "git st");
        // A full-screen program isn't a prompt.
        term.advance(b"\x1b[?1049h");
        assert!(!term.at_prompt());
    }
}
