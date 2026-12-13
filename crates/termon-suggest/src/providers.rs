//! The providers: each turns the cursor's context into candidates from
//! one place (specs, paths, the server, history, the screen).
//!
//! A provider never fetches: it reads what the request's [`crate::Data`]
//! already holds and names what's missing with [`Collector::need`].

use crate::context::Want;
use crate::remote::{EntryKind, RemoteQuery, Source};
use crate::spec::Template;
use crate::{Candidate, Collector, Kind, Scope, catalog, history};

/// A source of completions. Add one with [`crate::Engine::with_provider`].
pub trait Provider: Send + Sync {
    fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>);
}

/// Subcommands, options and fixed values from specs.
pub(crate) struct SpecProvider;

impl Provider for SpecProvider {
    fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>) {
        let typed = scope.context.typed.as_str();
        for want in &scope.context.wants {
            match want {
                Want::Subcommand(spec) => {
                    for sub in &spec.subcommands {
                        out.offer_names(
                            typed,
                            &sub.name,
                            sub.description.as_deref(),
                            Kind::Subcommand,
                        );
                    }
                }
                Want::Option(opt) => {
                    // Fuzzy matching on options mostly finds noise.
                    for name in &opt.name {
                        // Used as `--color=always` here before: offered as
                        // `--color=`, ready for the value.
                        let glued = name.starts_with("--")
                            && !opt.args.is_empty()
                            && scope.learned.glued(name);
                        let value = if glued {
                            format!("{name}=")
                        } else {
                            name.clone()
                        };
                        out.offer(
                            typed,
                            Candidate {
                                label: value.clone(),
                                value,
                                description: opt.description.clone(),
                                kind: Kind::Option,
                                ends_word: !glued,
                            },
                            false,
                        );
                    }
                }
                Want::Value(arg) => {
                    for suggestion in &arg.suggestions {
                        out.offer(
                            typed,
                            Candidate {
                                label: suggestion.name.clone(),
                                value: suggestion.name.clone(),
                                description: suggestion.description.clone(),
                                kind: Kind::Value,
                                // `-o StrictHostKeyChecking=` goes on.
                                ends_word: !suggestion.name.ends_with('='),
                            },
                            true,
                        );
                    }
                }
                Want::Command | Want::Path { .. } => {}
            }
        }
    }
}

/// Command names: common ones, ones with specs, and programs on the
/// server's `PATH`.
pub(crate) struct CommandProvider;

impl Provider for CommandProvider {
    fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>) {
        let typed = scope.context.typed.as_str();
        if typed.is_empty()
            || !scope
                .context
                .wants
                .iter()
                .any(|w| matches!(w, Want::Command))
        {
            return;
        }
        for (name, description) in scope.engine.specs.commands() {
            out.offer_names(typed, &[name.to_owned()], description, Kind::Command);
        }
        for name in catalog::COMMANDS {
            out.offer_names(typed, &[(*name).to_owned()], None, Kind::Command);
        }
        let source = Source::Query {
            query: RemoteQuery::Commands,
            cwd: None,
        };
        match scope.request.data.get(&source) {
            // Programs Termon knows nothing about rank after those it does.
            Some(entries) => out.less_known(|out| {
                for entry in entries {
                    out.offer_names(
                        typed,
                        std::slice::from_ref(&entry.value),
                        None,
                        Kind::Command,
                    );
                }
            }),
            None => out.need(source),
        }
    }
}

/// Values from the server: allow-listed queries named by specs.
pub(crate) struct RemoteProvider;

impl Provider for RemoteProvider {
    fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>) {
        let typed = scope.context.typed.as_str();
        for want in &scope.context.wants {
            let Want::Value(arg) = want else { continue };
            for &query in &arg.generators {
                let cwd = match (query.uses_cwd(), scope.request.cwd) {
                    (true, Some(cwd)) => Some(cwd.to_owned()),
                    // Without the shell's folder the answer would be wrong.
                    (true, None) => continue,
                    (false, _) => None,
                };
                let source = Source::Query { query, cwd };
                let Some(entries) = scope.request.data.get(&source) else {
                    out.need(source);
                    continue;
                };
                for entry in entries {
                    out.offer(
                        typed,
                        Candidate {
                            label: entry.value.clone(),
                            value: entry.value.clone(),
                            description: entry.description.clone(),
                            kind: Kind::Value,
                            ends_word: true,
                        },
                        true,
                    );
                }
            }
        }
    }
}

/// File and folder names, listed over SFTP.
pub(crate) struct PathProvider;

impl Provider for PathProvider {
    fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>) {
        let folders_only = match scope.context.wants.iter().find_map(|want| match want {
            Want::Path { folders_only } => Some(*folders_only),
            Want::Value(arg) => arg.template.map(|t| t == Template::Folders),
            _ => None,
        }) {
            Some(folders_only) => folders_only,
            None => return,
        };
        let typed = scope.context.typed.as_str();
        // `src/ma` lists `src/` and matches `ma`.
        let (dir, name) = match typed.rfind('/') {
            Some(i) => typed.split_at(i + 1),
            None => ("", typed),
        };
        // A whole folder after every space is noise: list once something
        // is typed (a letter, `/`, `./`, `~/`).
        if typed.is_empty() {
            return;
        }
        let Some(folder) = resolve_folder(dir, scope.request.cwd, scope.request.home) else {
            return;
        };
        let source = Source::Folder(folder);
        let Some(entries) = scope.request.data.get(&source) else {
            out.need(source);
            return;
        };
        for entry in entries {
            let is_folder = entry.kind == EntryKind::Folder;
            if (folders_only && !is_folder)
                || entry.value == "."
                || entry.value == ".."
                || (entry.value.starts_with('.') && !name.starts_with('.'))
            {
                continue;
            }
            let label = if is_folder {
                format!("{}/", entry.value)
            } else {
                entry.value.clone()
            };
            out.offer(
                name,
                Candidate {
                    value: format!("{dir}{label}"),
                    label,
                    description: None,
                    kind: if is_folder { Kind::Folder } else { Kind::File },
                    ends_word: !is_folder,
                },
                true,
            );
        }
    }
}

