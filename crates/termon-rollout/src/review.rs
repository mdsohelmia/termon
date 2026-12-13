//! Checks a plan before anything runs, and splits its hosts into batches.

use termon_fleet::Level;

use crate::plan::invisible;
use crate::{Expect, Plan};

/// The most hosts one plan may change.
pub const MAX_PLAN_HOSTS: usize = 50;
pub const MAX_STEPS: usize = 20;
/// The longest canary wait, in seconds.
pub const MAX_WAIT_SECS: u64 = 600;
pub const MAX_ATTEMPTS: u32 = 10;
pub const MAX_INTERVAL_SECS: u64 = 60;
/// The largest batch the user may allow.
pub const MAX_BATCH: usize = 20;
const MAX_COMMAND: usize = 2000;
const MAX_TITLE: usize = 120;
/// The longest target, in characters.
const MAX_TARGET: usize = 500;
/// The longest `why`, in characters.
const MAX_WHY: usize = 2000;

/// A host the plan's target names, as resolved now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanHost {
    pub id: String,
    pub name: String,
    pub level: Level,
}

/// The user's limits (Settings → AI agent → Fleet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The largest batch a plan may use, 1..=[`MAX_BATCH`].
    pub max_batch: usize,
    /// The canary wait when the plan doesn't set one.
    pub canary_wait_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_batch: 5,
            canary_wait_secs: 60,
        }
    }
}

/// A plan that passed review: what will run, where, in which order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewed {
    pub plan: Plan,
    /// The canary alone, then batches of `strategy.batch`.
    pub batches: Vec<Vec<PlanHost>>,
    pub wait_secs: u64,
    /// Every host is Autonomous: it starts after a countdown, unasked.
    pub alone: bool,
}

impl Reviewed {
    pub fn host_count(&self) -> usize {
        self.batches.iter().map(Vec::len).sum()
    }
}

/// One line of visible text: no control characters (tabs and newlines
/// included), line or paragraph separators, or invisible format and bidi
/// characters that could make a command read differently than it runs.
fn plain(text: &str) -> bool {
    !text.chars().any(invisible)
}

fn not_plain(what: &str) -> String {
    format!("{what}: only plain one-line text (no control or invisible characters).")
}

