//! Where the shell's prompt is and what's typed at it: the completion menu
//! and inline hint under the prompt, the commands run there, and what
//! completion knows of the shell (its folder, whether server data
//! describes it).
//!
//! Plain state over a `Terminal`; the session view feeds it output and keys,
//! fetches what it asks for and hands the results back.

use std::time::Instant;

use termon_core::HistoryEntry;
use termon_suggest::{
    Cache, Completion, Dialect, Engine, Entry, Item, Moves, NoData, Request, Source,
};
use termon_terminal::{Effect, ShellMark, Terminal};

/// Where the command starts: the cursor's position when the shell drew
/// its prompt (or at the first key). Kept relative to the prompt's own
/// text rather than a screen row, so it holds as the screen scrolls and
/// the command wraps onto more rows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Anchor {
    /// The prompt: the text from the start of its line up to the anchor.
    /// The cursor's line must still start with it.
    prompt: String,
    col: u16,
    /// Rows of the same (wrapped) line above the anchor's row: a prompt
    /// longer than a row.
    depth: u16,
}

impl Anchor {
    /// At the cursor.
    fn at(terminal: &Terminal) -> Self {
        let (col, row) = cursor(terminal);
        let start = line_start(terminal, row);
        Self {
            prompt: span(terminal, (start, 0), (row, col)),
            col,
            depth: row - start,
        }
    }

    /// The row input starts on, if the line `row` is on is this prompt's.
    fn row(&self, terminal: &Terminal, row: u16) -> Option<u16> {
        let start = line_start(terminal, row);
        let anchor = start.checked_add(self.depth).filter(|&a| a <= row)?;
        (span(terminal, (start, 0), (anchor, self.col)) == self.prompt).then_some(anchor)
    }
}

/// The cursor as `(column, row)`; one past the last column while it waits
/// there for the next character to wrap.
fn cursor(terminal: &Terminal) -> (u16, u16) {
    let (col, row) = terminal.cursor_position();
    if terminal.cursor_at_margin() {
        (terminal.size().cols, row)
    } else {
        (col, row)
    }
}

/// The first row of the line `row` is part of (soft wraps followed back).
fn line_start(terminal: &Terminal, mut row: u16) -> u16 {
    while row > 0 && terminal.wraps(row - 1) {
        row -= 1;
    }
    row
}

/// The last row of the line `row` is part of.
fn line_end(terminal: &Terminal, mut row: u16) -> u16 {
    while terminal.wraps(row) {
        row += 1;
    }
    row
}

/// The screen's text from `(row, column)` to `(row, column)`, across the
/// rows between.
fn span(terminal: &Terminal, (first, from): (u16, u16), (last, to): (u16, u16)) -> String {
    let cols = terminal.size().cols;
    let mut text = String::new();
    for row in first..=last {
        let start = if row == first { from } else { 0 };
        let end = if row == last { to } else { cols };
        text.push_str(&terminal.row_text(row, start, end));
    }
    text
}

/// Items shown at once; the rest scroll.
pub(super) const VISIBLE: usize = 8;

/// The completion menu under the prompt.
pub(super) struct Menu {
    /// The input the items were computed for: before the cursor, and after.
    pub(super) input: String,
    after: String,
    pub(super) items: Vec<Item>,
    pub(super) selected: usize,
    /// The first item in view.
    pub(super) first: usize,
    /// Grey text after the cursor that → or End types.
    pub(super) ghost: Option<String>,
    /// The list is showing. A new one waits for a pause in typing (or
    /// Ctrl+Space); the grey hint doesn't wait.
    pub(super) open: bool,
    /// The user moved the highlight, so Enter takes the item.
    chosen: bool,
    /// Where the current word starts, for placing the menu.
    pub(super) col: u16,
    pub(super) row: u16,
}

