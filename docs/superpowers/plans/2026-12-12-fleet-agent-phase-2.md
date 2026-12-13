# Fleet agent, phase 2 (Change): implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Claude changes servers only by submitting a plan that Termon checks
and runs itself, in batches: the canary host first, then a wait and a
re-check, then batches of N, with a check after every step, automatic
rollback of a failed batch, and Stop all.

**Architecture:** A new pure crate `termon-rollout` holds the plan types
(also the tool's JSON schema), `review` (validation and batching), and the
engine `run`, which works over a `Runner` trait, so it's tested with a fake
runner and paused time. `termon-agent` adds the `submit_plan` tool to
`FleetTools`: resolve, review, ask (or count down when every host is
Autonomous), re-review, then run the engine on a task of its own and return
its report. The UI gets a plan card (approval), a rollout view (live
progress) and two settings.

**Tech stack:** Rust 2024, tokio (sync, time; `test-util` in tests), serde +
schemars (tool schema), rmcp tools over ACP, GPUI Kit 0.13.

**Spec:** `docs/superpowers/specs/2026-12-12-fleet-agent-design.md` (phase 2).

**Builds on phase 1** (uncommitted on `main`): `termon-fleet` (`Target`,
`Level`, `read_only`, `forbidden`), `termon-agent/src/fleet.rs`
(`FleetTools`, `FleetBackend`, `FleetStop`), `termon-core/src/fleet.rs`
(`FleetServers`), the Fleet page (`termon-ui/src/fleet/mod.rs`) reusing
`AgentPanel` with `Target::Fleet`.

**Deviations from the spec, on purpose:**
- No **Edit** button on the plan card: the user rejects and says what to
  change in the chat; Claude submits a new plan. **Dry run** is the card
  itself: it lists every command and which hosts run them, batch by batch.
- Every check command (step checks and `verify`) must pass the read-only
  check. The spec doesn't say so; it keeps "checking" from changing things.
- `Check.repeat` is named `attempts`: the check passes on the first of up to
  N tries, `interval_secs` apart (a service needs a moment after a restart).
- `strategy.max_failures` is dropped: it was always 0. Any failure stops.
- No commands with line breaks in a plan: one line per command.
- When a step's command didn't finish (connection lost, timeout), its own
  rollback isn't run (its state is unknown); the steps before it are rolled
  back, and the report says the step's state is unknown.
- Batch size and the canary wait are Settings → AI agent → Fleet choices
  (`Select`s); "parallel" stays the constant `FLEET_PARALLEL` (8).

**Commands** (always through `rtk proxy` so output isn't filtered):
- format: `rtk proxy cargo fmt --all`
- lint: `rtk proxy cargo clippy --workspace --all-targets -- -D warnings`
- tests: `rtk proxy cargo test --workspace` (or `-p CRATE`)

**Rules for every task:** don't commit unless the user asks (then: no
Co-Authored-By or "Generated with" lines). Never edit applied SQL
migrations. Never touch the real `~/.ssh`. The product is "Termon".

---

## File map

New crate `crates/termon-rollout/`:
- `Cargo.toml`
- `src/lib.rs`: docs and re-exports.
- `src/plan.rs`: `Plan`, `Step`, `Check`, `Expect`, `Strategy` (serde +
  `JsonSchema`), `Plan::summary`.
- `src/review.rs`: `PlanHost`, `Limits`, `Reviewed`, `review`.
- `src/engine.rs`: `Ran`, `Runner`, `Progress`, `HostState`, `run`.
- `src/report.rs`: `HostOutcome`, `HostReport`, `Ending`, `Report`.
- `src/tests.rs`: engine tests with a fake runner.

Changed:
- `Cargo.toml` (workspace): member + `termon-rollout` dependency.
- `crates/termon-agent/`: `Cargo.toml`, `src/lib.rs` (`AgentEvent::Rollout`,
  re-exports), `src/policy.rs` (`Action::RunPlan`), `src/tools.rs`
  (`ApprovalRequest::is_withdrawn`), `src/fleet.rs` (`submit_plan`, audit
  summary fix), `src/playbook.rs` (plans), `src/testing.rs` (`plan JSON`).
- `crates/termon-settings/src/lib.rs`: `fleet_max_batch`,
  `fleet_canary_wait_secs`.
- `crates/termon-core/src/fleet.rs`, `src/agent.rs`, `src/lib.rs`:
  `FleetRules`, `fleet_rules`, `plan_limits`.
- `crates/termon-ui/src/agent/thread.rs`, `panel.rs`: plan card, rollout
  view, card pairing fix.
- `crates/termon-ui/src/fleet/mod.rs`: grid shows rollout states.
- `crates/termon-ui/src/settings/agent.rs`: batch size and canary wait.
- `crates/termon-ui/src/tests.rs`: UI tests.
- Docs: `docs/AI_AGENT.md`, `SECURITY.md`, `README.md`, the spec's status.

---

### Task 1: single-host approval card keeps a spinner, output on a separate row

**The bug (seen live):** after approving a single-host `fleet_run`, the card
kept a spinner and the output showed on a row of its own.

**Known cause (found while planning):** `fleet_run` audits with
`` format!("run `{command}` on `{}`", p.target) `` while the card's action is
`Action::RunOn { host: host.name, command }`, whose `summary()` is
`` run `{command}` on {host} ``. `Thread::show_output` puts output under a
card only when `action.summary() == entry.action`, so it never matches.

**Files:**
- Modify: `crates/termon-agent/src/fleet.rs` (`fleet_run`)
- Test: `crates/termon-agent/src/fleet.rs` (`mod tests`),
  `crates/termon-ui/src/tests.rs`

- [ ] **Step 1: UI regression test (red).** Follow the superpowers
  diagnosing-bugs discipline: first reproduce. In `crates/termon-ui/src/tests.rs`,
  next to `a_fleet_panel_tracks_each_hosts_run_until_a_new_thread`, add a
  test that builds a fleet `AgentPanel` the same way and feeds, in the order
  the real adapter sends them:

```rust
#[gpui_kit::test]
async fn a_fleet_command_shows_its_output_in_its_card(cx: &mut TestAppContext) {
    // Build the panel as in a_fleet_panel_tracks_each_hosts_run_until_a_new_thread.
    // ...
    let action = Action::RunOn { host: "web-1".into(), command: "systemctl restart nginx".into() };
    window.update(cx, |panel, _, cx| {
        panel.apply_for_test(AgentEvent::ToolStarted { id: "t1".into(), title: "mcp__termon__fleet_run".into() }, cx);
        panel.ask_for_test(action.clone(), cx);
    });
    // Answer the card: the panel's own answer path.
    window.update(cx, |panel, _, cx| panel.answer_first_for_test(Decision::Allow, cx));
    window.update(cx, |panel, _, cx| {
        panel.apply_for_test(AgentEvent::Audit(AuditEntry {
            action: action.summary(),            // what fleet_run must send
            tool: "fleet_run",
            outcome: Outcome::Ran { ok: true },
            output: Some("exit status 0\n".into()),
        }), cx);
        panel.apply_for_test(AgentEvent::ToolFinished { id: "t1".into(), ok: true }, cx);
    });
    window.update(cx, |panel, _, cx| {
        // One card, holding the output; no separate tool row.
        assert_eq!(panel.outputs(), vec!["exit status 0".to_owned()]);
        assert_eq!(panel.transcript().iter().filter(|l| l.starts_with("tool")).count(), 0);
    });
}
```

  Adapt the helpers to what exists (`outputs()`, `transcript()`,
  `ask_for_test`; add a `#[cfg(test)] answer_first_for_test` that calls
  `answer_first`). This test pins the UI side: it should **pass** with the
  card's own summary. Then add the agent-side test (Step 2), which is the
  red one.

- [ ] **Step 2: agent test (red).** In `crates/termon-agent/src/fleet.rs`
  `mod tests`, using the existing fake backend and an approver that allows:
  call `fleet_run` with target `host:web-1` (a prefixed target, the case that
  broke) and command `systemctl restart nginx` on an `Ask` host. Collect the
  `AgentEvent::Audit` sent and the `Action` the approver saw, and assert
  `audit.action == action.summary()`.

  Run: `rtk proxy cargo test -p termon-agent fleet` — expect FAIL
  (`` run `systemctl restart nginx` on `host:web-1` `` vs
  `` run `systemctl restart nginx` on web-1 ``).

- [ ] **Step 3: fix.** In `fleet_run`, once hosts are resolved, a
  single-host run's audit summary is the card's:

```rust
        let summary = if hosts.len() == 1 {
            Action::RunOn {
                host: hosts[0].name.clone(),
                command: command.clone(),
            }
            .summary()
        } else {
            summary
        };
```

  (Place it right after `Some(Ok(hosts)) => hosts,`. Audits before that
  point stay keyed on the target: no card exists then.)

- [ ] **Step 4:** If the UI test of Step 1 still shows the spinner when fed
  the real sequence, keep diagnosing there (the card's spinner comes from
  `pairs()` pairing the card with the adjacent `fleet_run` row: check
  `ToolFinished` reaches that row). Run `rtk proxy cargo test -p termon-agent
  -p termon-ui` — PASS.

---

### Task 2: `termon-rollout` crate: plan types and review

**Files:**
- Create: `crates/termon-rollout/Cargo.toml`, `src/lib.rs`, `src/plan.rs`,
  `src/review.rs`
- Modify: workspace `Cargo.toml` (members, `[workspace.dependencies]`)

- [ ] **Step 1: crate skeleton.** Workspace `Cargo.toml`: add
  `"crates/termon-rollout"` to `members` (alphabetical, after
  `termon-platform`) and `termon-rollout = { path = "crates/termon-rollout" }`
  under `# Internal`.

`crates/termon-rollout/Cargo.toml`:

```toml
[package]
name = "termon-rollout"
description = "Termon's fleet plans: checks a plan Claude submits and runs it in batches, canary first, with checks and rollbacks."
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
publish.workspace = true

[dependencies]
schemars.workspace = true
serde.workspace = true
termon-fleet.workspace = true
tokio.workspace = true

[dev-dependencies]
serde_json.workspace = true
tokio = { workspace = true, features = ["macros", "rt", "test-util"] }

[lints]
workspace = true
```

`src/lib.rs`:

```rust
//! Plans: the only way the fleet agent changes more than one host. Claude
//! submits a [`Plan`]; [`review`] checks it against the hosts' levels, the
//! forbidden list and the user's limits and splits it into batches; [`run`]
//! runs it: the canary host first, a wait and a re-check, then batches,
//! with a check after every step and the batch rolled back on any failure.
//!
//! Nothing here connects anywhere: commands go through a [`Runner`].

mod engine;
mod plan;
mod report;
mod review;
#[cfg(test)]
mod tests;

pub use engine::{BoxFuture, HostState, Progress, Ran, Runner, run};
pub use plan::{Check, Expect, Plan, Step, Strategy};
pub use report::{Ending, HostOutcome, HostReport, Report};
pub use review::{
    Limits, MAX_ATTEMPTS, MAX_BATCH, MAX_INTERVAL_SECS, MAX_PLAN_HOSTS, MAX_STEPS,
    MAX_WAIT_SECS, PlanHost, Reviewed, review,
};
```

- [ ] **Step 2: plan types.** `src/plan.rs`:

```rust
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
    StdoutContains { text: String },
    /// Compared without leading and trailing whitespace.
    StdoutEquals { text: String },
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

impl Plan {
    /// One line for the audit and the approval card; the same text in both,
    /// so the UI can put the outcome under the card.
    pub fn summary(&self) -> String {
        format!("run plan “{}” on `{}`", self.title.trim(), self.target.trim())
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
```

- [ ] **Step 3: review tests first.** `src/review.rs` starts with the types
  and an empty `review` returning `Err(vec![])`; write the tests at the
  bottom of the file:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Check, Expect, Plan, Step, Strategy};
    use termon_fleet::Level;

    fn host(name: &str, level: Level) -> PlanHost {
        PlanHost { id: format!("id-{name}"), name: name.into(), level }
    }

    fn check(command: &str) -> Check {
        Check { command: command.into(), expect: Expect::ExitZero, attempts: 1, interval_secs: 5 }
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
        Limits { max_batch: 5, canary_wait_secs: 60 }
    }

    fn names(r: &Reviewed) -> Vec<Vec<&str>> {
        r.batches.iter().map(|b| b.iter().map(|h| h.name.as_str()).collect()).collect()
    }

    #[test]
    fn a_good_plan_goes_canary_first_then_in_batches() {
        let hosts = ["a", "b", "c", "d", "e"].map(|n| host(n, Level::Ask)).to_vec();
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
        let r = review(p, hosts, &limits(), &[]).unwrap();
        assert_eq!(names(&r), vec![vec!["c"], vec!["a", "b"]]);
        assert_eq!(r.wait_secs, 0);
        assert!(r.alone, "every host is autonomous");
        let r = review(plan(), vec![host("a", Level::Ask)], &limits(), &[]).unwrap();
        assert_eq!(names(&r), vec![vec!["a"]]);
    }

    #[test]
    fn read_only_and_off_hosts_reject_the_plan() {
        let hosts = vec![host("a", Level::Ask), host("b", Level::ReadOnly), host("c", Level::Off)];
        let why = review(plan(), hosts, &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.contains("b is read-only")), "{why:?}");
        assert!(why.iter().any(|w| w.contains("c is off")), "{why:?}");
    }

    #[test]
    fn forbidden_commands_anywhere_reject_the_plan() {
        let mut p = plan();
        p.steps[0].rollback = Some("reboot".into());
        let why = review(p, vec![host("a", Level::Ask)], &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.starts_with("step 1's rollback")), "{why:?}");
        let mut p = plan();
        p.steps[0].command = "helm uninstall web".into();
        let why = review(p, vec![host("a", Level::Ask)], &limits(), &["helm uninstall".into()])
            .unwrap_err();
        assert!(why.iter().any(|w| w.starts_with("step 1:")), "{why:?}");
    }

    #[test]
    fn checks_must_be_read_only() {
        let mut p = plan();
        p.verify.command = "systemctl restart nginx".into();
        let why = review(p, vec![host("a", Level::Ask)], &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.starts_with("verify must be read-only")), "{why:?}");
    }

    #[test]
    fn every_change_needs_a_rollback() {
        let mut p = plan();
        p.steps[0].rollback = None;
        let why = review(p.clone(), vec![host("a", Level::Ask)], &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.contains("needs a rollback")), "{why:?}");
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
        bad(&|p| p.steps = vec![p.steps[0].clone(); MAX_STEPS + 1], "steps");
        bad(&|p| p.title = " ".into(), "title");
        bad(&|p| p.steps[0].command = "systemctl reload nginx\nreboot".into(), "one line");
        bad(&|p| p.steps[0].command = String::new(), "empty");
        bad(&|p| p.verify.attempts = 0, "attempts");
        bad(&|p| p.verify.interval_secs = 61, "interval");
        let many: Vec<_> = (0..=MAX_PLAN_HOSTS).map(|i| host(&format!("h{i}"), Level::Ask)).collect();
        let why = review(plan(), many, &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.contains("hosts")), "{why:?}");
    }

    #[test]
    fn plans_parse_from_claudes_json_with_defaults() {
        let json = r#"{"title":"t","why":"w","target":"all",
            "steps":[{"name":"s","command":"c","check":{"command":"true"},"rollback":"r"}],
            "verify":{"command":"uptime","expect":{"kind":"stdout_contains","text":"up"}}}"#;
        let p: Plan = serde_json::from_str(json).unwrap();
        assert_eq!(p.strategy.batch, 2);
        assert_eq!(p.steps[0].check.attempts, 1);
        assert_eq!(p.verify.expect, Expect::StdoutContains { text: "up".into() });
    }
}
```

  Run: `rtk proxy cargo test -p termon-rollout` — expect FAIL.

- [ ] **Step 4: implement `review`.**

```rust
//! Checks a plan before anything runs, and splits its hosts into batches.

