//! What the word at the cursor can be, worked out from the words before it
//! and the command's spec.

use std::collections::HashSet;

use crate::shell::Line;
use crate::spec::{Arg, Opt, Spec, Specs};

/// One kind of thing the current word can be.
#[derive(Debug, Clone, Copy)]
pub enum Want<'s> {
    /// A command name (the first word).
    Command,
    /// One of a spec's subcommands.
    Subcommand(&'s Spec),
    /// An option of the command being typed.
    Option(&'s Opt),
    /// A value for an argument (positional, or an option's).
    Value(&'s Arg),
    /// A file path, as shells complete by default.
    Path { folders_only: bool },
}

/// Where the cursor is, for providers.
#[derive(Debug, Clone, Default)]
pub struct Context<'s> {
    pub wants: Vec<Want<'s>>,
    /// The command's words up to the cursor (wrappers like `sudo` left out).
    pub words: Vec<String>,
    /// Kept in front of a value: `--color=` when completing `--color=al`.
    pub value_prefix: String,
    /// What's typed of the value being completed.
    pub typed: String,
}

/// The longest chain of words walked.
const MAX_WORDS: usize = 256;

/// Works out what `line`'s current word can be.
pub fn resolve<'s>(specs: &'s Specs, line: &Line) -> Context<'s> {
    let mut cx = Context {
        typed: line.current.value.clone(),
        ..Context::default()
    };
    if line.comment || line.words.len() > MAX_WORDS {
        return cx;
    }
    if line.redirect {
        cx.wants.push(Want::Path {
            folders_only: false,
        });
        return cx;
    }
    command(specs, &line.words, &mut cx);
    cx
}

/// A command line: environment assignments, then the program, then its
/// words.
fn command<'s>(specs: &'s Specs, words: &[String], cx: &mut Context<'s>) {
    let words = &words[words.iter().take_while(|w| is_assignment(w)).count()..];
    cx.words = words.to_vec();
    let Some((program, rest)) = words.split_first() else {
        // The first word: a command, or a path to one (`./run.sh`).
        if cx.typed.contains('/') {
            cx.wants.push(Want::Path {
                folders_only: false,
            });
        } else if !is_assignment(&cx.typed) {
            cx.wants.push(Want::Command);
        }
        return;
    };
    match specs.get(program) {
        Some(spec) => walk(specs, spec, rest, cx),
        None if !cx.typed.starts_with('-') => cx.wants.push(Want::Path {
            folders_only: false,
        }),
        None => {}
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Walks `words` through `spec`, then says what can come next.
fn walk<'s>(specs: &'s Specs, spec: &'s Spec, words: &[String], cx: &mut Context<'s>) {
    let mut node = spec;
    // Options from enclosing commands still valid here.
    let mut inherited: Vec<&'s Opt> = Vec::new();
    let mut used: HashSet<&'s str> = HashSet::new();
    // Names that options on the line rule out.
    let mut excluded: HashSet<&'s str> = HashSet::new();
    let mut arg_index = 0;
    let mut pending: Option<&'s Arg> = None;
    let mut options_ended = false;

    for (i, word) in words.iter().enumerate() {
        if pending.take().is_some() {
            continue;
        }
        if !options_ended && word == "--" {
            options_ended = true;
            continue;
        }
        if !options_ended && word.len() > 1 && word.starts_with('-') {
            for (opt, needs_value) in find_options(node, &inherited, word) {
                used.extend(opt.name.iter().map(String::as_str));
                excluded.extend(opt.exclusive_on.iter().map(String::as_str));
                if needs_value {
                    pending = opt.args.first();
                }
            }
            continue;
        }
        if arg_index == 0
            && let Some(sub) = node.subcommand(word)
        {
            inherited.extend(node.options.iter().filter(|o| o.persistent));
            node = sub;
            continue;
        }
        let Some(arg) = positional(node, arg_index) else {
            continue;
        };
        if arg.command {
            // `sudo -u deploy systemctl …`: the rest is a command.
            command(specs, &words[i..], cx);
            return;
        }
        if !arg.variadic {
            arg_index += 1;
        }
    }

    if let Some(arg) = pending {
        cx.wants.push(Want::Value(arg));
        return;
    }
    if !options_ended && cx.typed.starts_with('-') {
        // `--color=al`: a value glued to its option.
        if let Some((name, value)) = cx.typed.split_once('=')
            && let Some(opt) =
                all_options(node, &inherited).find(|o| o.name.iter().any(|n| n == name))
            && let Some(arg) = opt.args.first()
        {
            cx.value_prefix = format!("{name}=");
            cx.typed = value.to_owned();
            cx.wants.push(Want::Value(arg));
            return;
        }
        for opt in all_options(node, &inherited) {
            let again = opt.repeatable || !opt.name.iter().any(|n| used.contains(n.as_str()));
            let ruled_out = opt.name.iter().any(|n| excluded.contains(n.as_str()))
                || opt.exclusive_on.iter().any(|n| used.contains(n.as_str()));
            if again && !ruled_out {
                cx.wants.push(Want::Option(opt));
            }
        }
        return;
    }
    if arg_index == 0 && !node.subcommands.is_empty() {
        cx.wants.push(Want::Subcommand(node));
    }
    match &node.args {
        // No arguments declared: anything, as files.
        None if node.subcommands.is_empty() => cx.wants.push(Want::Path {
            folders_only: false,
        }),
        None => {}
        Some(_) => {
            if let Some(arg) = positional(node, arg_index) {
                if arg.command {
                    cx.wants.push(Want::Command);
                } else {
                    cx.wants.push(Want::Value(arg));
                }
            }
        }
    }
}