impl Menu {
    /// The items in view, with their indices.
    pub(super) fn shown(&self) -> impl Iterator<Item = (usize, &Item)> {
        self.items.iter().enumerate().skip(self.first).take(VISIBLE)
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.chosen = true;
        if index < self.first {
            self.first = index;
        } else if index >= self.first + VISIBLE {
            self.first = index + 1 - VISIBLE;
        }
    }
}

/// What a key did to the open menu.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum MenuKey {
    /// Not the menu's: the key goes to the shell.
    Pass,
    /// The menu changed (or closed).
    Changed,
    /// An item was accepted: type these bytes.
    Type(Vec<u8>),
}

/// What output did besides drawing.
#[derive(Default)]
pub(super) struct Output {
    /// The terminal's effects (replies, title, bell), in order.
    pub(super) effects: Vec<Effect>,
    /// A command that was run at the prompt, read back from the screen
    /// once the shell echoed all of it.
    pub(super) command: Option<String>,
}

/// What completion knows about the shell behind the prompt.
#[derive(Debug, Default)]
struct ShellState {
    dialect: Dialect,
    /// The shell reports itself (shell integration).
    integrated: bool,
    /// With integration: the shell marked the current prompt, so it's the
    /// one the folder and server data describe (not `ssh`'d or `sudo -i`'d
    /// into from it).
    marked: bool,
    /// The folder the shell reported.
    cwd: Option<String>,
    /// The user's home folder on the server.
    home: Option<String>,
    /// Without integration: nested shells entered (`ssh`, `sudo -i`) and
    /// not yet left.
    depth: u32,
    /// Without integration: a `cd` ran, so the folder isn't known.
    moved: bool,
    /// Fetched server data.
    cache: Cache,
}

impl ShellState {
    /// Server data describes the shell at the prompt.
    fn remote_ok(&self) -> bool {
        if self.integrated {
            self.marked
        } else {
            self.depth == 0
        }
    }

    /// The shell's folder: reported, or the home folder a login shell
    /// starts in until a `cd`.
    fn cwd(&self) -> Option<&str> {
        if self.integrated {
            self.cwd.as_deref()
        } else if self.moved {
            None
        } else {
            self.home.as_deref()
        }
    }

    /// A command ran: what it changed.
    fn ran(&mut self, command: &str) {
        self.cache.forget_volatile();
        if self.integrated {
            return;
        }
        match termon_suggest::moves(command) {
            Moves::Enters => self.depth += 1,
            Moves::Leaves => self.depth = self.depth.saturating_sub(1),
            Moves::Folder if self.depth == 0 => self.moved = true,
            Moves::Folder | Moves::Stays => {}
        }
    }
}

/// The prompt and the completion menu of one terminal.
#[derive(Default)]
pub(super) struct Prompt {
    anchor: Option<Anchor>,
    /// Enter was pressed at this prompt; the command is read from the screen
    /// once the shell has echoed all of it (at the line break that follows).
    pending_command: Option<Anchor>,
    /// A command was submitted (or interrupted): the next prompt's position
    /// comes from the shell drawing it, not from keys typed ahead meanwhile.
    awaiting: bool,
    /// A line break arrived since then.
    break_seen: bool,
    menu: Option<Menu>,
    /// The menu's items are out of date (new server data): recompute even
    /// if the input is the same.
    stale: bool,
    /// The input the user dismissed the menu at (Esc); it stays closed until
    /// the input changes.
    dismissed: Option<String>,
    /// Commands run before, from every host, for suggestions.
    history: Vec<HistoryEntry>,
    /// The list opens only on Ctrl+Space.
    on_demand: bool,
    /// Ctrl+Space was pressed at this prompt: the list shows until it's
    /// closed or the command runs.
    requested: bool,
    shell: ShellState,
    /// The integration hook was typed: the rows its echo takes, erased when
    /// the shell's first marked prompt arrives.
    hook_rows: Option<u16>,
}

impl Prompt {
    pub(super) fn set_history(&mut self, history: Vec<HistoryEntry>) {
        self.history = history;
    }