use termon_fleet::Level;

use crate::Plan;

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
        Self { max_batch: 5, canary_wait_secs: 60 }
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

/// Checks `plan` against `hosts` (its target, resolved), the user's
/// `limits` and `forbidden` patterns. `Err` lists every problem.
pub fn review(
    plan: Plan,
    hosts: Vec<PlanHost>,
    limits: &Limits,
    forbidden: &[String],
) -> Result<Reviewed, Vec<String>> {
    let mut why = Vec::new();
    let title = plan.title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        why.push(format!("The title must be one line of at most {MAX_TITLE} characters."));
    }
    if plan.why.trim().is_empty() {
        why.push("Say why, with the evidence.".to_owned());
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
        } else if command.contains(['\n', '\r']) {
            why.push(format!("{what}: one line per command."));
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
        why.push(format!("The batch size must be 1 to {max_batch} (the user's limit)."));
    }
    let wait_secs = plan
        .strategy
        .wait_after_canary_secs
        .unwrap_or(limits.canary_wait_secs.min(MAX_WAIT_SECS));
    if wait_secs > MAX_WAIT_SECS {
        why.push(format!("The canary wait is at most {MAX_WAIT_SECS} s."));
    }
    let canary = match &plan.strategy.canary {
        None => Some(0),
        Some(name) => {
            let name = name.trim();
            let found = hosts
                .iter()
                .position(|h| h.name.eq_ignore_ascii_case(name) || h.id == name);
            if found.is_none() {
                why.push(format!("The canary “{name}” isn’t one of the plan’s hosts."));
            }
            found
        }
    };
    if !why.is_empty() {
        return Err(why);
    }
    let mut rest = hosts;
    let canary = rest.remove(canary.unwrap_or(0));
    let alone = canary.level == Level::Autonomous
        && rest.iter().all(|h| h.level == Level::Autonomous);
    let mut batches = vec![vec![canary]];
    batches.extend(rest.chunks(batch).map(<[PlanHost]>::to_vec));
    Ok(Reviewed { plan, batches, wait_secs, alone })
}
```

  Callers guarantee `hosts` isn't empty (the tool refuses an empty target
  before review); add `debug_assert!(!hosts.is_empty())` at the top.

- [ ] **Step 5:** `rtk proxy cargo test -p termon-rollout` — PASS (the engine
  modules can be empty stubs until Task 3: create `engine.rs`, `report.rs`,
  `tests.rs` with just their doc comments, and leave their `pub use` lines
  commented out until Task 3).

---

### Task 3: `termon-rollout` engine

**Files:**
- Create: `crates/termon-rollout/src/engine.rs`, `src/report.rs`,
  `src/tests.rs`

**Behaviour, precisely:**
1. `Progress::Started` with the batches' `(id, name)`.
2. For each batch, in order: before starting it, if Stop fired → stop; if
   wind-down fired (the agent's turn ended) → stop. Send `Progress::Batch`.
3. In a batch, every host runs in parallel (a batch is at most
   `MAX_BATCH`): steps in order, each followed by its check; then `verify`.
4. A host failing: a step exits non-zero, or its check fails → its
   rollbacks for steps `0..=i`, in reverse (skipping `no_change` steps with
   no rollback). A step whose command didn't finish (runner `Err`) → only
   steps `0..i`; the report says the step's state is unknown. `verify`
   failing → every step. Nothing to roll back → `Failed`.
5. A rollback failing stops that host's rollbacks: `RollbackFailed`.
6. After the batch, if any host isn't `Done`: every `Done` host of that
   batch is rolled back ("rolled back with its batch"); the plan stops.
7. After the canary batch succeeded: `Progress::Waiting`, sleep
   `wait_secs` (Stop cuts it short → stop, canary stays `Done`; the turn ending doesn't: the wait and re-check are part of the canary batch),
   then `verify` on the canary again; failing → canary rolled back, stop.
8. Stop at any moment: running work is dropped (the runner's futures are
   dropped, which ends their commands); hosts started but not finished are
   `Interrupted` (no rollback), never-started hosts `NotStarted`.
9. At the end: `Progress::Host { state: Ended(outcome) }` for every host,
   then `Progress::Finished { ok }`.

- [ ] **Step 1: report types.** `src/report.rs`:

```rust
//! What a plan did, per host, for Claude and the user.