/// Checks `plan` against `hosts` (its target, resolved), the user's
/// `limits` and `forbidden` patterns. `Err` lists every problem.
pub fn review(
    plan: Plan,
    hosts: Vec<PlanHost>,
    limits: &Limits,
    forbidden: &[String],
) -> Result<Reviewed, Vec<String>> {
    if hosts.is_empty() {
        return Err(vec![
            "The target names no hosts the agent may change.".to_owned(),
        ]);
    }
    let mut why = Vec::new();
    let title = plan.title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        why.push(format!(
            "The title must be one line of at most {MAX_TITLE} characters."
        ));
    }
    if !plain(&plan.title) {
        why.push(not_plain("title"));
    }
    for (i, step) in plan.steps.iter().enumerate() {
        if !plain(&step.name) {
            why.push(not_plain(&format!("step {}'s name", i + 1)));
        }
    }
    let target = plan.target.trim();
    if !plain(target) {
        why.push(not_plain("target"));
    } else if target.chars().count() > MAX_TARGET {
        why.push(format!(
            "The target is longer than {MAX_TARGET} characters."
        ));
    }
    if plan.why.trim().is_empty() {
        why.push("Say why, with the evidence.".to_owned());
    }
    if plan.why.chars().any(|c| c != '\n' && invisible(c)) {
        why.push("why: only plain text (no control or invisible characters).".to_owned());
    }
    if plan.why.chars().count() > MAX_WHY {
        why.push(format!("why is longer than {MAX_WHY} characters."));
    }
    match plan.steps.len() {
        0 => why.push("A plan needs at least one step.".to_owned()),
        n if n > MAX_STEPS => why.push(format!("At most {MAX_STEPS} steps.")),
        _ => {}
    }
    if hosts.len() > MAX_PLAN_HOSTS {
        why.push(format!(
            "The target names {} hosts; a plan changes at most {MAX_PLAN_HOSTS}.",
            hosts.len()
        ));
    }
    for host in &hosts {
        match host.level {
            Level::ReadOnly => why.push(format!("{} is read-only for the agent.", host.name)),
            Level::Off => why.push(format!("{} is off for the agent.", host.name)),
            Level::Ask | Level::Autonomous => {}
        }
    }
    for (what, command) in plan.commands() {
        if command.trim().is_empty() {
            why.push(format!("{what} is empty."));
        } else if !plain(command) {
            why.push(not_plain(&what));
        } else if command.len() > MAX_COMMAND {
            why.push(format!("{what} is longer than {MAX_COMMAND} bytes."));
        } else if let Some(reason) = termon_fleet::forbidden(command, forbidden) {
            why.push(format!("{what}: {reason}"));
        }
    }
    for (what, check) in plan.checks() {
        if let Err(reason) = termon_fleet::read_only(&check.command) {
            why.push(format!("{what} must be read-only: {reason}"));
        }
        if !(1..=MAX_ATTEMPTS).contains(&check.attempts) {
            why.push(format!("{what}: attempts must be 1 to {MAX_ATTEMPTS}."));
        }
        if check.interval_secs > MAX_INTERVAL_SECS {
            why.push(format!("{what}: interval at most {MAX_INTERVAL_SECS} s."));
        }
        if let Expect::StdoutContains { text } | Expect::StdoutEquals { text } = &check.expect
            && !plain(text)
        {
            why.push(not_plain(&format!("{what}'s expected text")));
        }
    }
    for (i, step) in plan.steps.iter().enumerate() {
        let empty = step.rollback.as_deref().is_none_or(|r| r.trim().is_empty());
        if empty && !step.no_change {
            why.push(format!(
                "Step {} (“{}”) needs a rollback, or `no_change` if it changes nothing.",
                i + 1,
                step.name
            ));
        }
    }
    let max_batch = limits.max_batch.clamp(1, MAX_BATCH);
    let batch = plan.strategy.batch;
    if batch == 0 || batch > max_batch {
        why.push(format!(
            "The batch size must be 1 to {max_batch} (the user's limit)."
        ));
    }
    // The user's wait is a floor: a plan may wait longer, never less.
    let floor = limits.canary_wait_secs.min(MAX_WAIT_SECS);
    let asked = plan.strategy.wait_after_canary_secs.unwrap_or(floor);
    if asked > MAX_WAIT_SECS {
        why.push(format!("The canary wait is at most {MAX_WAIT_SECS} s."));
    }
    let wait_secs = asked.max(floor).min(MAX_WAIT_SECS);
    let canary = match &plan.strategy.canary {
        None => Some(0),
        Some(name) if !plain(name) => {
            why.push(not_plain("canary"));
            None
        }
        Some(name) => {
            let name = name.trim();
            let lower = name.to_lowercase();
            let found = hosts
                .iter()
                .position(|h| h.name.to_lowercase() == lower || h.id == name);
            if found.is_none() {
                why.push(format!(
                    "The canary “{name}” isn’t one of the plan’s hosts."
                ));
            }
            found
        }
    };
    if !why.is_empty() {
        return Err(why);
    }
    let mut rest = hosts;
    let canary = rest.remove(canary.unwrap_or(0));
    let alone =
        canary.level == Level::Autonomous && rest.iter().all(|h| h.level == Level::Autonomous);
    let mut batches = vec![vec![canary]];
    batches.extend(rest.chunks(batch).map(<[PlanHost]>::to_vec));
    Ok(Reviewed {
        plan,
        batches,
        wait_secs,
        alone,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Check, Expect, Plan, Step, Strategy};
    use termon_fleet::Level;

    fn host(name: &str, level: Level) -> PlanHost {
        PlanHost {
            id: format!("id-{name}"),
            name: name.into(),
            level,
        }
    }

    fn check(command: &str) -> Check {
        Check {
            command: command.into(),
            expect: Expect::ExitZero,
            attempts: 1,
            interval_secs: 5,
        }
    }

    fn plan() -> Plan {
        Plan {
            title: "Reload nginx".into(),
            why: "Config changed".into(),
            target: "tag:web".into(),
            steps: vec![Step {
                name: "reload".into(),
                command: "systemctl reload nginx".into(),
                check: check("systemctl is-active nginx"),
                rollback: Some("systemctl reload nginx".into()),
                no_change: false,
            }],
            verify: check("curl -fsS http://localhost/health"),
            strategy: Strategy::default(),
        }
    }

    fn limits() -> Limits {
        Limits {
            max_batch: 5,
            canary_wait_secs: 60,
        }
    }

    fn names(r: &Reviewed) -> Vec<Vec<&str>> {
        r.batches
            .iter()
            .map(|b| b.iter().map(|h| h.name.as_str()).collect())
            .collect()
    }

    #[test]
    fn a_good_plan_goes_canary_first_then_in_batches() {
        let hosts = ["a", "b", "c", "d", "e"]
            .map(|n| host(n, Level::Ask))
            .to_vec();
        let r = review(plan(), hosts, &limits(), &[]).unwrap();
        assert_eq!(names(&r), vec![vec!["a"], vec!["b", "c"], vec!["d", "e"]]);
        assert_eq!(r.wait_secs, 60);
        assert!(!r.alone, "Ask hosts need the user's approval");
    }

    #[test]
    fn the_canary_can_be_named_and_one_host_is_just_the_canary() {
        let mut p = plan();
        p.strategy.canary = Some("C".into());
        p.strategy.batch = 3;
        p.strategy.wait_after_canary_secs = Some(0);
        let hosts = ["a", "b", "c"].map(|n| host(n, Level::Autonomous)).to_vec();
        let no_wait = Limits {
            canary_wait_secs: 0,
            ..limits()
        };
        let r = review(p, hosts, &no_wait, &[]).unwrap();
        assert_eq!(names(&r), vec![vec!["c"], vec!["a", "b"]]);
        assert_eq!(r.wait_secs, 0);
        assert!(r.alone, "every host is autonomous");
        let r = review(plan(), vec![host("a", Level::Ask)], &limits(), &[]).unwrap();
        assert_eq!(names(&r), vec![vec!["a"]]);
    }

    #[test]
    fn read_only_and_off_hosts_reject_the_plan() {
        let hosts = vec![
            host("a", Level::Ask),
            host("b", Level::ReadOnly),
            host("c", Level::Off),
        ];
        let why = review(plan(), hosts, &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.contains("b is read-only")), "{why:?}");
        assert!(why.iter().any(|w| w.contains("c is off")), "{why:?}");
    }

    #[test]
    fn forbidden_commands_anywhere_reject_the_plan() {
        let mut p = plan();
        p.steps[0].rollback = Some("reboot".into());
        let why = review(p, vec![host("a", Level::Ask)], &limits(), &[]).unwrap_err();
        assert!(
            why.iter().any(|w| w.starts_with("step 1's rollback")),
            "{why:?}"
        );
        let mut p = plan();
        p.steps[0].command = "helm uninstall web".into();
        let why = review(
            p,
            vec![host("a", Level::Ask)],
            &limits(),
            &["helm uninstall".into()],
        )
        .unwrap_err();
        assert!(why.iter().any(|w| w.starts_with("step 1:")), "{why:?}");
    }

    #[test]
    fn checks_must_be_read_only() {
        let mut p = plan();
        p.verify.command = "systemctl restart nginx".into();
        let why = review(p, vec![host("a", Level::Ask)], &limits(), &[]).unwrap_err();
        assert!(
            why.iter()
                .any(|w| w.starts_with("verify must be read-only")),
            "{why:?}"
        );
    }

    #[test]
    fn every_change_needs_a_rollback() {
        let mut p = plan();
        p.steps[0].rollback = None;
        let why = review(p.clone(), vec![host("a", Level::Ask)], &limits(), &[]).unwrap_err();
        assert!(
            why.iter().any(|w| w.contains("needs a rollback")),
            "{why:?}"
        );
        p.steps[0].no_change = true;
        assert!(review(p, vec![host("a", Level::Ask)], &limits(), &[]).is_ok());
    }

    #[test]
    fn limits_are_enforced() {
        let one = vec![host("a", Level::Ask)];
        let bad = |edit: &dyn Fn(&mut Plan), needle: &str| {
            let mut p = plan();
            edit(&mut p);
            let why = review(p, one.clone(), &limits(), &[]).unwrap_err();
            assert!(why.iter().any(|w| w.contains(needle)), "{needle}: {why:?}");
        };
        bad(&|p| p.strategy.batch = 0, "batch");
        bad(&|p| p.strategy.batch = 6, "batch");
        bad(&|p| p.strategy.wait_after_canary_secs = Some(601), "wait");
        bad(&|p| p.strategy.canary = Some("zzz".into()), "canary");
        bad(&|p| p.steps.clear(), "at least one step");
        bad(
            &|p| p.steps = vec![p.steps[0].clone(); MAX_STEPS + 1],
            "steps",
        );
        bad(&|p| p.title = " ".into(), "title");
        bad(
            &|p| p.steps[0].command = "systemctl reload nginx\nreboot".into(),
            "one-line",
        );
        bad(&|p| p.steps[0].command = String::new(), "empty");
        bad(&|p| p.verify.attempts = 0, "attempts");
        bad(&|p| p.verify.interval_secs = 61, "interval");
        let many: Vec<_> = (0..=MAX_PLAN_HOSTS)
            .map(|i| host(&format!("h{i}"), Level::Ask))
            .collect();
        let why = review(plan(), many, &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.contains("hosts")), "{why:?}");
    }

    #[test]
    fn an_empty_target_is_an_error_not_a_panic() {
        let why = review(plan(), vec![], &limits(), &[]).unwrap_err();
        assert_eq!(why, vec!["The target names no hosts the agent may change."]);
    }

    #[test]
    fn control_and_invisible_characters_are_rejected_everywhere() {
        let one = vec![host("a", Level::Ask)];
        let bad_chars = [
            '\t', '\n', '\r', '\u{0}', '\u{1b}', '\u{7f}', '\u{85}', '\u{2028}', '\u{2029}',
            '\u{200b}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2060}', '\u{2064}', '\u{2066}',
            '\u{2069}', '\u{feff}',
        ];
        type Edit = fn(&mut Plan, char);
        let places: [(&str, Edit); 6] = [
            ("step 1:", |p, c| p.steps[0].command = format!("echo a{c}b")),
            ("step 1's check:", |p, c| {
                p.steps[0].check.command = format!("cat a{c}b")
            }),
            ("step 1's rollback:", |p, c| {
                p.steps[0].rollback = Some(format!("echo a{c}b"))
            }),
            ("verify:", |p, c| p.verify.command = format!("cat a{c}b")),
            ("title:", |p, c| p.title = format!("Reload{c}nginx")),
            ("step 1's name:", |p, c| {
                p.steps[0].name = format!("re{c}load")
            }),
        ];
        for c in bad_chars {
            for (what, edit) in places {
                let mut p = plan();
                edit(&mut p, c);
                let why = review(p, one.clone(), &limits(), &[]).unwrap_err();
                let want = format!(
                    "{what} only plain one-line text (no control or invisible characters)."
                );
                assert!(why.contains(&want), "{c:?} in {what}: {why:?}");
            }
        }
        // Plain spaces and ordinary Unicode are fine.
        let mut p = plan();
        p.title = "Reload nginx — café".into();
        p.steps[0].name = "reload  it".into();
        p.steps[0].command = "echo 'naïve'  done".into();
        assert!(review(p, one, &limits(), &[]).is_ok());
    }

    #[test]
    fn claudes_other_text_is_checked_too() {
        let one = vec![host("a", Level::Ask)];
        let bad = |edit: &dyn Fn(&mut Plan), needle: &str| {
            let mut p = plan();
            edit(&mut p);
            let why = review(p, one.clone(), &limits(), &[]).unwrap_err();
            assert!(why.iter().any(|w| w.contains(needle)), "{needle}: {why:?}");
        };
        let plain = "only plain one-line text";
        bad(
            &|p| p.target = "a\u{202e}".into(),
            &format!("target: {plain}"),
        );
        bad(&|p| p.target = "a\nb".into(), &format!("target: {plain}"));
        bad(&|p| p.target = "a".repeat(501), "target is longer than 500");
        bad(
            &|p| p.why = "because\u{1b}[2J".into(),
            "why: only plain text",
        );
        bad(&|p| p.why = "tab\there".into(), "why: only plain text");
        bad(&|p| p.why = "x".repeat(2001), "why is longer than 2000");
        bad(
            &|p| {
                p.verify.expect = Expect::StdoutContains {
                    text: "ok\u{200b}".into(),
                }
            },
            &format!("verify's expected text: {plain}"),
        );
        bad(
            &|p| {
                p.steps[0].check.expect = Expect::StdoutEquals {
                    text: "a\rb".into(),
                }
            },
            &format!("step 1's check's expected text: {plain}"),
        );
        bad(
            &|p| p.strategy.canary = Some("a\u{2066}".into()),
            &format!("canary: {plain}"),
        );
        // Lines in `why` are fine, and so are 500 and 2000 characters.
        let mut p = plan();
        p.why = format!("line one\nline two {}", "é".repeat(1980));
        p.target = format!("a{}", ",a".repeat(249));
        assert!(review(p, one, &limits(), &[]).is_ok());
    }

    #[test]
    fn the_summary_is_plain_and_short_whatever_claude_sent() {
        let mut p = plan();
        p.title = "Reload\u{202e}nginx\n".into();
        p.target = "tag:web\u{1b}[2J".into();
        assert_eq!(p.summary(), "run plan “Reloadnginx” on `tag:web[2J`");
        p.title = "t".repeat(1000);
        p.target = "x".repeat(1000);
        let summary = p.summary();
        assert!(summary.chars().count() <= 420, "{}", summary.len());
        assert!(
            summary.contains(&format!("“{}…”", "t".repeat(199))),
            "{summary}"
        );
    }

    #[test]
    fn the_users_canary_wait_is_a_floor() {
        let one = vec![host("a", Level::Ask)];
        let wait = |asked: Option<u64>, limit: u64| {
            let mut p = plan();
            p.strategy.wait_after_canary_secs = asked;
            let l = Limits {
                canary_wait_secs: limit,
                ..limits()
            };
            review(p, one.clone(), &l, &[]).map(|r| r.wait_secs)
        };
        assert_eq!(wait(None, 60), Ok(60));
        assert_eq!(wait(Some(0), 60), Ok(60), "a plan can't shorten it");
        assert_eq!(wait(Some(10), 60), Ok(60));
        assert_eq!(wait(Some(120), 60), Ok(120), "a plan may lengthen it");
        assert_eq!(wait(Some(0), 0), Ok(0));
        assert_eq!(wait(None, 900), Ok(MAX_WAIT_SECS), "capped");
        assert_eq!(wait(Some(MAX_WAIT_SECS), 900), Ok(MAX_WAIT_SECS));
        assert!(wait(Some(MAX_WAIT_SECS + 1), 0).is_err());
    }

    #[test]
    fn the_canary_name_matches_without_unicode_case() {
        let hosts = vec![host("alpha", Level::Ask), host("Éclair", Level::Ask)];
        let mut p = plan();
        p.strategy.canary = Some("éCLAIR".into());
        let r = review(p, hosts.clone(), &limits(), &[]).unwrap();
        assert_eq!(names(&r), vec![vec!["Éclair"], vec!["alpha"]]);
        let mut p = plan();
        p.strategy.canary = Some("id-alpha".into());
        let r = review(p, hosts, &limits(), &[]).unwrap();
        assert_eq!(names(&r), vec![vec!["alpha"], vec!["Éclair"]]);
    }

    #[test]
    fn plans_parse_from_claudes_json_with_defaults() {
        let json = r#"{"title":"t","why":"w","target":"all",
            "steps":[{"name":"s","command":"c","check":{"command":"true"},"rollback":"r"}],
            "verify":{"command":"uptime","expect":{"kind":"stdout_contains","text":"up"}}}"#;
        let p: Plan = serde_json::from_str(json).unwrap();
        assert_eq!(p.strategy.batch, 2);
        assert_eq!(p.steps[0].check.attempts, 1);
        assert_eq!(
            p.verify.expect,
            Expect::StdoutContains { text: "up".into() }
        );
    }
}