    /// A new shell: nothing typed, no menu, nothing known about it.
    pub(super) fn reset(&mut self) {
        self.anchor = None;
        self.pending_command = None;
        self.awaiting = false;
        self.menu = None;
        self.hook_rows = None;
        self.shell = ShellState::default();
    }

    pub(super) fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }

    pub(super) fn set_on_demand(&mut self, on_demand: bool) {
        self.on_demand = on_demand;
    }

    /// Typing paused at `input`: its list shows, unless it opens only on
    /// demand.
    pub(super) fn reveal(&mut self, input: &str) {
        if let Some(menu) = &mut self.menu
            && menu.input == input
            && !self.on_demand
        {
            menu.open = true;
        }
    }

    /// Ctrl+Space: show the list now, even after Esc. `false` away from a
    /// prompt (the key then goes to the program).
    pub(super) fn request(&mut self, terminal: &Terminal) -> bool {
        if self.input(terminal).is_none() {
            return false;
        }
        self.requested = true;
        self.dismissed = None;
        self.stale = true;
        if let Some(menu) = &mut self.menu {
            menu.open = true;
        }
        true
    }

    /// The grey hint after the cursor, if any.
    pub(super) fn ghost(&self) -> Option<&str> {
        self.menu.as_ref()?.ghost.as_deref()
    }

    pub(super) fn set_home(&mut self, home: String) {
        self.shell.home = Some(home);
        self.stale = true;
    }

    /// Data fetched for completion.
    pub(super) fn fill(&mut self, source: Source, entries: Vec<Entry>) {
        self.shell.cache.fill(source, entries, Instant::now());
        self.stale = true;
    }

    /// Runs output through `terminal`, noting a command that has finished
    /// echoing, where the next prompt starts, and what the shell reports.
    pub(super) fn output(&mut self, terminal: &mut Terminal, bytes: &[u8]) -> Output {
        let mut out = Output::default();
        let mut rest = bytes;
        if let Some(anchor) = self.pending_command.clone()
            && let Some(newline) = rest.iter().position(|&b| b == b'\n')
        {
            // Up to the line break the cursor is still on the command's
            // line, with the echo complete.
            out.effects.extend(terminal.advance(&rest[..newline]));
            self.pending_command = None;
            out.command = command_on(terminal, &anchor);
            rest = &rest[newline..];
        }
        if self.awaiting && rest.contains(&b'\n') {
            self.break_seen = true;
        }
        out.effects.extend(terminal.advance(rest));
        if let Some(command) = &out.command {
            self.shell.ran(command);
        }
        for effect in &out.effects {
            if let Effect::Shell { mark, .. } = effect {
                self.mark(mark, terminal);
            }
        }
        if self.awaiting && self.break_seen && terminal.at_prompt() {
            // The shell has drawn its next prompt: input starts here.
            self.anchor = Some(Anchor::at(terminal));
            self.awaiting = false;
        }
        out
    }

    /// What the shell reported through its integration.
    fn mark(&mut self, mark: &ShellMark, terminal: &mut Terminal) {
        match mark {
            ShellMark::Folder(path) => {
                self.shell.integrated = true;
                if self.shell.cwd.as_ref() != Some(path) {
                    self.shell.cwd = Some(path.clone());
                    self.stale = true;
                }
            }
            ShellMark::PromptStart { shell } => {
                self.shell.integrated = true;
                self.shell.marked = true;
                if let Some(dialect) = shell.as_deref().and_then(Dialect::from_name) {
                    self.shell.dialect = dialect;
                }
                if let Some(rows) = self.hook_rows.take() {
                    // The hook's echo and the prompt it was typed at: the
                    // new prompt takes their place.
                    terminal.remove_lines_above(rows);
                }
            }
            ShellMark::CommandDone { .. } => self.shell.cache.forget_volatile(),
            ShellMark::InputStart | ShellMark::CommandStart => {}
        }
    }

    /// Nothing typed at a prompt the shell has drawn: the hook can go in.
    pub(super) fn ready_for_hook(&self, terminal: &Terminal) -> bool {
        terminal.at_prompt()
            && terminal.display_offset() == 0
            && self.anchor.is_none()
            && self.pending_command.is_none()
            && !self.awaiting
            && self.hook_rows.is_none()
            && !self.shell.integrated
    }

    /// The hook (`len` characters) was typed at the prompt as a command.
    pub(super) fn hook_typed(&mut self, terminal: &Terminal, len: usize) {
        let (col, _) = terminal.cursor_position();
        let cols = usize::from(terminal.size().cols.max(1));
        let rows = (usize::from(col) + len).div_ceil(cols).max(1);
        self.hook_rows = Some(rows.min(usize::from(u16::MAX)) as u16);
        self.await_next_prompt();
    }

    /// The shell's dialect, once known from the server.
    pub(super) fn set_dialect(&mut self, dialect: Dialect) {
        self.shell.dialect = dialect;
    }

    /// Notes where the command starts before the first key at a prompt, and
    /// that a command runs when Enter is pressed. `running`: a shell is
    /// open.
    pub(super) fn key(&mut self, terminal: &Terminal, running: bool, key: &str, ctrl: bool) {
        if !running || !terminal.at_prompt() {
            self.anchor = None;
            return;
        }
        // Ctrl-D at an empty prompt leaves a nested shell.
        if (key, ctrl) == ("d", true)
            && self
                .input(terminal)
                .is_some_and(|(before, after)| before.is_empty() && after.is_empty())
        {
            self.shell.ran("exit");
        }
        if self.anchor.is_none() && !self.awaiting {
            self.anchor = Some(Anchor::at(terminal));
        }
        match (key, ctrl) {
            ("enter", false) => {
                if self.anchor.is_some() {
                    self.pending_command = self.anchor.clone();
                }
                self.await_next_prompt();
            }
            ("c" | "d", true) => self.await_next_prompt(),
            _ => {}
        }
    }

    fn await_next_prompt(&mut self) {
        self.anchor = None;
        self.menu = None;
        self.requested = false;
        self.dismissed = None;
        self.awaiting = true;
        self.break_seen = false;
        // The next prompt is the same shell's only if it marks it.
        self.shell.marked = false;
    }

    /// Adds `command` to the history (or counts another use), at `now`
    /// (Unix seconds). `false` if it isn't worth remembering.
    pub(super) fn remember(&mut self, command: &str, now: i64) -> bool {
        if !termon_suggest::should_record(command) {
            return false;
        }
        match self
            .history
            .iter_mut()
            .find(|e| e.this_host && e.command == command)
        {
            Some(entry) => {
                entry.uses = entry.uses.saturating_add(1);
                entry.last_used = now;
            }
            None => self.history.push(HistoryEntry {
                command: command.to_owned(),
                uses: 1,
                last_used: now,
                this_host: true,
            }),
        }
        true
    }

    /// What's typed between the prompt and the cursor, and after the
    /// cursor (without a right-hand prompt), across the rows a long command
    /// wraps onto. `None` with the cursor inside a word.
    fn input(&self, terminal: &Terminal) -> Option<(String, String)> {
        let (start, col, row) = self.input_start(terminal)?;
        let end = line_end(terminal, row);
        let rest = if self.fish_suggests(terminal, (start, col, row)) {
            String::new()
        } else {
            span(terminal, (row, col), (end, terminal.size().cols))
        };
        // A zsh RPROMPT sits after a wide gap; what's before it is input.
        let after = match rest.find("    ") {
            Some(gap) => &rest[..gap],
            None => rest.as_str(),
        }
        .trim_end();
        if after.starts_with(|c: char| !c.is_whitespace()) {
            return None;
        }
        let anchor = self.anchor.as_ref()?;
        Some((
            span(terminal, (start, anchor.col), (row, col)),
            after.to_owned(),
        ))
    }

    /// Fish draws its autosuggestion after the cursor, unlike the typed
    /// text: text there that doesn't look like the character before the
    /// cursor is Fish's, not the user's.
    fn fish_suggests(&self, terminal: &Terminal, (start, col, row): (u16, u16, u16)) -> bool {
        let Some(anchor) = self.anchor.as_ref() else {
            return false;
        };
        if self.shell.dialect != Dialect::Fish || (start == row && col <= anchor.col) {
            return false;
        }
        let cols = terminal.size().cols;
        let before = if col > 0 {
            (col - 1, row)
        } else {
            (cols.saturating_sub(1), row.saturating_sub(1))
        };
        let at = if col >= cols {
            (0, row + 1)
        } else {
            (col, row)
        };
        let blank = terminal.row_text(at.1, at.0, at.0 + 1).trim().is_empty();
        !blank && !terminal.same_look(before, at)
    }

    /// The row input starts on, and the cursor's column and row, while the
    /// cursor is in the input at this prompt.
    fn input_start(&self, terminal: &Terminal) -> Option<(u16, u16, u16)> {
        let anchor = self.anchor.as_ref()?;
        if !terminal.at_prompt() || terminal.display_offset() != 0 {
            return None;
        }
        let (col, row) = cursor(terminal);
        let start = anchor.row(terminal, row)?;
        (start < row || col >= anchor.col).then_some((start, col, row))
    }

    /// Recomputes the menu for what's on the prompt line now. `enabled`: a
    /// shell is open and suggestions are on. Returns the server data to
    /// fetch for it.
    pub(super) fn refresh(
        &mut self,
        terminal: &Terminal,
        enabled: bool,
        engine: &Engine,
    ) -> Vec<Source> {
        if !enabled {
            self.menu = None;
            return Vec::new();
        }
        if !terminal.at_prompt() {
            // A command is running: its prompt is gone.
            self.anchor = None;
        }
        let Some((input, after)) = self.input(terminal) else {
            self.menu = None;
            return Vec::new();
        };
        if self.dismissed.as_deref() == Some(input.as_str()) {
            self.menu = None;
            return Vec::new();
        }
        self.dismissed = None;
        let same_input = self
            .menu
            .as_ref()
            .is_some_and(|m| m.input == input && m.after == after);
        if same_input && !self.stale {
            return Vec::new();
        }
        self.stale = false;

        let screen = terminal.visible_text();
        let remote = self.shell.remote_ok();
        let completion = engine.complete(&Request {
            input: &input,
            after: &after,
            dialect: self.shell.dialect,
            cwd: self.shell.cwd().filter(|_| remote),
            home: self.shell.home.as_deref().filter(|_| remote),
            history: &self.history,
            screen: &screen,
            data: if remote { &self.shell.cache } else { &NoData },
        });
        let fetch = if remote {
            self.shell.cache.to_fetch(&completion.needs, Instant::now())
        } else {
            Vec::new()
        };
        let Completion {
            items, mut ghost, ..
        } = completion;
        if self.shell.dialect == Dialect::Fish {
            // Fish shows its own.
            ghost = None;
        }
        if items.is_empty() {
            self.menu = None;
            return fetch;
        }

        // The menu goes under the cursor's row; where input starts on it.
        let (start, cursor_col, row) = self.input_start(terminal).unwrap_or_default();
        let left = match &self.anchor {
            Some(anchor) if start == row => anchor.col,
            _ => 0,
        };
        // A whole history line goes under the command, a word under the word.
        let col = if items[0].kind == termon_suggest::Kind::History
            && items[0].label.starts_with(&input)
        {
            left
        } else {
            // Under the word being completed.
            let word = termon_suggest::shell::parse(&input)
                .current
                .raw
                .chars()
                .count();
            cursor_col
                .min(terminal.size().cols.saturating_sub(1))
                .saturating_sub(word as u16)
                .max(left)
        };
        // New data keeps the highlight on the item you moved it to, while
        // it's still there; otherwise the best item is highlighted.
        let (selected, first, chosen) = match &self.menu {
            Some(old) if same_input && old.chosen => {
                let label = old.items.get(old.selected).map(|i| &i.label);
                match items.iter().position(|i| Some(&i.label) == label) {
                    Some(index) => (index, old.first.min(index), old.chosen),
                    None => (0, 0, false),
                }
            }
            _ => (0, 0, false),
        };
        // Already showing, or asked for: show at once. Otherwise wait.
        let open =
            self.requested || (!self.on_demand && self.menu.as_ref().is_some_and(|m| m.open));
        let mut menu = Menu {
            open,
            input,
            after,
            items,
            selected,
            first,
            ghost,
            chosen,
            col,
            row,
        };
        if chosen {
            menu.select(selected);
        }
        self.menu = Some(menu);
        fetch
    }

    /// Handles a key aimed at the open menu.
    pub(super) fn menu_key(&mut self, key: &str) -> MenuKey {
        let Some(menu) = &mut self.menu else {
            return MenuKey::Pass;
        };
        // A hidden list takes only the grey hint's keys.
        if !menu.open && !matches!(key, "right" | "end") {
            return MenuKey::Pass;
        }
        let count = menu.items.len();
        match key {
            "tab" => {
                let selected = menu.selected;
                return self.accept(selected, false);
            }
            // → and End take the grey hint, as in fish and zsh.
            "right" | "end" => {
                let Some(ghost) = menu.ghost.take() else {
                    return MenuKey::Pass;
                };
                self.menu = None;
                return MenuKey::Type(ghost.into_bytes());
            }
            "enter" if menu.chosen => {
                let selected = menu.selected;
                // A line that's hard to undo is only typed: Enter again
                // runs it, after a look.
                let run = menu.items.get(selected).is_none_or(|i| i.risk.is_none());
                return self.accept(selected, run);
            }
            "down" => menu.select((menu.selected + 1) % count),
            "up" => menu.select((menu.selected + count - 1) % count),
            "pagedown" => menu.select((menu.selected + VISIBLE).min(count - 1)),
            "pageup" => menu.select(menu.selected.saturating_sub(VISIBLE)),
            "escape" => {
                self.dismissed = Some(menu.input.clone());
                self.requested = false;
                self.menu = None;
            }
            _ => return MenuKey::Pass,
        }
        MenuKey::Changed
    }

    /// Takes item `index`: erases what it replaces and types it, then
    /// Return if `run`.
    pub(super) fn accept(&mut self, index: usize, run: bool) -> MenuKey {
        self.requested = false;
        let Some(menu) = self.menu.take() else {
            return MenuKey::Changed;
        };
        let Some(item) = menu.items.get(index) else {
            return MenuKey::Changed;
        };
        // DEL erases a character before the cursor in Bash's and Zsh's line
        // editors.
        let mut bytes = vec![0x7f; item.edit.erase];
        bytes.extend_from_slice(item.edit.text.as_bytes());
        if run {
            // Read back from the screen like a typed command.
            self.pending_command = self.anchor.clone();
            self.await_next_prompt();
            bytes.push(b'\r');
        }
        MenuKey::Type(bytes)
    }
}

/// The whole command after the prompt at `anchor`, on all the rows it
/// wraps onto, if the cursor is still on that prompt's line.
fn command_on(terminal: &Terminal, anchor: &Anchor) -> Option<String> {
    let (_, row) = cursor(terminal);
    let start = anchor.row(terminal, row)?;
    let end = line_end(terminal, row);
    let line = span(terminal, (start, anchor.col), (end, terminal.size().cols));
    let command = termon_suggest::command_at_prompt(&line);
    (!command.is_empty()).then(|| command.to_owned())
}

#[cfg(test)]
mod tests;