/// Where a host ended up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostOutcome {
    /// Every step, check and verify passed.
    Done,
    /// Something failed (`why`) and its rollbacks ran.
    RolledBack { why: String },
    /// Something failed and a rollback failed too: needs a person.
    RollbackFailed { why: String },
    /// Something failed before anything needed undoing.
    Failed { why: String },
    /// Stopped mid-way: its state is unknown.
    Interrupted,
    NotStarted,
}

impl HostOutcome {
    /// A few words for the grid and the rollout view.
    pub fn label(&self) -> &'static str {
        match self {
            HostOutcome::Done => "done",
            HostOutcome::RolledBack { .. } => "rolled back",
            HostOutcome::RollbackFailed { .. } => "rollback failed",
            HostOutcome::Failed { .. } => "failed",
            HostOutcome::Interrupted => "interrupted (state unknown)",
            HostOutcome::NotStarted => "not started",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReport {
    pub id: String,
    pub name: String,
    pub outcome: HostOutcome,
}

/// Why the plan ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Every host is done.
    Completed,
    /// A host failed; its batch was rolled back.
    Failed,
    /// The user pressed Stop.
    Stopped,
    /// The agent's turn ended; the current batch finished first.
    WoundDown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub title: String,
    pub ending: Ending,
    /// In the order the hosts were to run.
    pub hosts: Vec<HostReport>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.ending == Ending::Completed
    }

    /// The report as Claude gets it: failed rollbacks first and loud.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for h in &self.hosts {
            if let HostOutcome::RollbackFailed { why } = &h.outcome {
                out.push_str(&format!(
                    "ROLLBACK FAILED on {}: {why}. Tell the user first: this host needs a \
                     person to look at it. Nothing more was run.\n",
                    h.name
                ));
            }
        }
        let n = self.hosts.len();
        out.push_str(&match self.ending {
            Ending::Completed => format!("Plan “{}”: done on all {n} hosts.\n", self.title),
            Ending::Failed => format!(
                "Plan “{}”: stopped after a failure; the failing batch was rolled back, \
                 earlier batches stay changed.\n",
                self.title
            ),
            Ending::Stopped => format!(
                "Plan “{}”: stopped by the user. Interrupted hosts weren't rolled back: \
                 their state is unknown.\n",
                self.title
            ),
            Ending::WoundDown => format!(
                "Plan “{}”: stopped after the current batch because the turn ended.\n",
                self.title
            ),
        });
        for h in &self.hosts {
            let detail = match &h.outcome {
                HostOutcome::RolledBack { why }
                | HostOutcome::RollbackFailed { why }
                | HostOutcome::Failed { why } => format!(": {why}"),
                _ => String::new(),
            };
            out.push_str(&format!("- {}: {}{detail}\n", h.name, h.outcome.label()));
        }
        out
    }
}
```

- [ ] **Step 2: engine types and tests.** `src/engine.rs` top:

```rust
//! Runs a reviewed plan. See the crate docs and [`run`].

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::report::{Ending, HostOutcome, HostReport, Report};
use crate::review::{PlanHost, Reviewed};
use crate::{Check, Expect, Plan};

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// What a command did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    pub status: Option<u32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs one command on one host (by id), with its own time limit. `Err`:
/// it didn't run or didn't finish. Dropping the future must end the
/// command.
pub trait Runner: Send + Sync + 'static {
    fn run(&self, host: String, command: String) -> BoxFuture<Result<Ran, String>>;
}

/// Where a host is, as it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostState {
    /// Running step `index` (from 0) of `of`.
    Step { index: usize, of: usize, name: String },
    Checking { step: String },
    Verifying,
    RollingBack,
    Ended(HostOutcome),
}

/// What the engine reports as it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Hosts per batch, `(id, name)`; the first batch is the canary.
    Started { title: String, batches: Vec<Vec<(String, String)>> },
    /// Batch `index` (from 0) started.
    Batch { index: usize },
    /// Waiting `secs` after the canary before checking it again.
    Waiting { secs: u64 },
    Host { id: String, name: String, state: HostState },
    Finished { ok: bool },
}
```

  `src/tests.rs` (write all before implementing `run`):

```rust
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use termon_fleet::Level;
use tokio::sync::{mpsc, watch};

use crate::*;

/// Records every command; answers by `(host, command)`: a scripted result,
/// else exit 0. `hang` commands never finish.
#[derive(Default)]
struct Fake {
    seen: Mutex<Vec<(String, String)>>,
    answers: Mutex<HashMap<(String, String), Result<Ran, String>>>,
    hang: Mutex<Vec<(String, String)>>,
}

impl Fake {
    fn fail(&self, host: &str, command: &str) {
        self.answers.lock().unwrap().insert(
            (host.into(), command.into()),
            Ok(Ran { status: Some(1), stderr: "boom".into(), ..Ran::default() }),
        );
    }
    fn hang(&self, host: &str, command: &str) {
        self.hang.lock().unwrap().push((host.into(), command.into()));
    }
    fn seen(&self, host: &str) -> Vec<String> {
        self.seen.lock().unwrap().iter().filter(|(h, _)| h == host).map(|(_, c)| c.clone()).collect()
    }
}

impl Runner for Arc<Fake> {
    fn run(&self, host: String, command: String) -> BoxFuture<Result<Ran, String>> {
        let fake = self.clone();
        Box::pin(async move {
            let key = (host.clone(), command.clone());
            fake.seen.lock().unwrap().push(key.clone());
            if fake.hang.lock().unwrap().contains(&key) {
                std::future::pending::<()>().await;
            }
            // Commands take a second, so Stop can land mid-way.
            tokio::time::sleep(Duration::from_secs(1)).await;
            fake.answers.lock().unwrap().get(&key).cloned()
                .unwrap_or(Ok(Ran { status: Some(0), ..Ran::default() }))
        })
    }
}

fn check(command: &str) -> Check {
    Check { command: command.into(), expect: Expect::ExitZero, attempts: 1, interval_secs: 5 }
}

/// Two steps (`s1`, `s2`, checked by `c1`, `c2`, undone by `r1`, `r2`),
/// verified by `v`, on hosts a..=e, batch 2, canary wait 30 s.
fn reviewed(hosts: &[&str]) -> Reviewed {
    let step = |n: u8| Step {
        name: format!("step {n}"),
        command: format!("s{n}"),
        check: check(&format!("c{n}")),
        rollback: Some(format!("r{n}")),
        no_change: false,
    };
    let plan = Plan {
        title: "t".into(),
        why: "w".into(),
        target: "all".into(),
        steps: vec![step(1), step(2)],
        verify: check("v"),
        strategy: Strategy { canary: None, batch: 2, wait_after_canary_secs: Some(30) },
    };
    let mut batches = vec![vec![]];
    for (i, name) in hosts.iter().enumerate() {
        let host = PlanHost { id: (*name).into(), name: (*name).into(), level: Level::Ask };
        if i == 0 { batches[0].push(host) } else if (i - 1) % 2 == 0 { batches.push(vec![host]) } else { batches.last_mut().unwrap().push(host) }
    }
    Reviewed { plan, batches, wait_secs: 30, alone: false }
}

struct Run {
    report: Report,
    progress: Vec<Progress>,
}

async fn go(fake: &Arc<Fake>, r: Reviewed, stop_after: Option<Duration>) -> Run {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (stop_tx, stop) = watch::channel(0u64);
    let (_wind_tx, wind) = watch::channel(false);
    if let Some(after) = stop_after {
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            stop_tx.send_modify(|n| *n += 1);
            std::future::pending::<()>().await; // keep the sender
        });
    } else {
        std::mem::forget(stop_tx);
    }
    let report = run(r, Arc::new(fake.clone()), tx, stop, wind).await;
    let mut progress = Vec::new();
    while let Ok(p) = rx.try_recv() { progress.push(p) }
    Run { report, progress }
}

fn outcomes(report: &Report) -> Vec<(&str, &'static str)> {
    report.hosts.iter().map(|h| (h.name.as_str(), h.outcome.label())).collect()
}

