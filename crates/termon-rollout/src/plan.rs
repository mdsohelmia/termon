//! A plan as Claude submits it (the `submit_plan` tool's input).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    /// One line: what the plan changes.
    pub title: String,
    /// Why, with the evidence you found, for the user.
    pub why: String,
    /// The hosts it changes: `all`, `tag:NAME`, host names, comma-separated.
    pub target: String,
    /// In order, on every host. Each has a check and a rollback.
    pub steps: Vec<Step>,
    /// Run on every host after its steps; on the canary again after the wait.
    pub verify: Check,
    #[serde(default)]
    pub strategy: Strategy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Step {
    /// A few words: "install the new config".
    pub name: String,
    /// One shell command.
    pub command: String,
    /// Proves the step worked. Must be read-only.
    pub check: Check,
    /// Undoes the step; safe to run even if the step only half applied.
    /// Leave out only when `no_change` is true.
    #[serde(default)]
    pub rollback: Option<String>,
    /// The step changes nothing that needs undoing (a backup copy, say).
    #[serde(default)]
    pub no_change: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Check {
    /// A read-only command: it passes when it exits 0 and `expect` holds.
    pub command: String,
    #[serde(default)]
    pub expect: Expect,
    /// Tries before the check fails (1–10).
    #[serde(default = "one")]
    pub attempts: u32,
    /// Seconds between tries (at most 60).
    #[serde(default = "five")]
    pub interval_secs: u64,
}

fn one() -> u32 {
    1
}

fn five() -> u64 {
    5
}

/// What a check's output must show, besides exit status 0.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Expect {
    #[default]
    ExitZero,
    StdoutContains {
        text: String,
    },
    /// Compared without leading and trailing whitespace.
    StdoutEquals {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Strategy {
    /// The host that goes first, alone (a name). Default: the first host.
    #[serde(default)]
    pub canary: Option<String>,
    /// Hosts changed at once after the canary (default 2).
    #[serde(default = "two")]
    pub batch: usize,
    /// Seconds to wait after the canary before checking it again. Default:
    /// the user's setting.
    #[serde(default)]
    pub wait_after_canary_secs: Option<u64>,
}

fn two() -> usize {
    2
}

impl Default for Strategy {
    fn default() -> Self {
        Self {
            canary: None,
            batch: 2,
            wait_after_canary_secs: None,
        }
    }
}

/// A control character (tabs and newlines included), a line or paragraph
/// separator, or an invisible format or bidi character: anything that could
/// make text read differently than it runs.
pub(crate) fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}'
                | '\u{2029}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// The most characters of each of Claude's fields in a plan's summary.
const SUMMARY_FIELD: usize = 200;

/// `text` without [`invisible`] characters, trimmed, at most `max`
/// characters (the last an ellipsis when cut).
fn shown(text: &str, max: usize) -> String {
    let clean: String = text.chars().filter(|c| !invisible(*c)).collect();
    let clean = clean.trim();
    if clean.chars().count() <= max {
        return clean.to_owned();
    }
    let mut cut: String = clean.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

impl Plan {
    /// One line for the audit and the approval card; the same text in both,
    /// so the UI can put the outcome under the card. Built from Claude's
    /// text before any review, so it's made plain and short here.
    pub fn summary(&self) -> String {
        format!(
            "run plan “{}” on `{}`",
            shown(&self.title, SUMMARY_FIELD),
            shown(&self.target, SUMMARY_FIELD)
        )
    }

    /// Every command the plan may run, with what it is, for checking.
    pub fn commands(&self) -> Vec<(String, &str)> {
        let mut out = Vec::new();
        for (i, step) in self.steps.iter().enumerate() {
            let n = i + 1;
            out.push((format!("step {n}"), step.command.as_str()));
            out.push((format!("step {n}'s check"), step.check.command.as_str()));
            if let Some(rollback) = &step.rollback {
                out.push((format!("step {n}'s rollback"), rollback.as_str()));
            }
        }
        out.push(("verify".to_owned(), self.verify.command.as_str()));
        out
    }

    /// The check commands (step checks, then verify).
    pub fn checks(&self) -> Vec<(String, &Check)> {
        let mut out: Vec<(String, &Check)> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| (format!("step {}'s check", i + 1), &s.check))
            .collect();
        out.push(("verify".to_owned(), &self.verify));
        out
    }
}
