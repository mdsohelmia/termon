//! Completion for the terminal: what can come next at the shell's prompt.
//!
//! The engine is pure and synchronous. A [`Request`] carries what's typed
//! (the text between the prompt and the cursor), the shell's [`Dialect`],
//! its folder, the command history, the screen, and whatever server data
//! has been fetched so far ([`Data`]). [`Engine::complete`] answers at once
//! with what it can, plus the [`Source`]s it would also use; the caller
//! fetches those in the background (SFTP listings and allow-listed
//! [`RemoteQuery`]s) and asks again. Nothing here does I/O.
//!
//! The pieces:
//! - [`shell`]: the dialect: words, quoting, escaping (Bash, Zsh).
//! - [`spec`]: declarative command specs (built-in JSON, and the user's).
//! - `context`: what the word at the cursor can be.
//! - [`Provider`]s: specs, commands, paths, server queries, history,
//!   screen words. Each fills a [`Collector`]; more can be added.
//! - `matcher`: prefix and fuzzy matching, smart case.
//!
//! Accepting an [`Item`] is an [`Edit`]: erase some characters before the
//! cursor (only when the match isn't a plain prefix) and type the rest,
//! so the shell's own line editor stays in charge.

mod cache;
mod catalog;
mod context;
mod history;
mod matcher;
mod providers;
pub mod remote;
mod risk;
pub mod shell;
pub mod spec;
mod track;

use std::collections::HashSet;

pub use cache::Cache;
pub use context::{Context, Want};
pub use history::{HistoryEntry, Learned, MAX_COMMAND, Usage, command_at_prompt, should_record};
pub use providers::Provider;
pub use remote::{Entry, EntryKind, RemoteQuery, Source};
pub use risk::risk;
pub use shell::{Dialect, Line, Quote};
pub use spec::{SpecError, Specs};
pub use track::{Moves, moves};

/// What an item is, for its label in the menu and its rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A command line run before, or a word used before in this position.
    History,
    /// A program.
    Command,
    Subcommand,
    Option,
    /// An argument's value: a branch, a container, a unit…
    Value,
    Folder,
    File,
    /// A word visible in the terminal.
    Screen,
}

impl Kind {
    /// Ranks kinds among matches of the same quality. Even numbers, so
    /// [`Collector::less_known`] can rank an offer half a step lower.
    fn tier(self) -> u8 {
        match self {
            Self::Subcommand | Self::Value => 10,
            Self::Folder | Self::File | Self::Option => 8,
            Self::Command => 6,
            // A word from history (whole lines rank on their own): the same
            // word from a spec or the server says more.
            Self::History => 4,
            Self::Screen => 2,
        }
    }
}

/// How accepting an item changes the line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Edit {
    /// Characters to delete before the cursor first.
    pub erase: usize,
    /// Text to type.
    pub text: String,
}

/// One completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// What the menu shows.
    pub label: String,
    pub description: Option<String>,
    pub kind: Kind,
    pub edit: Edit,
    /// The label starts with what's typed (rather than matching fuzzily).
    pub prefix: bool,
    /// The label's characters (char indices) that matched what's typed.
    pub matched: Vec<usize>,
    /// How often and when it was used before here, if it was.
    pub used: Option<Usage>,
    /// For a whole command line: why it's hard to undo, if it is.
    pub risk: Option<&'static str>,
    rank: Rank,
}

/// Best first: prefix matches, then history lines, then what was used most
/// in this position, then by kind and match quality.
type Rank = (bool, bool, u32, u8, i32);

/// The engine's answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completion {
    /// Best first.
    pub items: Vec<Item>,
    /// Text to show greyed after the cursor (an inline suggestion); always
    /// extends the input, never erases.
    pub ghost: Option<String>,
    /// Server data that would add items: fetch it and ask again.
    pub needs: Vec<Source>,
}

/// Server data fetched so far.
pub trait Data {
    fn get(&self, source: &Source) -> Option<&[Entry]>;
}

/// No server data at all.
pub struct NoData;

impl Data for NoData {
    fn get(&self, _: &Source) -> Option<&[Entry]> {
        None
    }
}

/// What completion knows about the prompt.
pub struct Request<'a> {
    /// The text between the prompt and the cursor.
    pub input: &'a str,
    /// What's typed after the cursor (empty at the end of the line). The
    /// cursor must be at the end of a word: blank or nothing after it.
    pub after: &'a str,
    pub dialect: Dialect,
    /// The shell's folder, when known.
    pub cwd: Option<&'a str>,
    /// The user's home folder on the server, when known.
    pub home: Option<&'a str>,
    pub history: &'a [HistoryEntry],
    /// The terminal's visible text.
    pub screen: &'a str,
    pub data: &'a dyn Data,
}

/// Everything a provider can look at.
pub struct Scope<'a> {
    pub engine: &'a Engine,
    pub request: &'a Request<'a>,
    pub line: &'a Line,
    pub context: &'a Context<'a>,
    /// Words used before at this position.
    pub learned: &'a Learned,
}

/// Most items returned.
pub const MAX_ITEMS: usize = 50;
/// Longest input that still gets completions.
pub const MAX_INPUT: usize = 1024;