#[tokio::test(start_paused = true)]
async fn all_goes_well_canary_wait_then_batches() {
    let fake = Arc::new(Fake::default());
    let run = go(&fake, reviewed(&["a", "b", "c"]), None).await;
    assert_eq!(run.report.ending, Ending::Completed);
    assert_eq!(outcomes(&run.report), vec![("a", "done"), ("b", "done"), ("c", "done")]);
    // The canary: steps, checks, verify, then verify again after the wait.
    assert_eq!(fake.seen("a"), ["s1", "c1", "s2", "c2", "v", "v"]);
    assert_eq!(fake.seen("b"), ["s1", "c1", "s2", "c2", "v"]);
    assert!(run.progress.contains(&Progress::Waiting { secs: 30 }));
    assert!(matches!(run.progress.last(), Some(Progress::Finished { ok: true })));
}

#[tokio::test(start_paused = true)]
async fn a_failed_check_rolls_back_that_host_and_its_batch_and_stops() {
    let fake = Arc::new(Fake::default());
    fake.fail("c", "c2");
    let run = go(&fake, reviewed(&["a", "b", "c", "d"]), None).await;
    assert_eq!(run.report.ending, Ending::Failed);
    assert_eq!(
        outcomes(&run.report),
        vec![("a", "done"), ("b", "rolled back"), ("c", "rolled back"), ("d", "not started")]
    );
    // c: its own rollbacks for steps 2 and 1, in reverse.
    assert_eq!(fake.seen("c"), ["s1", "c1", "s2", "c2", "r2", "r1"]);
    // b finished, then was rolled back with its batch.
    assert_eq!(fake.seen("b"), ["s1", "c1", "s2", "c2", "v", "r2", "r1"]);
    assert!(fake.seen("d").is_empty());
    assert!(run.report.text().contains("c: rolled back: check after “step 2” failed"));
}

#[tokio::test(start_paused = true)]
async fn a_failed_step_rolls_back_through_itself() {
    let fake = Arc::new(Fake::default());
    fake.fail("a", "s1");
    let run = go(&fake, reviewed(&["a", "b"]), None).await;
    assert_eq!(outcomes(&run.report), vec![("a", "rolled back"), ("b", "not started")]);
    assert_eq!(fake.seen("a"), ["s1", "r1"]);
}

#[tokio::test(start_paused = true)]
async fn a_step_that_didnt_finish_isnt_rolled_back_itself() {
    let fake = Arc::new(Fake::default());
    fake.answers.lock().unwrap().insert(("a".into(), "s1".into()), Err("needs sign-in".into()));
    let run = go(&fake, reviewed(&["a"]), None).await;
    assert_eq!(outcomes(&run.report), vec![("a", "failed")]);
    assert_eq!(fake.seen("a"), ["s1"]);
    assert!(run.report.text().contains("state unknown"));
}

#[tokio::test(start_paused = true)]
async fn a_failed_rollback_is_loud_and_stops_that_hosts_rollbacks() {
    let fake = Arc::new(Fake::default());
    fake.fail("a", "c2");
    fake.fail("a", "r2");
    let run = go(&fake, reviewed(&["a", "b"]), None).await;
    assert_eq!(outcomes(&run.report), vec![("a", "rollback failed"), ("b", "not started")]);
    assert_eq!(fake.seen("a"), ["s1", "c1", "s2", "c2", "r2"]);
    assert!(run.report.text().starts_with("ROLLBACK FAILED on a"));
}

#[tokio::test(start_paused = true)]
async fn the_canary_is_checked_again_after_the_wait() {
    let fake = Arc::new(Fake::default());
    // `v` passes the first time and fails after the wait.
    let calls = Arc::new(Mutex::new(0));
    struct Flaky(Arc<Fake>, Arc<Mutex<u32>>);
    impl Runner for Flaky {
        fn run(&self, host: String, command: String) -> BoxFuture<Result<Ran, String>> {
            if command == "v" {
                let mut n = self.1.lock().unwrap();
                *n += 1;
                if *n == 2 {
                    self.0.seen.lock().unwrap().push((host, command));
                    return Box::pin(async { Ok(Ran { status: Some(1), ..Ran::default() }) });
                }
            }
            self.0.run(host, command)
        }
    }
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_s, stop) = watch::channel(0u64);
    let (_w, wind) = watch::channel(false);
    let report = run(reviewed(&["a", "b"]), Arc::new(Flaky(fake.clone(), calls)), tx, stop, wind).await;
    assert_eq!(outcomes(&report), vec![("a", "rolled back"), ("b", "not started")]);
    assert_eq!(fake.seen("a"), ["s1", "c1", "s2", "c2", "v", "v", "r2", "r1"]);
}

#[tokio::test(start_paused = true)]
async fn checks_retry_until_they_pass() {
    let fake = Arc::new(Fake::default());
    let mut r = reviewed(&["a"]);
    r.plan.steps[0].check.attempts = 3;
    r.plan.steps[0].check.expect = Expect::StdoutContains { text: "active".into() };
    // c1 prints nothing: fails 3 times, 5 s apart.
    let start = tokio::time::Instant::now();
    let run = go(&fake, r, None).await;
    assert_eq!(fake.seen("a"), ["s1", "c1", "c1", "c1", "r1"]);
    assert_eq!(outcomes(&run.report), vec![("a", "rolled back")]);
    assert!(start.elapsed() >= Duration::from_secs(10));
}

#[tokio::test(start_paused = true)]
async fn stop_mid_step_interrupts_without_rollback() {
    let fake = Arc::new(Fake::default());
    fake.hang("b", "s1");
    // a: canary takes ~5 s + 30 s wait + 1 s verify; stop while b hangs.
    let run = go(&fake, reviewed(&["a", "b", "c"]), Some(Duration::from_secs(60))).await;
    assert_eq!(run.report.ending, Ending::Stopped);
    assert_eq!(
        outcomes(&run.report),
        vec![("a", "done"), ("b", "interrupted (state unknown)"), ("c", "done")]
    );
    assert_eq!(fake.seen("b"), ["s1"]);
}

#[tokio::test(start_paused = true)]
async fn stop_during_the_canary_wait_stops_before_the_next_batch() {
    let fake = Arc::new(Fake::default());
    let run = go(&fake, reviewed(&["a", "b"]), Some(Duration::from_secs(10))).await;
    assert_eq!(run.report.ending, Ending::Stopped);
    assert_eq!(outcomes(&run.report), vec![("a", "done"), ("b", "not started")]);
}

#[tokio::test(start_paused = true)]
async fn the_turn_ending_finishes_the_batch_then_stops() {
    let fake = Arc::new(Fake::default());
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_s, stop) = watch::channel(0u64);
    let (wind_tx, wind) = watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        drop(wind_tx); // the tool's future was dropped
    });
    let report = run(reviewed(&["a", "b"]), Arc::new(fake.clone()), tx, stop, wind).await;
    assert_eq!(report.ending, Ending::WoundDown);
    assert_eq!(outcomes(&report), vec![("a", "done"), ("b", "not started")]);
    assert_eq!(fake.seen("a"), ["s1", "c1", "s2", "c2", "v"]);
}
```

  (`stop_mid_step_interrupts_without_rollback`: c is in b's batch and
  finishes; it is `Done` because a stopped batch isn't rolled back. Keep
  that behaviour: the state of b is unknown, so nothing is undone
  automatically, and the report says so.)

  Run: `rtk proxy cargo test -p termon-rollout` — expect FAIL (`run` missing).

- [ ] **Step 3: implement `run`.** Rest of `src/engine.rs`:

```rust
/// Resolves when Stop is pressed; never if it can't be.
async fn stopped(stop: &mut watch::Receiver<u64>) {
    if stop.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Resolves when the turn ended: set, or its sender dropped.
async fn wound_down(wind: &mut watch::Receiver<bool>) {
    let _ = wind.wait_for(|v| *v).await;
}

fn is_wound_down(wind: &watch::Receiver<bool>) -> bool {
    *wind.borrow() || wind.has_changed().is_err()
}

/// A failure on a host: what failed, and the last step to undo.
struct Failure {
    through: Option<usize>,
    why: String,
}

/// One line about a failed command.
fn failed(r: &Ran) -> String {
    let status = r.status.map_or("no exit status".to_owned(), |s| format!("exit {s}"));
    let text = if r.stderr.trim().is_empty() { &r.stdout } else { &r.stderr };
    let text = text.trim();
    let tail: String = text.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
    if tail.is_empty() { status } else { format!("{status}: {tail}") }
}

fn passes(c: &Check, r: &Ran) -> Result<(), String> {
    if r.status != Some(0) {
        return Err(failed(r));
    }
    match &c.expect {
        Expect::ExitZero => Ok(()),
        Expect::StdoutContains { text } if r.stdout.contains(text.as_str()) => Ok(()),
        Expect::StdoutContains { text } => Err(format!("output doesn’t contain “{text}”")),
        Expect::StdoutEquals { text } if r.stdout.trim() == text.trim() => Ok(()),
        Expect::StdoutEquals { text } => Err(format!("output isn’t “{}”", text.trim())),
    }
}

async fn check(c: &Check, host: &str, runner: &dyn Runner) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 1..=c.attempts.max(1) {
        if attempt > 1 {
            tokio::time::sleep(Duration::from_secs(c.interval_secs)).await;
        }
        match runner.run(host.to_owned(), c.command.clone()).await {
            Ok(r) => match passes(c, &r) {
                Ok(()) => return Ok(()),
                Err(why) => last = why,
            },
            Err(e) => last = e,
        }
    }
    Err(format!("`{}`: {last}", c.command))
}

