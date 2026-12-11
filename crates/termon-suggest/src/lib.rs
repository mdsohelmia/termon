//! Suggestions for the terminal's completion menu.
//!
//! Everything here is local and pure: the caller supplies what the user has
//! typed at the prompt, their saved command history and the text on screen,
//! and gets back completions that only ever *extend* the input. Accepting one
//! types the missing characters, so the shell's own line editor stays in
//! charge.

mod catalog;

/// A command from the history store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub command: String,
    pub uses: u32,
    /// Unix seconds.
    pub last_used: i64,
    /// Run on the host this session is connected to (others rank lower).
    pub this_host: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A command line run before.
    History,
    /// A common command or subcommand.
    Command,
    /// A word or file name visible in the terminal.
    Screen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// What the menu shows.
    pub label: String,
    /// What accepting types: the rest of the word or line.
    pub insert: String,
    pub kind: Kind,
}

/// Most suggestions shown at once.
pub const LIMIT: usize = 8;
const HISTORY_LIMIT: usize = 5;
const WORD_LIMIT: usize = 5;
/// Longest input that still gets suggestions.
const MAX_INPUT: usize = 512;
/// Longest command kept in history.
pub const MAX_COMMAND: usize = 1024;

/// Completions for `input`, the text between the prompt and the cursor.
pub fn suggest(input: &str, history: &[HistoryEntry], screen: &str) -> Vec<Suggestion> {
    if input.trim().is_empty() || input.len() > MAX_INPUT || input.contains('\n') {
        return Vec::new();
    }
    let mut out: Vec<Suggestion> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |out: &mut Vec<Suggestion>, suggestion: Suggestion| {
        if !suggestion.insert.is_empty()
            && out.len() < LIMIT
            && seen.insert(format!("{input}{}", suggestion.insert))
        {
            out.push(suggestion);
        }
    };

    for command in history_matches(input, history) {
        push(
            &mut out,
            Suggestion {
                insert: command[input.len()..].to_owned(),
                label: command,
                kind: Kind::History,
            },
        );
    }

    let (before, word) = split_current_word(input);
    let words: Vec<&str> = before.split_whitespace().collect();
    let mut added = 0;
    let mut word_suggestion = |out: &mut Vec<Suggestion>, candidate: &str, prefix: &str, kind| {
        if added < WORD_LIMIT && candidate.len() > prefix.len() && candidate.starts_with(prefix) {
            let before = out.len();
            push(
                out,
                Suggestion {
                    label: candidate.to_owned(),
                    insert: candidate[prefix.len()..].to_owned(),
                    kind,
                },
            );
            added += usize::from(out.len() > before);
        }
    };

    // Commands and subcommands.
    if words.is_empty() {
        if !word.is_empty() {
            for command in catalog::COMMANDS {
                word_suggestion(&mut out, command, word, Kind::Command);
            }
        }
    } else if let Some(subcommands) = subcommands_after(&words) {
        for sub in subcommands {
            word_suggestion(&mut out, sub, word, Kind::Command);
        }
    }

    // Words on screen, for arguments: a file name `ls` just printed, a
    // container id from `docker ps`. Inside a path, the part after the last
    // `/` is completed.
    if !words.is_empty() && !word.is_empty() {
        let prefix = word.rsplit('/').next().unwrap_or(word);
        if !prefix.is_empty() {
            for candidate in screen_words(screen) {
                word_suggestion(&mut out, candidate, prefix, Kind::Screen);
            }
        }
    }
    out
}

/// History commands extending `input`: this host's first, then by use and
/// recency. The same command from several hosts is merged.
fn history_matches(input: &str, history: &[HistoryEntry]) -> Vec<String> {
    let mut merged: std::collections::HashMap<&str, (bool, u32, i64)> = Default::default();
    for entry in history {
        if entry.command.len() > input.len() && entry.command.starts_with(input) {
            let slot = merged.entry(&entry.command).or_insert((false, 0, i64::MIN));
            slot.0 |= entry.this_host;
            slot.1 = slot.1.saturating_add(entry.uses);
            slot.2 = slot.2.max(entry.last_used);
        }
    }
    let mut ranked: Vec<_> = merged.into_iter().collect();
    ranked.sort_by(|a, b| {
        (b.1.0, b.1.1, b.1.2)
            .cmp(&(a.1.0, a.1.1, a.1.2))
            .then(a.0.cmp(b.0))
    });
    ranked
        .into_iter()
        .take(HISTORY_LIMIT)
        .map(|(command, _)| command.to_owned())
        .collect()
}

/// `("git ", "che")` for `"git che"`; the word is empty after a space.
fn split_current_word(input: &str) -> (&str, &str) {
    match input.rfind(char::is_whitespace) {
        Some(i) => {
            let space = input[i..].chars().next().map_or(1, char::len_utf8);
            (&input[..i + space], &input[i + space..])
        }
        None => ("", input),
    }
}

/// Subcommands for the word after `words`, if they name a known command.
fn subcommands_after(words: &[&str]) -> Option<&'static [&'static str]> {
    // `sudo systemctl …` completes like `systemctl …`.
    let words = match words.first() {
        Some(&"sudo") => &words[1..],
        _ => words,
    };
    let key = match words {
        [one] => (*one).to_owned(),
        [a, b] => format!("{a} {b}"),
        _ => return None,
    };
    catalog::SUBCOMMANDS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, subs)| *subs)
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