/// The completion engine: specs and providers.
pub struct Engine {
    specs: Specs,
    providers: Vec<Box<dyn Provider>>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new(Specs::built_in())
    }
}

impl Engine {
    /// An engine with the standard providers.
    pub fn new(specs: Specs) -> Self {
        Self {
            specs,
            providers: vec![
                Box::new(providers::HistoryLines),
                Box::new(providers::SpecProvider),
                Box::new(providers::CommandProvider),
                Box::new(providers::RemoteProvider),
                Box::new(providers::PathProvider),
                Box::new(providers::ScreenProvider),
                // Last: only words no other provider offered.
                Box::new(providers::HistoryWords),
            ],
        }
    }

    pub fn with_provider(mut self, provider: impl Provider + 'static) -> Self {
        self.providers.push(Box::new(provider));
        self
    }

    pub fn specs(&self) -> &Specs {
        &self.specs
    }

    pub fn complete(&self, request: &Request<'_>) -> Completion {
        let input = request.input;
        let mid_word = request.after.starts_with(|c: char| !c.is_whitespace());
        if input.len() + request.after.len() > MAX_INPUT || input.contains(['\n', '\r']) || mid_word
        {
            return Completion::default();
        }
        let line = request.dialect.parse(input);
        let context = context::resolve(&self.specs, &line);
        let learned = Learned::from_history(&line.words, request.history);
        let scope = Scope {
            engine: self,
            request,
            line: &line,
            context: &context,
            learned: &learned,
        };
        let mut out = Collector {
            line: &line,
            dialect: request.dialect,
            value_prefix: &context.value_prefix,
            learned: &learned,
            at_end: request.after.is_empty(),
            items: Vec::new(),
            seen: HashSet::new(),
            needs: Vec::new(),
        };
        for provider in &self.providers {
            provider.provide(&scope, &mut out);
        }
        out.finish()
    }
}

/// A completion a provider found, before matching.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// What's shown and matched against the typed text.
    pub label: String,
    /// The word's new value (unescaped), from the start of what's matched:
    /// for a path, with the folder part.
    pub value: String,
    pub description: Option<String>,
    pub kind: Kind,
    /// A space follows (not after a folder or `--opt=`).
    pub ends_word: bool,
}

/// Gathers providers' candidates: matches them, works out their edits,
/// drops duplicates.
pub struct Collector<'a> {
    line: &'a Line,
    dialect: Dialect,
    value_prefix: &'a str,
    learned: &'a Learned,
    /// The cursor is at the end of the line (not before other words), so
    /// a completed word gets its space.
    at_end: bool,
    items: Vec<Item>,
    seen: HashSet<Edit>,
    needs: Vec<Source>,
}