struct Ctx {
    plan: Plan,
    runner: Arc<dyn Runner>,
    progress: mpsc::UnboundedSender<Progress>,
}

impl Ctx {
    fn tell(&self, host: &PlanHost, state: HostState) {
        let _ = self.progress.send(Progress::Host {
            id: host.id.clone(),
            name: host.name.clone(),
            state,
        });
    }

    /// Steps with their checks, then verify.
    async fn apply(&self, host: &PlanHost) -> Result<(), Failure> {
        let steps = &self.plan.steps;
        for (i, step) in steps.iter().enumerate() {
            self.tell(host, HostState::Step { index: i, of: steps.len(), name: step.name.clone() });
            match self.runner.run(host.id.clone(), step.command.clone()).await {
                Err(e) => {
                    return Err(Failure {
                        through: i.checked_sub(1),
                        why: format!("step “{}” didn’t finish: {e} (its state is unknown)", step.name),
                    });
                }
                Ok(r) if r.status != Some(0) => {
                    return Err(Failure {
                        through: Some(i),
                        why: format!("step “{}” failed: {}", step.name, failed(&r)),
                    });
                }
                Ok(_) => {}
            }
            self.tell(host, HostState::Checking { step: step.name.clone() });
            if let Err(why) = check(&step.check, &host.id, &*self.runner).await {
                return Err(Failure {
                    through: Some(i),
                    why: format!("check after “{}” failed: {why}", step.name),
                });
            }
        }
        self.verify(host).await
    }

    async fn verify(&self, host: &PlanHost) -> Result<(), Failure> {
        self.tell(host, HostState::Verifying);
        check(&self.plan.verify, &host.id, &*self.runner)
            .await
            .map_err(|why| Failure {
                through: self.plan.steps.len().checked_sub(1),
                why: format!("verify failed: {why}"),
            })
    }

    /// Rollbacks of steps `0..=through`, last first; stops at the first
    /// that fails.
    async fn undo(&self, host: &PlanHost, through: usize) -> Result<(), String> {
        self.tell(host, HostState::RollingBack);
        for step in self.plan.steps[..=through].iter().rev() {
            let Some(rollback) = step.rollback.as_deref().filter(|r| !r.trim().is_empty()) else {
                continue;
            };
            match self.runner.run(host.id.clone(), rollback.to_owned()).await {
                Ok(r) if r.status == Some(0) => {}
                Ok(r) => return Err(format!("rollback of “{}” failed: {}", step.name, failed(&r))),
                Err(e) => return Err(format!("rollback of “{}” didn’t finish: {e}", step.name)),
            }
        }
        Ok(())
    }

    /// What a failure comes to once its rollbacks ran.
    async fn recover(&self, host: &PlanHost, failure: Failure) -> HostOutcome {
        let Some(through) = failure.through else {
            return HostOutcome::Failed { why: failure.why };
        };
        match self.undo(host, through).await {
            Ok(()) => HostOutcome::RolledBack { why: failure.why },
            Err(e) => HostOutcome::RollbackFailed { why: format!("{}; then {e}", failure.why) },
        }
    }
}

/// Outcomes of one batch's hosts. A host that started but hasn't ended
/// is `Interrupted`, so whatever is here when Stop drops the batch is true.
type Slots = Arc<Mutex<Vec<HostOutcome>>>;

/// Runs one batch to its end (all hosts done, or failed and rolled back).
/// Whether every host is done.
async fn run_batch(ctx: &Arc<Ctx>, hosts: &[PlanHost], slots: &Slots) -> bool {
    let mut set = JoinSet::new();
    for (i, host) in hosts.iter().enumerate() {
        slots.lock().unwrap()[i] = HostOutcome::Interrupted;
        let (ctx, host, slots) = (ctx.clone(), host.clone(), slots.clone());
        set.spawn(async move {
            let outcome = match ctx.apply(&host).await {
                Ok(()) => HostOutcome::Done,
                Err(failure) => ctx.recover(&host, failure).await,
            };
            slots.lock().unwrap()[i] = outcome;
        });
    }
    while set.join_next().await.is_some() {}
    if slots.lock().unwrap().iter().all(|o| *o == HostOutcome::Done) {
        return true;
    }
    // Roll back the hosts of this batch that succeeded.
    let last = ctx.plan.steps.len() - 1;
    for (i, host) in hosts.iter().enumerate() {
        if slots.lock().unwrap()[i] != HostOutcome::Done {
            continue;
        }
        slots.lock().unwrap()[i] = HostOutcome::Interrupted;
        let (ctx, host, slots) = (ctx.clone(), host.clone(), slots.clone());
        set.spawn(async move {
            let why = "rolled back with its batch: another host failed".to_owned();
            let outcome = match ctx.undo(&host, last).await {
                Ok(()) => HostOutcome::RolledBack { why },
                Err(e) => HostOutcome::RollbackFailed { why: format!("{why}; then {e}") },
            };
            slots.lock().unwrap()[i] = outcome;
        });
    }
    while set.join_next().await.is_some() {}
    false
}

/// Runs `review`'s plan to its end, Stop, or (after the current batch) the
/// turn ending: `wind` set or its sender dropped. Never panics on a
/// runner's error; reports it.
pub async fn run(
    review: Reviewed,
    runner: Arc<dyn Runner>,
    progress: mpsc::UnboundedSender<Progress>,
    mut stop: watch::Receiver<u64>,
    mut wind: watch::Receiver<bool>,
) -> Report {
    let Reviewed { plan, batches, wait_secs, .. } = review;
    let title = plan.title.trim().to_owned();
    let _ = progress.send(Progress::Started {
        title: title.clone(),
        batches: batches
            .iter()
            .map(|b| b.iter().map(|h| (h.id.clone(), h.name.clone())).collect())
            .collect(),
    });
    let ctx = Arc::new(Ctx { plan, runner, progress: progress.clone() });
    let slots: Vec<Slots> = batches
        .iter()
        .map(|b| Arc::new(Mutex::new(vec![HostOutcome::NotStarted; b.len()])))
        .collect();
    let mut ending = Ending::Completed;
    for (index, hosts) in batches.iter().enumerate() {
        if stop.has_changed().unwrap_or(false) {
            ending = Ending::Stopped;
            break;
        }
        if is_wound_down(&wind) {
            ending = Ending::WoundDown;
            break;
        }
        let _ = progress.send(Progress::Batch { index });
        let done = tokio::select! {
            done = run_batch(&ctx, hosts, &slots[index]) => done,
            _ = stopped(&mut stop) => { ending = Ending::Stopped; break; }
        };
        if !done {
            ending = Ending::Failed;
            break;
        }
        if index == 0 && wait_secs > 0 {
            // The canary: wait, then check it again.
            let _ = progress.send(Progress::Waiting { secs: wait_secs });
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                _ = stopped(&mut stop) => { ending = Ending::Stopped; break; }
                _ = wound_down(&mut wind) => { ending = Ending::WoundDown; break; }
            }
            let canary = &hosts[0];
            slots[0].lock().unwrap()[0] = HostOutcome::Interrupted;
            let rechecked = tokio::select! {
                r = async {
                    match ctx.verify(canary).await {
                        Ok(()) => HostOutcome::Done,
                        Err(f) => ctx.recover(canary, Failure {
                            why: format!("after the {wait_secs} s wait, {}", f.why),
                            ..f
                        }).await,
                    }
                } => r,
                _ = stopped(&mut stop) => { ending = Ending::Stopped; break; }
            };
            let ok = rechecked == HostOutcome::Done;
            slots[0].lock().unwrap()[0] = rechecked;
            if !ok {
                ending = Ending::Failed;
                break;
            }
        }
    }
    let mut hosts_out = Vec::new();
    for (hosts, slots) in batches.iter().zip(&slots) {
        let slots = slots.lock().unwrap();
        for (host, outcome) in hosts.iter().zip(slots.iter()) {
            let _ = progress.send(Progress::Host {
                id: host.id.clone(),
                name: host.name.clone(),
                state: HostState::Ended(outcome.clone()),
            });
            hosts_out.push(HostReport {
                id: host.id.clone(),
                name: host.name.clone(),
                outcome: outcome.clone(),
            });
        }
    }
    if ending == Ending::Completed && hosts_out.iter().any(|h| h.outcome != HostOutcome::Done) {
        ending = Ending::Failed;
    }
    let _ = progress.send(Progress::Finished { ok: ending == Ending::Completed });
    Report { title, ending, hosts: hosts_out }
}
```

  Notes for the implementer:
  - The canary wait and re-verify happen only when `wait_secs > 0`, also for
    a one-host plan.
  - Check that the test check commands pass `termon_fleet::read_only`
    (`curl -fsS …`, `systemctl is-active …`); if one doesn't, use one that
    does in the tests rather than loosening the check.
  - Dropping the `run_batch` future in `select!` drops the `JoinSet`, which
    aborts its tasks and with them the runner's futures.
  - The `verify`-after-wait `Failure` keeps `through` from `ctx.verify`.

- [ ] **Step 4:** `rtk proxy cargo test -p termon-rollout` — PASS. Then
  `rtk proxy cargo clippy -p termon-rollout --all-targets -- -D warnings`.

---

### Task 4: settings: batch size and canary wait; core: `FleetRules`

**Files:**
- Modify: `crates/termon-settings/src/lib.rs`
- Modify: `crates/termon-core/Cargo.toml`, `src/fleet.rs`, `src/agent.rs`,
  `src/lib.rs`
- Modify: `crates/termon-ui/src/agent/panel.rs` (two call sites)
- Test: `crates/termon-settings/src/lib.rs`, `crates/termon-core/tests/fleet.rs`

- [ ] **Step 1: settings test (red).** Extend the existing round-trip test
  that sets `fleet_forbidden` (around `settings.agent.fleet_forbidden =
  vec!["helm uninstall".into()]`):

```rust
        settings.agent.fleet_max_batch = 3;
        settings.agent.fleet_canary_wait_secs = 120;
        // …after the round trip and the `old` JSON parse:
        assert_eq!(old.agent.fleet_max_batch, 5);
        assert_eq!(old.agent.fleet_canary_wait_secs, 60);