/// The argument at `index`, or the last one if it takes every remaining
/// word.
fn positional(node: &Spec, index: usize) -> Option<&Arg> {
    let args = node.args.as_deref()?;
    args.get(index)
        .or_else(|| args.last().filter(|a| a.variadic))
}

fn all_options<'s>(node: &'s Spec, inherited: &[&'s Opt]) -> impl Iterator<Item = &'s Opt> {
    node.options.iter().chain(inherited.to_vec())
}

/// The options in `word`, and whether the next word is the last one's
/// value. `-xvf` is three short options; `--opt=value` and `-n5` carry
/// their value.
fn find_options<'s>(node: &'s Spec, inherited: &[&'s Opt], word: &str) -> Vec<(&'s Opt, bool)> {
    let find = |name: &str| all_options(node, inherited).find(|o| o.name.iter().any(|n| n == name));
    if let Some(opt) = find(word) {
        return vec![(opt, opt.takes_value())];
    }
    if let Some((name, _)) = word.split_once('=')
        && let Some(opt) = find(name)
    {
        return vec![(opt, false)];
    }
    let mut found = Vec::new();
    if !word.starts_with("--") {
        let letters: Vec<char> = word[1..].chars().collect();
        for (i, letter) in letters.iter().enumerate() {
            let Some(opt) = find(&format!("-{letter}")) else {
                break;
            };
            if opt.takes_value() {
                // `-n5`: the rest is the value; `-n`: the next word is.
                found.push((opt, i + 1 == letters.len()));
                break;
            }
            found.push((opt, false));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::parse;

    fn wants(input: &str) -> Vec<String> {
        let specs = Specs::built_in();
        resolve(&specs, &parse(input))
            .wants
            .iter()
            .map(|w| match w {
                Want::Command => "command".to_owned(),
                Want::Subcommand(spec) => format!("sub:{}", spec.name[0]),
                Want::Option(opt) => format!("opt:{}", opt.name[0]),
                Want::Value(arg) => format!("value:{}", arg.name.clone().unwrap_or_default()),
                Want::Path { folders_only } => format!("path:{folders_only}"),
            })
            .collect()
    }

    #[test]
    fn the_first_word_is_a_command() {
        assert_eq!(wants("gi"), ["command"]);
        assert_eq!(wants("FOO=1 gi"), ["command"]);
        assert_eq!(wants("./ru"), ["path:false"]);
        assert_eq!(wants("ls | gr"), ["command"]);
    }

    #[test]
    fn subcommands_then_their_arguments() {
        assert_eq!(wants("git ch"), ["sub:git"]);
        assert_eq!(wants("git checkout ma"), ["value:branch or path"]);
        assert_eq!(wants("git remote add "), ["value:name"]);
        assert_eq!(wants("git remote add origin "), ["value:url"]);
        assert_eq!(wants("docker compose logs "), ["value:service"]);
        assert_eq!(wants("cd "), ["value:folder"]);
        // No spec: paths.
        assert_eq!(wants("frobnicate "), ["path:false"]);
    }

    #[test]
    fn options_and_their_values() {
        let opts = wants("git commit --a");
        assert!(opts.contains(&"opt:-a".to_owned()) && opts.contains(&"opt:--amend".to_owned()));
        assert_eq!(wants("git commit -m "), ["value:message"]);
        assert_eq!(wants("journalctl -u "), ["value:unit"]);
        assert_eq!(wants("journalctl -fu "), ["value:unit"]);
        assert_eq!(wants("journalctl -n5 "), Vec::<String>::new());
        // `--opt=value`.
        let specs = Specs::built_in();
        let cx = resolve(&specs, &parse("grep --color=al"));
        assert_eq!(
            (cx.value_prefix.as_str(), cx.typed.as_str()),
            ("--color=", "al")
        );
        // Persistent options reach subcommands; used ones aren't offered again.
        assert!(wants("cargo test --rel").contains(&"opt:-r".to_owned()));
        assert!(!wants("ls -l -").contains(&"opt:-l".to_owned()));
        // Built-in specs say which options can't go together.
        assert!(!wants("git reset --hard --").contains(&"opt:--soft".to_owned()));
        assert!(!wants("tar -J -").contains(&"opt:-z".to_owned()));
    }

    #[test]
    fn wrappers_complete_the_command_they_run() {
        assert_eq!(wants("sudo "), ["command"]);
        assert_eq!(wants("sudo -u "), ["value:user"]);
        assert_eq!(wants("sudo -u deploy systemctl re"), ["sub:systemctl"]);
        assert_eq!(wants("sudo systemctl restart ng"), ["value:unit"]);
        assert_eq!(wants("watch -n 2 docker p"), ["sub:docker"]);
        assert_eq!(wants("docker exec -it web "), ["command"]);
    }

    #[test]
    fn redirections_and_comments() {
        assert_eq!(wants("echo hi > ou"), ["path:false"]);
        assert!(wants("ls # gi").is_empty());
    }
}