/// The absolute folder (ending in `/`) that `dir`, the typed part before
/// the last `/`, names; `None` when it can't be known.
fn resolve_folder(dir: &str, cwd: Option<&str>, home: Option<&str>) -> Option<String> {
    let joined = if dir.starts_with('/') {
        dir.to_owned()
    } else if dir == "~/" || dir.starts_with("~/") {
        format!("{}/{}", home?.trim_end_matches('/'), &dir[2..])
    } else if dir.starts_with('~') || dir.contains('$') || dir.contains('`') {
        // `~user/`, variables and substitutions: the shell's business.
        return None;
    } else {
        format!("{}/{dir}", cwd?.trim_end_matches('/'))
    };
    (!joined.contains('\0')).then_some(joined)
}

/// Commands run before that extend the whole input.
pub(crate) struct HistoryLines;

impl Provider for HistoryLines {
    fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>) {
        let request = scope.request;
        if request.input.trim().is_empty() {
            return;
        }
        for (command, usage) in history::history_matches(request.input, request.history) {
            out.offer_line(command, request.input.len(), Some(usage));
        }
    }
}

/// Words that followed the same words before (`ssh ` → hosts connected
/// to), typed back as written. Runs last, so a word another provider knows
/// (a subcommand, a file) keeps its description; it's ranked up anyway.
pub(crate) struct HistoryWords;

impl Provider for HistoryWords {
    fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>) {
        let arguments = scope
            .context
            .wants
            .iter()
            .any(|w| matches!(w, Want::Value(_) | Want::Path { .. }));
        if !arguments || !scope.context.value_prefix.is_empty() {
            return;
        }
        let typed = scope.context.typed.as_str();
        for (value, raw, _) in scope.learned.words() {
            if value.starts_with('-') || value.is_empty() {
                continue;
            }
            // `$VAR` stays a variable.
            out.offer_literal(
                typed,
                value.to_owned(),
                raw,
                Some("used before".into()),
                Kind::History,
            );
        }
    }
}

/// Words visible in the terminal, for arguments: a file `ls` just printed,
/// a container id from `docker ps`.
pub(crate) struct ScreenProvider;

impl Provider for ScreenProvider {
    fn provide(&self, scope: &Scope<'_>, out: &mut Collector<'_>) {
        let typed = scope.context.typed.as_str();
        let arguments = scope
            .context
            .wants
            .iter()
            .any(|w| matches!(w, Want::Value(_) | Want::Path { .. }));
        if scope.line.words.is_empty() || typed.is_empty() || !arguments {
            return;
        }
        // Inside a path, the part after the last `/`.
        let (dir, name) = match typed.rfind('/') {
            Some(i) => typed.split_at(i + 1),
            None => ("", typed),
        };
        if name.is_empty() {
            return;
        }
        for word in screen_words(scope.request.screen) {
            out.offer(
                name,
                Candidate {
                    label: word.to_owned(),
                    value: format!("{dir}{word}"),
                    description: None,
                    kind: Kind::Screen,
                    ends_word: false,
                },
                false,
            );
        }
    }
}

/// Distinct words in `screen`, most recent (lowest on screen) first.
fn screen_words(screen: &str) -> Vec<&str> {
    let is_word_char =
        |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '~' | '@' | '+' | ':');
    let mut seen = std::collections::HashSet::new();
    let mut words = Vec::new();
    for line in screen.lines().rev() {
        for token in line.split(|c: char| !is_word_char(c)).rev() {
            let token = token.trim_end_matches([':', '.']);
            // Path pieces complete one at a time.
            for part in token.rsplit('/') {
                if (2..=128).contains(&part.len())
                    && part.chars().any(char::is_alphanumeric)
                    && seen.insert(part)
                {
                    words.push(part);
                }
            }
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_resolve_against_the_shell() {
        let (cwd, home) = (Some("/srv/app"), Some("/home/me"));
        assert_eq!(resolve_folder("", cwd, home).as_deref(), Some("/srv/app/"));
        assert_eq!(
            resolve_folder("src/", cwd, home).as_deref(),
            Some("/srv/app/src/")
        );
        assert_eq!(
            resolve_folder("/etc/", None, None).as_deref(),
            Some("/etc/")
        );
        assert_eq!(
            resolve_folder("~/", cwd, home).as_deref(),
            Some("/home/me/")
        );
        assert_eq!(
            resolve_folder("~/.ssh/", cwd, home).as_deref(),
            Some("/home/me/.ssh/")
        );
        assert_eq!(resolve_folder("src/", None, home), None);
        assert_eq!(resolve_folder("~bob/", cwd, home), None);
        assert_eq!(resolve_folder("$HOME/", cwd, home), None);
    }
}