```

- [ ] **Step 2:** add to `AgentSettings` (after `fleet_forbidden`) and its
  `Default`:

```rust
    /// The largest batch a fleet plan may change at once (after the canary).
    pub fleet_max_batch: usize,
    /// Seconds a plan waits after the canary before checking it again,
    /// unless the plan sets its own.
    pub fleet_canary_wait_secs: u64,
```

```rust
            fleet_max_batch: 5,
            fleet_canary_wait_secs: 60,
```

- [ ] **Step 3: core.** `termon-core/Cargo.toml`: add
  `termon-rollout.workspace = true`. In `src/fleet.rs` replace `Rules` with
  a public `FleetRules` and add `fleet_rules`:

```rust
/// What the fleet may touch and how plans run, from Settings → AI agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetRules {
    pub levels: Levels,
    pub forbidden: Vec<String>,
    pub limits: termon_rollout::Limits,
}

/// The fleet rules Settings → AI agent describes.
pub fn fleet_rules(settings: &AgentSettings) -> FleetRules {
    FleetRules {
        levels: fleet_levels(settings),
        forbidden: settings.fleet_forbidden.clone(),
        limits: termon_rollout::Limits {
            max_batch: settings.fleet_max_batch.clamp(1, termon_rollout::MAX_BATCH),
            canary_wait_secs: settings.fleet_canary_wait_secs.min(termon_rollout::MAX_WAIT_SECS),
        },
    }
}
```

  `FleetServers::new(core, rules: FleetRules, scope)`,
  `set_rules(&self, rules: FleetRules)`, field `rules: Arc<RwLock<FleetRules>>`.
  `AgentService::fleet_servers(&self, rules: FleetRules, scope: Target)` in
  `src/agent.rs`. Export `FleetRules, fleet_rules` from `src/lib.rs` next to
  `fleet_levels`. `Levels` must derive `PartialEq, Eq` (in
  `termon-fleet/src/target.rs`; add it if missing).

  The `FleetBackend` method for limits comes in Task 5; for now nothing
  reads `limits`.

- [ ] **Step 4: callers.** In `panel.rs` the two calls (≈ lines 513 and 636)
  become `servers.set_rules(termon_core::fleet_rules(&settings))` and
  `agent.fleet_servers(termon_core::fleet_rules(&settings), scope)`. Update
  `crates/termon-core/tests/fleet.rs` the same way.

- [ ] **Step 5:** `rtk proxy cargo test -p termon-settings -p termon-core` —
  PASS; `rtk proxy cargo build -p termon-ui`.

---

### Task 5: agent: `Action::RunPlan`, `AgentEvent::Rollout`, `submit_plan`

**Files:**
- Modify: `crates/termon-agent/Cargo.toml` (`termon-rollout.workspace =
  true`; dev `tokio` features add `"test-util"`)
- Modify: `src/lib.rs`, `src/policy.rs`, `src/tools.rs`, `src/fleet.rs`
- Modify: `crates/termon-core/src/fleet.rs` (`plan_limits`)
- Test: `src/fleet.rs` `mod tests`

- [ ] **Step 1: types.** `policy.rs`:

```rust
    /// A plan Termon will run across hosts. `starts_in`: seconds until it
    /// starts on its own (every host is Autonomous); `None`: it waits for
    /// the user.
    RunPlan {
        review: Box<termon_rollout::Reviewed>,
        starts_in: Option<u64>,
    },
```

  `tool_of`: `Action::RunPlan { .. } => "submit_plan"`. `summary`:
  `Action::RunPlan { review, .. } => review.plan.summary()`. `is_read` is
  unchanged (a plan isn't a read).

  `lib.rs`:

```rust
    /// How a plan's rollout is going.
    Rollout(termon_rollout::Progress),
```

  and `pub use termon_rollout::{HostOutcome, HostState, Plan, Progress, Reviewed};`.
  Extend `AuditEntry::tool`'s doc with `submit_plan`.

  `tools.rs`, on `ApprovalRequest`:

```rust
    /// The question was withdrawn: whoever asked stopped waiting (Stop, or a
    /// countdown ran out). The card should close.
    pub fn is_withdrawn(&self) -> bool {
        self.reply.is_closed()
    }
```

- [ ] **Step 2: backend.** `FleetBackend` gains:

```rust
    /// The user's plan limits (batch size, canary wait).
    fn plan_limits(&self) -> termon_rollout::Limits;
```

  `FleetServers` implements it from `rules.read().unwrap().limits`. The
  test backend in `fleet.rs` returns `Limits::default()` (or a field the
  tests can set).

- [ ] **Step 3: tests first (red),** in `fleet.rs` `mod tests`, with the
  existing fake backend (`hosts` with levels; records runs) and a scripted
  approver. Use `#[tokio::test(start_paused = true)]` so the countdown and
  canary waits pass instantly. Helper to build a plan JSON-free:

```rust
    fn plan(target: &str) -> termon_rollout::Plan {
        serde_json::from_value(serde_json::json!({
            "title": "Reload nginx", "why": "config changed", "target": target,
            "steps": [{"name": "reload", "command": "systemctl reload nginx",
                       "check": {"command": "systemctl is-active nginx"},
                       "rollback": "systemctl reload nginx"}],
            "verify": {"command": "systemctl is-active nginx"},
            "strategy": {"wait_after_canary_secs": 0}
        })).unwrap()
    }
```

  Tests (names say what they assert):
  - `a_plan_on_ask_hosts_waits_for_approval_then_runs_canary_first`: two
    `Ask` hosts; approver allows; the approver saw one
    `Action::RunPlan { starts_in: None, .. }`; runs happened on the canary
    before the other host; the result text starts with `Plan “Reload
    nginx”: done on all 2 hosts.`; one `AgentEvent::Audit` with
    `tool == "submit_plan"` and `action == plan.summary()`; `AgentEvent::Rollout`
    events include `Started` and `Finished { ok: true }`; `AgentEvent::Fleet`
    events show each host `Running` then `Done { ok: true }`.
  - `a_rejected_plan_runs_nothing`: approver denies → refusal text contains
    "declined", no runs.
  - `a_plan_on_autonomous_hosts_starts_after_the_countdown`: all hosts
    `Autonomous`; approver never answers (a future that stays pending);
    the plan runs (paused time passes the 10 s); the approver saw
    `starts_in: Some(10)`.
  - `cancelling_the_countdown_runs_nothing`: all `Autonomous`; approver
    answers `Deny` → no runs.
  - `termon_rejects_bad_plans_with_every_reason`: a read-only host in
    target and a `reboot` rollback → refusal lists both; no question asked.
  - `stop_while_the_plan_waits_withdraws_it`: approver pending; fire
    `FleetStop::stop()` → refusal "Stopped by the user."; no runs.
  - `a_level_changed_during_approval_cancels_the_plan`: approver flips a
    host to `ReadOnly` in the fake backend before allowing → refusal says
    settings changed; no runs.
  - `only_one_plan_runs_at_a_time`: a plan whose step hangs (fake backend
    `hang`), call `submit_plan` again concurrently → second refused with
    "already running".

  Run `rtk proxy cargo test -p termon-agent fleet` — FAIL.

- [ ] **Step 4: implement** in `fleet.rs`:

```rust
/// Seconds before a plan on Autonomous hosts starts on its own.
pub const PLAN_COUNTDOWN_SECS: u64 = 10;
const BUSY: &str = "A plan is already running; wait for its report.";
const SETTINGS_CHANGED: &str =
    "Settings changed while the plan waited; nothing ran. Submit it again if it still applies.";

/// Runs plan commands through the fleet backend.
struct Via(Arc<dyn FleetBackend>);

impl termon_rollout::Runner for Via {
    fn run(&self, host: String, command: String) -> termon_rollout::BoxFuture<Result<termon_rollout::Ran, String>> {
        let run = self.0.run(host, command);
        Box::pin(async move {
            run.await.map(|r| termon_rollout::Ran { status: r.status, stdout: r.stdout, stderr: r.stderr })
        })
    }
}

fn plan_host(h: &FleetHost) -> termon_rollout::PlanHost {
    termon_rollout::PlanHost { id: h.id.clone(), name: h.name.clone(), level: h.level }
}
```

  `FleetTools` gains `plan_running: Arc<tokio::sync::Mutex<()>>` (in `new`:
  `Arc::default()`). New methods:

```rust
    /// The plan's hosts and its review, as of now.
    async fn review_plan(
        &self,
        plan: &termon_rollout::Plan,
    ) -> Result<termon_rollout::Reviewed, String> {
        let hosts = self.run_hosts(&plan.target).await?;
        termon_rollout::review(
            plan.clone(),
            hosts.iter().map(plan_host).collect(),
            &self.backend.plan_limits(),
            &self.backend.forbidden_patterns(),
        )
        .map_err(|why| {
            format!(
                "Termon rejected the plan; nothing ran:\n- {}\nFix these and submit it again.",
                why.join("\n- ")
            )
        })
    }

    /// Forwards the engine's progress to the UI: as it is for the rollout
    /// view, and as host runs for the grid.
    fn forward(&self, mut rx: mpsc::UnboundedReceiver<termon_rollout::Progress>) {
        let events = self.events.clone();
        tokio::spawn(async move {
            use termon_rollout::{HostOutcome, HostState, Progress};
            while let Some(p) = rx.recv().await {
                if let Progress::Host { id, name, state } = &p {
                    let run = match state {
                        HostState::Ended(HostOutcome::NotStarted) => None,
                        HostState::Ended(HostOutcome::Done) => Some(HostRun::Done { ok: true }),
                        HostState::Ended(o) => Some(HostRun::Failed(o.label().to_owned())),
                        _ => Some(HostRun::Running),
                    };
                    if let Some(run) = run {
                        let _ = events.send(AgentEvent::Fleet { host: id.clone(), name: name.clone(), run });
                    }
                }
                let _ = events.send(AgentEvent::Rollout(p));
            }
        });
    }
```

  The tool:

```rust
    #[tool(
        description = "Change hosts: submit a plan that Termon checks and runs for you, the only way to change more than one host. Termon runs it on one host first (the canary), waits, checks it again, then in batches; after every step it runs that step's check, and on any failure it runs the rollbacks of that host and its batch and stops. Every step needs a read-only check and a rollback (or no_change: true). Checks must be read-only commands. Ask hosts need the user's approval; on Autonomous hosts it starts after a short countdown the user can cancel. Returns what happened on each host."
    )]
    pub(crate) async fn submit_plan(
        &self,
        Parameters(plan): Parameters<termon_rollout::Plan>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut stop = self.stop.subscribe();
        let summary = plan.summary();
        let Ok(_running) = self.plan_running.clone().try_lock_owned() else {
            return Ok(refusal(BUSY));
        };
        let reviewed = tokio::select! {
            biased;
            _ = stopped(&mut stop) => None,
            r = self.review_plan(&plan) => Some(r),
        };
        let reviewed = match reviewed {
            None => {
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(STOPPED));
            }
            Some(Err(why)) => {
                self.audit(summary, "submit_plan", Outcome::Forbidden, Some(&why));
                return Ok(refusal(why));
            }
            Some(Ok(r)) => r,
        };
        let alone = reviewed.alone;
        let action = Action::RunPlan {
            review: Box::new(reviewed.clone()),
            starts_in: alone.then_some(PLAN_COUNTDOWN_SECS),
        };
        let countdown = async {
            if alone {
                tokio::time::sleep(std::time::Duration::from_secs(PLAN_COUNTDOWN_SECS)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let decision = tokio::select! {
            biased;
            _ = stopped(&mut stop) => None,
            d = self.approver.approve(action) => Some(d),
            _ = countdown => Some(Decision::Allow),
        };
        match decision {
            None => {
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(STOPPED));
            }
            Some(Decision::Deny) => {
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(DECLINED));
            }
            Some(_) => {}
        }
        // Levels, scope or limits may have changed while it waited.
        match self.review_plan(&plan).await {
            Ok(now) if now == reviewed => {}
            _ => {
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(SETTINGS_CHANGED));
            }
        }
        let (progress, rx) = mpsc::unbounded_channel();
        self.forward(rx);
        // Dropping this (the turn ended) lets the current batch finish, then stops.
        let (_wind, wind) = watch::channel(false);
        let runner = Arc::new(Via(self.backend.clone()));
        // The engine holds the one-plan lock until it ends, even if this
        // call is dropped meanwhile.
        let engine = tokio::spawn(async move {
            let _running = _running;
            termon_rollout::run(reviewed, runner, progress, stop, wind).await
        });
        let text_out = match engine.await {
            Ok(report) => {
                let out = report.text();
                self.audit(summary, "submit_plan", Outcome::Ran { ok: report.ok() }, Some(&out));
                out
            }
            Err(_) => {
                let out = "Termon hit an internal error running the plan; hosts' state is unknown.".to_owned();
                self.audit(summary, "submit_plan", Outcome::Failed, Some(&out));
                out
            }
        };
        Ok(text(text_out))
    }
```

  Note: `approve` returning `Allow` after a re-review mismatch is refused;
  `AllowForSession` is treated as `Allow` for plans (no "always" for plans).
  `Reviewed: PartialEq` makes the re-review comparison exact (same hosts,
  levels, batches, wait).

- [ ] **Step 5:** `rtk proxy cargo test -p termon-agent` — PASS. Build
  `termon-core` and `termon-ui` (new `Action` arm: add a match arm wherever
  `Action` is matched exhaustively, e.g. `approval_question` and
  `render_approval` in `panel.rs`; a placeholder arm is fine until Task 7:
  `Action::RunPlan { review, .. } => format!("Run the plan “{}”?", review.plan.title)`
  and `(IconName::ListChecks, div().into_any_element(), "Approve & run")`).

---

### Task 6: playbook and the scripted agent's `plan` word

**Files:**
- Modify: `crates/termon-agent/src/playbook.rs`, `src/testing.rs`
- Test: both files' tests

- [ ] **Step 1 (red):** in `playbook.rs` tests, extend
  `fleet_instructions` assertions: the text contains `submit_plan`,
  `canary`, `rollback`. In `testing.rs` (or the agent's integration tests
  that drive the scripted agent), add a test that `plan {json}` calls
  `submit_plan` with the parsed JSON (follow how `fleet TARGET CMD` is
  tested).

- [ ] **Step 2:** add to `FLEET_PLAYBOOK` (keep its voice and length; a
  paragraph, not a manual):

```text
Changing things: one host, one command → fleet_run on that host (it may ask the
user). Anything on more than one host, or several steps → submit_plan. Make the
plan small and real: steps in order; after each, a read-only check that proves
it worked (`systemctl is-active X`, `curl -fsS URL`, `nginx -t`), with
attempts/interval when a service needs time to come up; a rollback for every
step that is safe even if the step half-applied; a verify that shows the
service is healthy. Pick the least important host as canary. If Termon rejects
the plan, fix exactly what it lists. When the report comes back, tell the user
per host what changed, what was rolled back, and anything that needs a person —
a failed rollback first.
```

- [ ] **Step 3:** `testing.rs`: doc line `- `plan JSON` calls `submit_plan`
  with the parsed JSON;` and in the word match:

```rust
            // `plan {json}`
            "plan" => Some((
                "submit_plan",
                serde_json::from_str(rest).unwrap_or(Value::String(rest.to_owned())),
            )),
```

- [ ] **Step 4:** `rtk proxy cargo test -p termon-agent` — PASS.

---

### Task 7: UI: plan card and rollout view

**Files:**
- Modify: `crates/termon-ui/src/agent/thread.rs`, `panel.rs`
- Test: `crates/termon-ui/src/tests.rs`

**What it looks like** (match the existing card styles; mockup:
`.superpowers/brainstorm/*/content/fleet-detail.html`, "Plan card" and
"Rollout"):

```text
┌ ☑ Run this plan on 5 hosts?                                     ┐
│ Reload nginx                                                     │
│ Config changed on web-2…web-5 (why, as Claude wrote it)          │
│ 1. reload   `systemctl reload nginx`                             │
│    check    `systemctl is-active nginx`   undo `systemctl …`     │
│ Verify      `curl -fsS http://localhost/health`                  │
│ Canary web-1 · wait 60 s · then web-2, web-3 · web-4, web-5      │
│ ⌘Y approve · ⌘⌥Z reject                     [Reject] [Approve & run] │
└──────────────────────────────────────────────────────────────────┘
Autonomous: "Starts on its own in 7 s — every host is Autonomous."
             buttons [Cancel] [Run now]
Answered:   "Approved" / "Rejected" / "Started after the countdown"

┌ Rolling out: Reload nginx                         Canary ✓ › 2/3 ┐
│ web-1  done                                                      │
│ web-2  step 1/1 reload…                                          │
│ web-3  checking reload…                                          │
│ web-4  not started                                               │
└──────────────────────────────────────────────────────────────────┘
```

- [ ] **Step 1: thread model (tests first, red).** In `thread.rs`:

```rust
    /// A plan's rollout, as the engine reports it.
    Rollout(Rollout),
