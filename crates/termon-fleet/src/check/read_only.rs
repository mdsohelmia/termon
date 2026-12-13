//! The read-only check: a pipeline of allow-listed tools with allow-listed
//! flags, and no shell syntax beyond `|` and two harmless redirections.

use super::tools::{check_filter, check_first};
use super::unwrap::unwrap;
use crate::words::{Token, tokenize};

/// Text that is never allowed anywhere, even inside quotes: command
/// substitution, `$'…'`/`$"…"` quoting, and newlines.
const NEVER: [&str; 6] = ["$'", "$\"", "$(", "`", "\n", "\r"];

/// `Ok` if `command` is a read-only check that may run on many hosts at once.
pub fn read_only(command: &str) -> Result<(), String> {
    check_pipeline(&pipeline(command)?)
}

/// Like [`read_only`], but wrappers (`sudo`, `env`, `timeout`, …) are peeled
/// off each segment first: does the command underneath only read?
pub(super) fn read_only_unwrapped(command: &str) -> Result<(), String> {
    let segs = pipeline(command)?
        .iter()
        .map(|seg| {
            let inner = unwrap(seg);
            if inner.scripts.is_empty() && !inner.words.is_empty() {
                Ok(inner.words)
            } else {
                Err(format!("`{}` runs another command.", seg.join(" ")))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    check_pipeline(&segs)
}

/// The segments of a pipe, as words, once the shell syntax checks pass.
fn pipeline(command: &str) -> Result<Vec<Vec<String>>, String> {
    let text = command.trim();
    if text.is_empty() {
        return Err("The command is empty.".into());
    }
    if let Some(bad) = NEVER.iter().find(|bad| text.contains(*bad)) {
        return Err(format!(
            "“{}” isn’t allowed in a read-only check.",
            bad.escape_debug()
        ));
    }
    // Bash splits words at spaces and tabs only; other blanks and control
    // characters would make this check and the shell disagree.
    if let Some(c) = text
        .chars()
        .find(|&c| c != '\t' && (c.is_control() || (c.is_whitespace() && c != ' ')))
    {
        return Err(format!(
            "“{}” isn’t allowed in a read-only check.",
            c.escape_debug()
        ));
    }
    let tokens = tokenize(text).ok_or("The quotes don’t balance.")?;
    let mut segs: Vec<Vec<String>> = vec![Vec::new()];
    for token in tokens {
        match token {
            Token::Quiet => {}
            Token::Op('|') => segs.push(Vec::new()),
            Token::Op(c) => {
                return Err(format!("“{c}” isn’t allowed in a read-only check."));
            }
            Token::Word(w) => {
                if w.expands {
                    return Err(format!(
                        "`{}`: `$`, `{{` and `}}` aren’t allowed in a read-only check; quote them \
                         with single quotes.",
                        w.text
                    ));
                }
                // A glob can expand to a file named like a flag (`-delete`,
                // `-o…`); anchored at a folder it can't.
                let anchored = ["/", "./", "../", "~/"]
                    .iter()
                    .any(|p| w.text.starts_with(p));
                if w.glob && !anchored {
                    return Err(format!(
                        "`{}`: start a wildcard with `/` or `./` so it can’t expand to a flag.",
                        w.text
                    ));
                }
                if let Some(seg) = segs.last_mut() {
                    seg.push(w.text);
                }
            }
        }
    }
    if segs.iter().any(Vec::is_empty) {
        return Err("Every part of the pipe needs a command.".into());
    }
    Ok(segs)
}

fn check_pipeline(segs: &[Vec<String>]) -> Result<(), String> {
    let Some((first, rest)) = segs.split_first() else {
        return Err("The command is empty.".into());
    };
    check_first(first)?;
    rest.iter().try_for_each(|seg| check_filter(seg))
}
