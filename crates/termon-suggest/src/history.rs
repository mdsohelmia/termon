//! The saved command history: what's worth saving, and the commands that
//! extend what's typed.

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

/// Longest command kept in history.
pub const MAX_COMMAND: usize = 1024;
/// Most whole-line history items offered.
const HISTORY_LIMIT: usize = 5;

/// History commands extending `input`: this host's first, then by use and
/// recency. The same command from several hosts is merged.
pub(crate) fn history_matches(input: &str, history: &[HistoryEntry]) -> Vec<(String, Usage)> {
    let mut merged: std::collections::HashMap<&str, (bool, Usage)> = Default::default();
    for entry in history {
        if entry.command.len() > input.len() && entry.command.starts_with(input) {
            let (this_host, usage) = merged.entry(&entry.command).or_insert((
                false,
                Usage {
                    uses: 0,
                    last_used: i64::MIN,
                },
            ));
            *this_host |= entry.this_host;
            usage.uses = usage.uses.saturating_add(entry.uses);
            usage.last_used = usage.last_used.max(entry.last_used);
        }
    }
    let mut ranked: Vec<_> = merged.into_iter().collect();
    ranked.sort_by(|a, b| {
        (b.1.0, b.1.1.uses, b.1.1.last_used)
            .cmp(&(a.1.0, a.1.1.uses, a.1.1.last_used))
            .then(a.0.cmp(b.0))
    });
    ranked
        .into_iter()
        .take(HISTORY_LIMIT)
        .map(|(command, (_, usage))| (command.to_owned(), usage))
        .collect()
}

/// How often and when something was used: shown beside history items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub uses: u32,
    /// Unix seconds.
    pub last_used: i64,
}

/// Words used before at the cursor's position: after the same words, in
/// commands run before (this host's count double). Keyed by the word's
/// value; ranks completions of the same word higher.
#[derive(Debug, Default)]
pub struct Learned {
    words: std::collections::HashMap<String, (u32, Usage, String)>,
}

/// History entries read for learning.
const LEARN_SCAN: usize = 500;

impl Learned {
    pub(crate) fn from_history(words: &[String], history: &[HistoryEntry]) -> Self {
        let mut learned = Self::default();
        if words.is_empty() {
            return learned;
        }
        // Each command of a line counts (`systemctl status ssh | head`
        // teaches `ssh` after `systemctl status`).
        let commands = history.iter().rev().take(LEARN_SCAN).flat_map(|entry| {
            crate::shell::commands(&format!("{} ", entry.command))
                .into_iter()
                .map(move |past| (entry, past))
        });
        for (entry, past) in commands {
            if past.words.len() <= words.len() || !past.words.starts_with(words) {
                continue;
            }
            let index = words.len();
            let weight = entry
                .uses
                .saturating_mul(if entry.this_host { 2 } else { 1 });
            let slot = learned
                .words
                .entry(past.words[index].clone())
                .or_insert_with(|| {
                    (
                        0,
                        Usage {
                            uses: 0,
                            last_used: i64::MIN,
                        },
                        past.raw_words[index].clone(),
                    )
                });
            slot.0 = slot.0.saturating_add(weight);
            slot.1.uses = slot.1.uses.saturating_add(entry.uses);
            slot.1.last_used = slot.1.last_used.max(entry.last_used);
        }
        learned
    }

    /// How strongly `value` was used here, and its usage.
    pub fn get(&self, value: &str) -> Option<(u32, Usage)> {
        self.words
            .get(value)
            .map(|(weight, usage, _)| (*weight, *usage))
    }

    /// `option` was used here with its value glued on (`--color=always`).
    pub fn glued(&self, option: &str) -> bool {
        self.words.keys().any(|word| {
            word.strip_prefix(option)
                .is_some_and(|rest| rest.starts_with('='))
        })
    }

    /// Every word used here: value, as typed, usage. Most used first.
    pub fn words(&self) -> Vec<(&str, &str, Usage)> {
        let mut words: Vec<_> = self.words.iter().collect();
        words.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
        words
            .into_iter()
            .map(|(value, (_, usage, raw))| (value.as_str(), raw.as_str(), *usage))
            .collect()
    }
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

    #[test]
    fn history_extends_the_input_with_this_host_first() {
        let history = [
            entry("systemctl status nginx", 9, 10, false),
            entry("systemctl restart nginx", 1, 5, true),
            entry("systemctl status nginx", 1, 20, true),
            entry("sys", 50, 1, true),
        ];
        let got = history_matches("sys", &history);
        let commands: Vec<_> = got.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(
            commands,
            ["systemctl status nginx", "systemctl restart nginx"]
        );
        // Uses merge across hosts; the latest use is kept.
        assert_eq!(
            got[0].1,
            Usage {
                uses: 10,
                last_used: 20
            }
        );
    }

    #[test]
    fn learns_words_by_position_this_host_counting_double() {
        let history = [
            entry("git commit -m x", 2, 10, true),
            entry("git checkout main", 3, 5, false),
            entry("git commit --amend", 1, 30, true),
        ];
        let learned = Learned::from_history(&["git".into()], &history);
        assert_eq!(learned.get("commit").map(|(w, _)| w), Some(6));
        assert_eq!(learned.get("checkout").map(|(w, _)| w), Some(3));
        assert_eq!(
            learned.get("commit").unwrap().1,
            Usage {
                uses: 3,
                last_used: 30
            }
        );
        assert_eq!(learned.words()[0].0, "commit");
        assert!(Learned::from_history(&[], &history).get("git").is_none());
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