```

```rust
pub(super) struct Rollout {
    pub(super) title: SharedString,
    /// `(id, name)` per batch; the first is the canary.
    pub(super) batches: Vec<Vec<(String, String)>>,
    /// The batch running now, from 0.
    pub(super) batch: Option<usize>,
    pub(super) waiting: Option<u64>,
    /// By host id: what it's doing or how it ended.
    pub(super) states: std::collections::HashMap<String, termon_agent::HostState>,
    pub(super) finished: Option<bool>,
}
```

  `apply`: `AgentEvent::Rollout(Progress::Started { title, batches })`
  pushes a new `Item::Rollout`; the other `Progress` events update the last
  `Item::Rollout` (`Batch` sets `batch` and clears `waiting`; `Waiting`
  sets `waiting`; `Host` sets `states[id]`; `Finished` sets `finished`).
  Return `true`.

  `first_question`: for `Action::RunPlan`, `AllowForSession` maps to `Allow`
  (the existing fallthrough arm already does this; add a test).

  New: `pub(super) fn close_withdrawn(&mut self) -> bool`: for each open
  `Item::Approval` whose `request.is_withdrawn()`: take the request, set
  `answer = Some(Decision::Allow)` if the action is a `RunPlan` with
  `starts_in: Some(_)` (it started after the countdown), else leave
  `answer: None` ("Not answered"). Returns whether anything changed.

  Unit tests in `thread.rs`'s test module (or `tests.rs`):
  `a_rollout_is_one_item_updated_in_place`,
  `a_withdrawn_countdown_card_reads_started`.

- [ ] **Step 2: panel.** In `panel.rs`:
  - `approval_question`:
    `Action::RunPlan { review, starts_in: None } => format!("Run this plan on {} hosts?", review.host_count())`,
    `Action::RunPlan { starts_in: Some(_), .. } => "This plan starts on its own: every host is Autonomous.".into()`.
  - `render_approval`: for `RunPlan` the body is `render_plan_body(review, &mono, cx)`
    (new free fn): title (semibold), `why` (muted, wrapped), one row per
    step (`n. name`, the command in `code(...)`, then `check` and `undo`
    commands, smaller and muted), a `Verify` row, then the batches line
    built by a pure helper `batches_line(&Reviewed) -> String` →
    `"Canary web-1 · wait 60 s · then web-2, web-3 · web-4, web-5"` (write a
    unit test for it; omit "wait" when `wait_secs == 0`; a one-host plan is
    `"Only web-1"`). Icon `IconName::ListChecks` (pick an existing icon if
    that one doesn't exist). Buttons: Deny is labelled **Reject** (countdown:
    **Cancel**), Allow is **Approve & run** (countdown: **Run now**); no
    Always button for plans. Outcome line: `Decision::Allow` on a countdown
    card → "Started"; else "Approved"; `Deny` → "Rejected". No
    save-as-snippet button for plans.
  - Countdown: when a `RunPlan` card with `starts_in: Some(secs)` arrives in
    `ask`, store `deadline = Instant::now() + secs` on the panel
    (`countdowns: HashMap<usize, Instant>` keyed by item index) and start a
    1-second ticker (`cx.spawn` with the background executor's timer, the
    pattern the panel already uses for timers; grep `timer(`) that calls
    `cx.notify()` and `thread.close_withdrawn()` until no countdown is
    open. The card shows "Starts in N s" from the deadline. The engine's
    own countdown is the truth; the UI only displays it and closes the card
    once the tool withdrew the question.
  - Also call `close_withdrawn()` when the turn ends or Stop is pressed (with
    `expire_questions`).
  - `render_item`: `Item::Rollout(r) => self.render_rollout(index, r, cx)`:
    header "Rolling out: {title}" and a stage line from a pure helper
    `stage_line(&Rollout) -> String`: `"Canary ✓ › batch 2 of 3"`,
    `"Waiting 60 s after the canary"`, `"Done"`, `"Stopped"` (unit test it);
    then one row per host in batch order: name, and its state text from a
    pure helper `state_text(Option<&HostState>) -> String`:
    `None` → "not started", `Step { index, of, name }` → "step {index+1}/{of}
    {name}…", `Checking { step }` → "checking {step}…", `Verifying` →
    "verifying…", `RollingBack` → "rolling back…", `Ended(o)` → `o.label()`.
    Colour: done → success, rolled back/failed/interrupted → warn,
    rollback failed → error (bold). Element ids: `agent-rollout-{index}`,
    `agent-rollout-host-{id}` (`.test_support()` on both).
  - `row_key`/`sync_rows`: a `Rollout` item's key must change when it
    updates (hash `states.len()`, the states' labels, `batch`, `waiting`,
    `finished`) so the list re-renders it. Follow how `Tool` items are keyed.

- [ ] **Step 3: UI tests** in `tests.rs` (scripted agent where the flow
  needs the real tool; `ask_for_test` / `apply_for_test` where it doesn't):
  - `a_plan_card_shows_every_command_and_the_batches`: `ask_for_test` with
    an `Action::RunPlan` from a `review()` of 3 Ask hosts; the card's text
    has the step, check, rollback and verify commands and
    "Canary a · wait 60 s · then b, c"; buttons `agent-deny-{i}` reads
    Reject and `agent-allow-{i}` reads "Approve & run"; no
    `agent-always-{i}`.
  - `the_fleet_page_runs_an_approved_plan_and_shows_the_rollout`: the
    pattern of `the_fleet_page_checks_every_host_in_scope_and_stop_all_ends_it`
    (scripted agent, fake fleet with two hosts tagged `web`, level Ask):
    `page.ask("plan {json}")` with `wait_after_canary_secs: 0`; settle until
    a plan card is open; click `agent-allow-{i}`; settle until the
    transcript contains "done on all 2 hosts"; assert the rollout item
    exists with both hosts "done" and the grid cards show done.
  - `stop_all_during_a_plan_marks_hosts_interrupted`: the step command
    hangs in the fake runner/backend (use the backend's hanging command
    support from phase 1: grep `hang` in `termon-ssh/src/testing.rs` and the
    core fleet tests); press Stop all; the rollout shows "interrupted
    (state unknown)" and the transcript "stopped by the user".
  - `rejecting_a_plan_runs_nothing`.

  Run `rtk proxy cargo test -p termon-ui` — PASS.

---

### Task 8: Fleet page grid and settings

**Files:**
- Modify: `crates/termon-ui/src/fleet/mod.rs`, `src/settings/agent.rs`
- Test: `crates/termon-ui/src/tests.rs`

- [ ] **Step 1: grid.** The grid already shows `HostRun` per host from
  `AgentEvent::Fleet`; the plan's forwarder sends those, so hosts change
  colour during a rollout with no grid change. Add only: while a rollout
  is running (last `Item::Rollout` has `finished: None`), the grid header
  shows "Rolling out: {title}" under the scope line. Expose
  `AgentPanel::rollout_title(&self) -> Option<SharedString>`.

- [ ] **Step 2: settings (test first).** In Settings → AI agent, a new group
  "Fleet plans" after "Fleet levels by tag", with two `Select`s like the
  terminal's Scrollback select (`settings/page.rs`, `scrollback`):
  - "Largest batch": 1, 2, 3, 5, 10, 20 → `fleet_max_batch`; id
    `agent-fleet-batch`; description "Hosts a plan changes at once after the
    canary. Plans can choose fewer."
  - "Canary wait": 0 s, 30 s, 1 min, 2 min, 5 min, 10 min →
    `fleet_canary_wait_secs`; id `agent-fleet-wait`; description "How long a
    plan waits after the first host before checking it again and going on."
  Keywords: `plan`, `batch`, `canary`, `rollout`, `wait`. Changing either
  saves through `super::change` and, through the panel's settings observer
  (`follow_settings`), reaches `FleetServers::set_rules`.

  Test: `fleet_plan_limits_are_set_in_settings`: open Settings → AI agent,
  pick "10" in `agent-fleet-batch`, assert
  `settings.agent.fleet_max_batch == 10` (follow the existing settings
  select tests; grep `scrollback` in `tests.rs`).

- [ ] **Step 3:** `rtk proxy cargo test -p termon-ui` — PASS.

---

### Task 9: docs, full verification

**Files:**
- Modify: `docs/AI_AGENT.md` (Fleet agent section: plans, what Termon checks,
  canary/batches/rollback, countdown, Stop all during a plan, the two
  settings; the status line: what was and wasn't checked by hand),
  `SECURITY.md` (Fleet agent row: plans are the only multi-host change;
  checks read-only; forbidden in steps, checks and rollbacks; re-review
  after approval; Stop doesn't roll back), `README.md` (one line),
  `docs/superpowers/specs/2026-12-12-fleet-agent-design.md` (Status:
  "phases 1–2 built"; note the deviations listed at the top of this plan).
- Modify: `ARCHITECTURE.md` (the new crate, one paragraph, if the file lists
  crates).

- [ ] **Step 1:** write the docs. Say plainly what's untested by hand.
- [ ] **Step 2:** `rtk proxy cargo fmt --all`, then
  `rtk proxy cargo clippy --workspace --all-targets -- -D warnings`, then
  `rtk proxy cargo test --workspace`. All clean; note the test count.
- [ ] **Step 3: live check (only if the user asks).** Per the spec, no plan
  runs against the shared test server. A live check of plans needs a
  throwaway host the user provides; otherwise say it wasn't done.

---

## Self-review notes

- Spec coverage (phase 2): `termon-rollout` (Tasks 2–3), `submit_plan`
  (Task 5), plan card + countdown (Task 7), rollout view (Task 7), kill
  switch for plans (engine `stop`, Task 3; tool wiring, Task 5; UI, Task 7),
  validation rules (Task 2), settings `max_batch`/`canary_wait` (Tasks 4,
  8), playbook (Task 6), docs (Task 9). "Adapter errors: the current batch
  finishes" is the wind-down (Tasks 3, 5). Storage/audit tables are phase 3.
- The approval-card bug fix (Task 1) precedes the plan card because both
  rely on the audit summary matching the card's `Action::summary()`.
- Names used across tasks: `Plan::summary`, `Reviewed { plan, batches,
  wait_secs, alone }`, `Reviewed::host_count`, `Limits { max_batch,
  canary_wait_secs }`, `Progress::{Started, Batch, Waiting, Host,
  Finished}`, `HostState::{Step, Checking, Verifying, RollingBack, Ended}`,
  `HostOutcome::label`, `FleetRules`, `fleet_rules`,
  `FleetBackend::plan_limits`, `Action::RunPlan { review, starts_in }`,
  `AgentEvent::Rollout`, `ApprovalRequest::is_withdrawn`,
  `Thread::close_withdrawn`, `PLAN_COUNTDOWN_SECS`.