/// The command on a prompt line: the text after the prompt, without a
/// right-hand prompt (zsh `RPROMPT`) separated by a wide gap.
pub fn command_at_prompt(line: &str) -> &str {
    let line = match line.find("    ") {
        Some(gap) => &line[..gap],
        None => line,
    };
    line.trim()
}

/// Whether a command may be saved in history. Commands starting with a space
/// are private (as with `HISTCONTROL=ignorespace`), and anything that looks
/// like it carries a secret is never stored.
pub fn should_record(raw: &str) -> bool {
    let command = raw.trim();
    if command.is_empty()
        || raw.starts_with(' ')
        || command.len() > MAX_COMMAND
        || command.contains(['\n', '\r'])
    {
        return false;
    }
    let lower = command.to_lowercase();
    const SECRET_HINTS: &[&str] = &[
        "passw",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "_key=",
        "authorization:",
        "bearer ",
        "sshpass",
        "private_key",
        "-----begin",
    ];
    if SECRET_HINTS.iter().any(|hint| lower.contains(hint)) {
        return false;
    }
    // `mysql -psecret`: a password glued to -p.
    let mut words = command.split_whitespace();
    if let Some(program) = words.next()
        && ["mysql", "mysqldump", "mariadb", "mysqladmin"].contains(&program)
        && words.any(|w| w.starts_with("-p") && w.len() > 2)
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(command: &str, uses: u32, last_used: i64, this_host: bool) -> HistoryEntry {
        HistoryEntry {
            command: command.into(),
            uses,
            last_used,
            this_host,
        }
    }

    fn labels(suggestions: &[Suggestion]) -> Vec<&str> {
        suggestions.iter().map(|s| s.label.as_str()).collect()
    }

    #[test]
    fn history_extends_the_input_with_this_host_first() {
        let history = [
            entry("systemctl status nginx", 9, 10, false),
            entry("systemctl restart nginx", 1, 5, true),
            entry("systemctl status nginx", 1, 20, true),
            entry("sys", 50, 1, true),
        ];
        let got = suggest("sys", &history, "");
        assert_eq!(
            labels(&got[..2]),
            ["systemctl status nginx", "systemctl restart nginx"]
        );
        assert_eq!(got[0].insert, "temctl status nginx");
        assert_eq!(got[0].kind, Kind::History);
        // The exact input isn't offered again.
        assert!(!labels(&got).contains(&"sys"));
    }

    #[test]
    fn subcommands_follow_known_commands() {
        let got = suggest("git che", &[], "");
        assert_eq!(labels(&got), ["checkout", "cherry-pick"]);
        assert_eq!(got[0].insert, "ckout");

        let got = suggest("sudo systemctl res", &[], "");
        assert_eq!(labels(&got), ["restart"]);

        let got = suggest("docker compose u", &[], "");
        assert_eq!(labels(&got), ["up"]);

        assert_eq!(labels(&suggest("syst", &[], "")), ["systemctl"]);
    }

    #[test]
    fn arguments_complete_from_words_on_screen() {
        let screen = "root@box:~# ls /etc\napache2  apparmor  apt\nnginx.conf\n";
        let got = suggest("cat /etc/ap", &[], screen);
        assert_eq!(labels(&got), ["apt", "apparmor", "apache2"]);
        assert_eq!(got[0].insert, "t");
        assert!(got.iter().all(|s| s.kind == Kind::Screen));
        // The first word only completes to commands, not screen words.
        assert!(
            suggest("ngi", &[], screen)
                .iter()
                .all(|s| s.kind != Kind::Screen)
        );
    }

    #[test]
    fn nothing_for_empty_or_huge_input_and_never_more_than_the_limit() {
        assert!(suggest("", &[], "").is_empty());
        assert!(suggest("   ", &[], "").is_empty());
        assert!(suggest(&"x".repeat(MAX_INPUT + 1), &[], "").is_empty());
        let history: Vec<_> = (0..50)
            .map(|i| entry(&format!("ls {i}"), 1, i, true))
            .collect();
        let screen = (0..50)
            .map(|i| format!("lsfile{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(suggest("ls", &history, &screen).len() <= LIMIT);
    }

    #[test]
    fn secrets_and_private_commands_are_not_recorded() {
        assert!(should_record("systemctl restart nginx"));
        assert!(should_record("ls -la /var/log"));
        for private in [
            " ls -la",
            "export GITHUB_TOKEN=abc",
            "mysql -u root -phunter2",
            "curl -H 'Authorization: Bearer x' https://api",
            "AWS_SECRET_ACCESS_KEY=x aws s3 ls",
            "sshpass -p x ssh host",
            "echo hunter2 | passwd --stdin bob",
            "",
            "a\nb",
        ] {
            assert!(!should_record(private), "{private:?}");
        }
        assert!(!should_record(&"x".repeat(MAX_COMMAND + 1)));
    }

    #[test]
    fn the_right_prompt_is_cut_off() {
        assert_eq!(command_at_prompt("ls -la          ~/src 12:04"), "ls -la");
        assert_eq!(command_at_prompt("  git status  "), "git status");
    }
}