impl Collector<'_> {
    /// How much `value` was used here before. A value with a suffix
    /// counts uses of its stem (`nginx` for `nginx.service`).
    fn learned(&self, value: &str, kind: Kind) -> Option<(u32, Usage)> {
        let full = format!("{}{value}", self.value_prefix);
        self.learned.get(&full).or_else(|| {
            let (stem, _) = value.rsplit_once('.')?;
            (kind == Kind::Value && !stem.is_empty())
                .then(|| self.learned.get(&format!("{}{stem}", self.value_prefix)))
                .flatten()
        })
    }

    /// Offers `candidate` if its label matches `typed`: by prefix, or also
    /// fuzzily if `fuzzy`.
    pub fn offer(&mut self, typed: &str, candidate: Candidate, fuzzy: bool) {
        if candidate.label == typed || !remote::usable(&candidate.value) {
            return;
        }
        let Some(found) = matcher::matches(typed, &candidate.label) else {
            return;
        };
        if !found.prefix && !fuzzy {
            return;
        }
        let edit = self.edit(&candidate.value, candidate.ends_word);
        if (edit.erase == 0 && edit.text.is_empty()) || !self.seen.insert(edit.clone()) {
            return;
        }
        let learned = self.learned(&candidate.value, candidate.kind);
        self.items.push(Item {
            rank: (
                found.prefix,
                false,
                learned.map_or(0, |(weight, _)| weight),
                candidate.kind.tier(),
                found.score,
            ),
            label: candidate.label,
            description: candidate.description,
            kind: candidate.kind,
            edit,
            prefix: found.prefix,
            matched: found.positions,
            used: learned.map(|(_, usage)| usage),
            risk: None,
        });
    }

    /// Runs `offer` with what it offers ranked just below other items of
    /// the same kind and match (`cat` before `cache_check`, which is only
    /// on the server's `PATH`).
    pub fn less_known(&mut self, offer: impl FnOnce(&mut Self)) {
        let start = self.items.len();
        offer(self);
        for item in &mut self.items[start..] {
            item.rank.3 = item.rank.3.saturating_sub(1);
        }
    }

    /// Offers each of `names` (a command and its aliases) as one kind.
    pub fn offer_names(
        &mut self,
        typed: &str,
        names: &[String],
        description: Option<&str>,
        kind: Kind,
    ) {
        for name in names {
            self.offer(
                typed,
                Candidate {
                    label: name.clone(),
                    value: name.clone(),
                    description: description.map(str::to_owned),
                    kind,
                    ends_word: true,
                },
                true,
            );
        }
    }

    /// Offers shell text to type as it is (a word from history, quotes
    /// and `$VARIABLES` intact), if `label` extends `typed`.
    pub fn offer_literal(
        &mut self,
        typed: &str,
        label: String,
        text: &str,
        description: Option<String>,
        kind: Kind,
    ) {
        if label == typed || text.chars().any(char::is_control) || text.len() > remote::MAX_VALUE {
            return;
        }
        let Some(found) = matcher::matches(typed, &label).filter(|m| m.prefix) else {
            return;
        };
        let current = &self.line.current.raw;
        let space = if self.at_end { " " } else { "" };
        let edit = match text.strip_prefix(current.as_str()) {
            Some(rest) => Edit {
                erase: 0,
                text: format!("{rest}{space}"),
            },
            None => Edit {
                erase: current.chars().count(),
                text: format!("{text}{space}"),
            },
        };
        if !self.seen.insert(edit.clone()) {
            return;
        }
        let learned = self.learned.get(&label);
        self.items.push(Item {
            rank: (
                found.prefix,
                false,
                learned.map_or(0, |(weight, _)| weight),
                kind.tier(),
                found.score,
            ),
            label,
            description,
            kind,
            edit,
            prefix: true,
            matched: found.positions,
            used: learned.map(|(_, usage)| usage),
            risk: None,
        });
    }

    /// Offers a whole command line that extends the input (`typed` bytes),
    /// at the end of the line only.
    pub fn offer_line(&mut self, command: String, typed: usize, used: Option<Usage>) {
        let Some(rest) = command.get(typed..).filter(|_| self.at_end) else {
            return;
        };
        let edit = Edit {
            erase: 0,
            text: rest.to_owned(),
        };
        if rest.is_empty() || !self.seen.insert(edit.clone()) {
            return;
        }
        // Kept in history's own order.
        let order = self.items.iter().filter(|i| i.rank.1).count();
        self.items.push(Item {
            rank: (true, true, 0, u8::MAX, -(order as i32)),
            risk: risk::risk(&command),
            matched: (0..command[..typed].chars().count()).collect(),
            label: command,
            description: None,
            kind: Kind::History,
            edit,
            prefix: true,
            used,
        });
    }

    /// Notes server data that would add items.
    pub fn need(&mut self, source: Source) {
        if !self.needs.contains(&source) {
            self.needs.push(source);
        }
    }

    /// How to turn the current word into `value` (after any `--opt=`), as
    /// the shell will read it, then a space if `ends_word`.
    fn edit(&self, value: &str, ends_word: bool) -> Edit {
        let current = &self.line.current;
        let full = format!("{}{value}", self.value_prefix);
        // Inside an open quote, keep the quote and escape for it.
        let quoted = (current.quote != Quote::None)
            .then(|| {
                let (raw_at, value_at) = current.quote_at;
                let before_raw = current.raw.get(..raw_at)?;
                let before_value = current.value.get(..value_at)?;
                let rest = full.strip_prefix(before_value)?;
                let opener = &current.raw[raw_at..];
                let (open, close) = if opener.starts_with("$'") {
                    ("$'", '\'')
                } else if current.quote == Quote::Single {
                    ("'", '\'')
                } else {
                    ("\"", '"')
                };
                let mut raw = format!(
                    "{before_raw}{open}{}",
                    self.dialect.escape(rest, current.quote)
                );
                if ends_word {
                    raw.push(close);
                }
                Some(raw)
            })
            .flatten();
        let mut raw = quoted.unwrap_or_else(|| self.dialect.escape(&full, Quote::None));
        // Before other words there's already a blank after the cursor.
        if ends_word && self.at_end {
            raw.push(' ');
        }
        match raw.strip_prefix(current.raw.as_str()) {
            Some(rest) => Edit {
                erase: 0,
                text: rest.to_owned(),
            },
            None => Edit {
                erase: current.raw.chars().count(),
                text: raw,
            },
        }
    }

    fn finish(mut self) -> Completion {
        self.items
            .sort_by(|a, b| b.rank.cmp(&a.rank).then_with(|| a.label.cmp(&b.label)));
        self.items.truncate(MAX_ITEMS);
        let ghost = self.ghost();
        Completion {
            items: self.items,
            ghost,
            needs: self.needs,
        }
    }

    /// The inline suggestion: the best history line, or else the only
    /// completion that just extends the word.
    fn ghost(&self) -> Option<String> {
        // Mid-line, the hint would cover what's after the cursor.
        if !self.at_end {
            return None;
        }
        let first = self.items.first()?;
        if first.rank.1 {
            return Some(first.edit.text.clone());
        }
        let mut extending = self.items.iter().filter(|i| i.prefix && i.edit.erase == 0);
        let only = extending.next()?;
        (extending.next().is_none() && !self.line.current.value.is_empty())
            .then(|| only.edit.text.clone())
    }
}

#[cfg(test)]
mod tests;
