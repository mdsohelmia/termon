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

mod find;
mod keys;
mod links;
mod marks;
mod mouse;
mod palette;
mod screen;

use std::sync::{Arc, Mutex};

use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{
        Config, Osc52, Term, TermMode,
        cell::{Cell, Flags},
    },
    vte::ansi::{NamedColor, Processor},
};

use find::Search;

pub use keys::{Key, Mods, encode as encode_key, paste as encode_paste};
pub use marks::ShellMark;
pub use mouse::{
    MouseButton, MouseEncoding, MouseEvent, MouseReport, MouseTracking, encode as encode_mouse,
};
pub use palette::{Palette, Rgb};
pub use screen::{CursorShape, CursorView, Run, Screen, ScreenLine, Style};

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

/// Something the UI has to do in response to output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Bytes to send back to the server (answers to terminal queries).
    Reply(Vec<u8>),
    /// The title the application set; `None` resets it.
    Title(Option<String>),
    Bell,
    /// A shell integration mark, with the cursor where it was found.
    Shell {
        mark: ShellMark,
        col: u16,
        row: u16,
    },
}

/// The half of a wide character that holds no text.
fn is_spacer(cell: &Cell) -> bool {
    cell.flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
}

/// Settings for `scrollback` lines of history, with OSC 52 off.
fn config(scrollback: usize) -> Config {
    Config {
        scrolling_history: scrollback.min(MAX_SCROLLBACK),
        osc52: Osc52::Disabled,
        ..Config::default()
    }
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
    marks: marks::Scanner,
}

impl Terminal {
    pub fn new(size: GridSize, scrollback: usize, palette: Palette) -> Self {
        let events = Listener::default();
        Self {
            term: Term::new(config(scrollback), &size, events.clone()),
            parser: Processor::new(),
            events,
            size,
            palette,
            cell_pixels: (0, 0),
            search: None,
            marks: marks::Scanner::default(),
        }
    }

    /// Changes how many lines of history are kept; shrinking drops the oldest.
    pub fn set_scrollback(&mut self, lines: usize) {
        self.term.set_options(config(lines));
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
        let mut effects = Vec::new();
        let mut fed = 0;
        // Feed up to each shell mark, so it carries the cursor of its place.
        for (end, mark) in self.marks.scan(bytes) {
            self.feed(&bytes[fed..end], &mut effects);
            fed = end;
            let (col, row) = self.cursor_position();
            effects.push(Effect::Shell { mark, col, row });
        }
        self.feed(&bytes[fed..], &mut effects);
        effects
    }

    fn feed(&mut self, bytes: &[u8], effects: &mut Vec<Effect>) {
        if bytes.is_empty() {
            return;
        }
        self.parser.advance(&mut self.term, bytes);
        let events = self
            .events
            .0
            .lock()
            .map(|mut events| std::mem::take(&mut *events))
            .unwrap_or_default();
        effects.extend(events.into_iter().filter_map(|event| self.effect(event)));
    }

    /// Removes the `count` lines above the cursor's, pulling its line and
    /// those below up; the cursor moves with its line. Used to take a line
    /// Termon typed for the shell (its integration hook) off the screen.
    pub fn remove_lines_above(&mut self, count: u16) {
        let (_, row) = self.cursor_position();
        let count = count.min(row);
        if count == 0 {
            return;
        }
        // Up to the first line to remove, then delete lines there.
        let local = format!("\x1b[{count}A\x1b[{count}M");
        self.parser.advance(&mut self.term, local.as_bytes());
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
            point
                .column
                .0
                .min(usize::from(self.size.cols.saturating_sub(1))) as u16,
            point
                .line
                .0
                .clamp(0, i32::from(self.size.rows.saturating_sub(1))) as u16,
        )
    }

    /// Live-screen `row` ran out of room and its text goes on at the start
    /// of the next row (a soft wrap, not a line break).
    pub fn wraps(&self, row: u16) -> bool {
        if row >= self.size.rows || self.size.cols == 0 {
            return false;
        }
        let line = &self.term.grid()[Line(i32::from(row))];
        line[Column(usize::from(self.size.cols - 1))]
            .flags
            .contains(Flags::WRAPLINE)
    }

    /// Whether two live-screen cells, as `(column, row)`, are drawn alike:
    /// the same colours and attributes. Shells draw typed text and their
    /// own suggestions differently (Fish's autosuggestion).
    pub fn same_look(&self, a: (u16, u16), b: (u16, u16)) -> bool {
        let cell = |(col, row): (u16, u16)| {
            (row < self.size.rows && col < self.size.cols).then(|| {
                let cell = &self.term.grid()[Line(i32::from(row))][Column(usize::from(col))];
                let style =
                    Flags::BOLD | Flags::DIM | Flags::ITALIC | Flags::UNDERLINE | Flags::INVERSE;
                (cell.fg, cell.bg, cell.flags & style)
            })
        };
        matches!((cell(a), cell(b)), (Some(x), Some(y)) if x == y)
    }

    /// The cursor is past the last column, waiting for the next character
    /// to wrap ([`Terminal::cursor_position`] reports the last column).
    pub fn cursor_at_margin(&self) -> bool {
        self.term.grid().cursor.input_needs_wrap
    }

    /// The text of live-screen `row` from column `from` up to `to`
    /// (exclusive). Wide characters count once; trailing blanks are kept.
    pub fn row_text(&self, row: u16, from: u16, to: u16) -> String {
        let row = row.min(self.size.rows.saturating_sub(1));
        let to = to.min(self.size.cols);
        let line = &self.term.grid()[Line(i32::from(row))];
        let mut text = String::new();
        for col in from..to {
            let cell = &line[Column(usize::from(col))];
            if is_spacer(cell) {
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
        let col = usize::from(col.min(self.size.cols.saturating_sub(1)));
        let row = i32::from(row.min(self.size.rows.saturating_sub(1)));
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

    #[test]
    fn shell_marks_come_with_the_cursor_where_they_were() {
        let mut t = term(20, 4);
        let effects = t.advance(b"$ \x1b]133;B\x07ls\r\n\x1b]7;file://h/tmp\x07");
        assert_eq!(
            effects,
            [
                Effect::Shell {
                    mark: ShellMark::InputStart,
                    col: 2,
                    row: 0
                },
                Effect::Shell {
                    mark: ShellMark::Folder("/tmp".into()),
                    col: 0,
                    row: 1
                },
            ]
        );
        assert_eq!(t.visible_text(), "$ ls\n\n\n");
    }

    #[test]
    fn lines_above_the_cursor_can_be_taken_off_the_screen() {
        let mut t = term(20, 5);
        t.advance(b"motd\r\n$ hook part 1\r\nhook part 2\r\n$ ");
        t.remove_lines_above(2);
        assert_eq!(t.visible_text().trim_end(), "motd\n$");
        assert_eq!(t.cursor_position(), (2, 1));
        // Never past the top.
        t.remove_lines_above(9);
        assert_eq!(t.visible_text().trim_end(), "$");
    }
}
