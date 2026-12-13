//! Runs a reviewed plan. See the crate docs and [`run`].

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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

/// What a plan command is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandKind {
    /// A step's command.
    Step,
    /// The check after a step.
    Check,
    /// The plan's verify, including the canary's re-check after its wait.
    Verify,
    /// A step's rollback.
    Rollback,
}

/// Runs plan commands, and says whether hosts may still be changed.
pub trait Runner: Send + Sync + 'static {
    /// Runs one command on one host (by id), with its own time limit;
    /// `kind` says what the command is for. `Err`: it didn't run or didn't
    /// finish. Dropping the future must end the command.
    fn run(
        &self,
        host: String,
        command: String,
        kind: CommandKind,
    ) -> BoxFuture<Result<Ran, String>>;
    /// Whether every host (by id) may still be changed: in scope, at a
    /// level that allows changes. Asked before each batch after the
    /// canary, since Settings may change while a plan runs. `Err` is why
    /// not.
    fn may_change(&self, hosts: Vec<String>) -> BoxFuture<Result<(), String>>;
}

/// Where a host is, as it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostState {
    /// Running step `index` (from 0) of `of`.
    Step {
        index: usize,
        of: usize,
        name: String,
    },
    Checking {
        step: String,
    },
    Verifying,
    RollingBack,
    Ended(HostOutcome),
}

/// What the engine reports as it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Hosts per batch, `(id, name)`; the first batch is the canary.
    Started {
        title: String,
        batches: Vec<Vec<(String, String)>>,
    },
    /// Batch `index` (from 0) started.
    Batch { index: usize },
    /// Waiting `secs` after the canary before checking it again.
    Waiting { secs: u64 },
    Host {
        id: String,
        name: String,
        state: HostState,
    },
    /// The plan ended; `ok` when every host is done.
    Finished { ok: bool, ending: Ending },
}

/// The Stop button, as the run sees it: pressed once its value differs
/// from the value when the run started (or a press was waiting unseen
/// then). Holds even after the sender is dropped.
struct Stop {
    rx: watch::Receiver<u64>,
    start: u64,
    pressed: bool,
}

impl Stop {
    fn new(mut rx: watch::Receiver<u64>) -> Self {
        let pressed = rx.borrow().has_changed();
        let start = *rx.borrow_and_update();
        Self { rx, start, pressed }
    }

    fn is_pressed(&self) -> bool {
        self.pressed || *self.rx.borrow() != self.start
    }

    /// Resolves when Stop is pressed; never if it can't be any more.
    async fn pressed(&mut self) {
        if self.pressed {
            return;
        }
        let start = self.start;
        if self.rx.wait_for(|v| *v != start).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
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
    let status = r
        .status
        .map_or("no exit status".to_owned(), |s| format!("exit {s}"));
    let text = if r.stderr.trim().is_empty() {
        &r.stdout
    } else {
        &r.stderr
    };
    let text = text.trim();
    let tail: String = text
        .chars()
        .rev()
        .take(300)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if tail.is_empty() {
        status
    } else {
        format!("{status}: {tail}")
    }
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

/// Runs `c` (a step's check, or verify: `kind`) until it passes or runs out
/// of attempts.
async fn check(
    c: &Check,
    kind: CommandKind,
    host: &str,
    runner: &dyn Runner,
) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 1..=c.attempts.max(1) {
        if attempt > 1 {
            tokio::time::sleep(Duration::from_secs(c.interval_secs)).await;
        }
        match runner.run(host.to_owned(), c.command.clone(), kind).await {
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

    /// Puts a host's outcome in its slot and reports it at once.
    fn end(&self, slots: &Slots, i: usize, host: &PlanHost, outcome: HostOutcome) {
        lock(slots)[i] = outcome.clone();
        self.tell(host, HostState::Ended(outcome));
    }

    /// Steps with their checks, then verify.
    async fn apply(&self, host: &PlanHost) -> Result<(), Failure> {
        let steps = &self.plan.steps;
        for (i, step) in steps.iter().enumerate() {
            self.tell(
                host,
                HostState::Step {
                    index: i,
                    of: steps.len(),
                    name: step.name.clone(),
                },
            );
            match self
                .runner
                .run(host.id.clone(), step.command.clone(), CommandKind::Step)
                .await
            {
                Err(e) => {
                    return Err(Failure {
                        through: i.checked_sub(1),
                        why: format!(
                            "step “{}” didn’t finish: {e} (its state is unknown)",
                            step.name
                        ),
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
            self.tell(
                host,
                HostState::Checking {
                    step: step.name.clone(),
                },
            );
            if let Err(why) = check(&step.check, CommandKind::Check, &host.id, &*self.runner).await
            {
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
        check(
            &self.plan.verify,
            CommandKind::Verify,
            &host.id,
            &*self.runner,
        )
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
            match self
                .runner
                .run(host.id.clone(), rollback.to_owned(), CommandKind::Rollback)
                .await
            {
                Ok(r) if r.status == Some(0) => {}
                Ok(r) => {
                    return Err(format!(
                        "rollback of “{}” failed: {}",
                        step.name,
                        failed(&r)
                    ));
                }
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
            Err(e) => HostOutcome::RollbackFailed {
                why: format!("{}; then {e}", failure.why),
            },
        }
    }
}

/// Outcomes of one batch's hosts. A host that started but hasn't ended
/// is `Interrupted`, so whatever is here when Stop drops the batch is true.
type Slots = Arc<Mutex<Vec<HostOutcome>>>;

/// The slots, even if a panicking task poisoned them.
fn lock(slots: &Slots) -> MutexGuard<'_, Vec<HostOutcome>> {
    slots.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs one batch to its end (all hosts done, or failed and rolled back).
/// Whether every host is done. A host whose task panicked stays
/// `Interrupted`, which fails the batch.
async fn run_batch(ctx: &Arc<Ctx>, hosts: &[PlanHost], slots: &Slots) -> bool {
    let mut set = JoinSet::new();
    for (i, host) in hosts.iter().enumerate() {
        lock(slots)[i] = HostOutcome::Interrupted;
        let (ctx, host, slots) = (ctx.clone(), host.clone(), slots.clone());
        set.spawn(async move {
            let outcome = match ctx.apply(&host).await {
                Ok(()) => HostOutcome::Done,
                Err(failure) => ctx.recover(&host, failure).await,
            };
            ctx.end(&slots, i, &host, outcome);
        });
    }
    while set.join_next().await.is_some() {}
    if lock(slots).iter().all(|o| *o == HostOutcome::Done) {
        return true;
    }
    // Roll back the hosts of this batch that succeeded.
    let Some(last) = ctx.plan.steps.len().checked_sub(1) else {
        return false;
    };
    for (i, host) in hosts.iter().enumerate() {
        if lock(slots)[i] != HostOutcome::Done {
            continue;
        }
        lock(slots)[i] = HostOutcome::Interrupted;
        let (ctx, host, slots) = (ctx.clone(), host.clone(), slots.clone());
        set.spawn(async move {
            let why = "rolled back with its batch: another host failed".to_owned();
            let outcome = match ctx.undo(&host, last).await {
                Ok(()) => HostOutcome::RolledBack { why },
                Err(e) => HostOutcome::RollbackFailed {
                    why: format!("{why}; then {e}"),
                },
            };
            ctx.end(&slots, i, &host, outcome);
        });
    }
    while set.join_next().await.is_some() {}
    false
}

/// The canary, checked again after the wait (rolled back if it fails).
/// `Interrupted` if the check's task panicked.
async fn recheck(ctx: &Arc<Ctx>, canary: &PlanHost, wait_secs: u64) -> HostOutcome {
    let mut set = JoinSet::new();
    let (ctx, canary) = (ctx.clone(), canary.clone());
    set.spawn(async move {
        match ctx.verify(&canary).await {
            Ok(()) => HostOutcome::Done,
            Err(f) => {
                ctx.recover(
                    &canary,
                    Failure {
                        why: format!("after the {wait_secs} s wait, {}", f.why),
                        ..f
                    },
                )
                .await
            }
        }
    });
    match set.join_next().await {
        Some(Ok(outcome)) => outcome,
        _ => HostOutcome::Interrupted,
    }
}

/// Runs `review`'s plan to its end, Stop, or (after the current batch,
/// which for the canary includes its wait and re-check) the turn ending:
/// `wind` set or its sender dropped, or a host of the next batch no longer
/// allowing changes ([`Runner::may_change`]). Never panics on a runner's error or
/// panic, or on a hand-built `Reviewed` with no steps or an empty batch
/// (that fails with every host `NotStarted`); reports it.
pub async fn run(
    review: Reviewed,
    runner: Arc<dyn Runner>,
    progress: mpsc::UnboundedSender<Progress>,
    stop: watch::Receiver<u64>,
    wind: watch::Receiver<bool>,
) -> Report {
    let mut stop = Stop::new(stop);
    let Reviewed {
        plan,
        batches,
        wait_secs,
        ..
    } = review;
    let title = plan.title.trim().to_owned();
    let _ = progress.send(Progress::Started {
        title: title.clone(),
        batches: batches
            .iter()
            .map(|b| b.iter().map(|h| (h.id.clone(), h.name.clone())).collect())
            .collect(),
    });
    let runnable =
        !plan.steps.is_empty() && !batches.is_empty() && batches.iter().all(|b| !b.is_empty());
    let ctx = Arc::new(Ctx {
        plan,
        runner,
        progress: progress.clone(),
    });
    let slots: Vec<Slots> = batches
        .iter()
        .map(|b| Arc::new(Mutex::new(vec![HostOutcome::NotStarted; b.len()])))
        .collect();
    let mut ending = if runnable {
        Ending::Completed
    } else {
        Ending::Failed
    };
    for (index, hosts) in batches.iter().enumerate().filter(|_| runnable) {
        if stop.is_pressed() {
            ending = Ending::Stopped;
            break;
        }
        if is_wound_down(&wind) {
            ending = Ending::WoundDown;
            break;
        }
        // Settings may have changed since the review: a host that may no
        // longer be changed keeps its whole batch from starting. The
        // canary's batch was just reviewed.
        if index > 0 {
            let ids = hosts.iter().map(|h| h.id.clone()).collect();
            let allowed = tokio::select! {
                biased;
                _ = stop.pressed() => { ending = Ending::Stopped; break; }
                allowed = ctx.runner.may_change(ids) => allowed,
            };
            if allowed.is_err() {
                ending = Ending::SettingsChanged { batch: index };
                break;
            }
        }
        let _ = progress.send(Progress::Batch { index });
        let done = tokio::select! {
            biased;
            _ = stop.pressed() => { ending = Ending::Stopped; break; }
            done = run_batch(&ctx, hosts, &slots[index]) => done,
        };
        if !done {
            ending = Ending::Failed;
            break;
        }
        let Some(canary) = hosts.first().filter(|_| index == 0 && wait_secs > 0) else {
            continue;
        };
        // The canary: wait, then check it again. Both belong to its batch,
        // so the turn ending doesn't cut them short; Stop does.
        let _ = progress.send(Progress::Waiting { secs: wait_secs });
        tokio::select! {
            biased;
            _ = stop.pressed() => { ending = Ending::Stopped; break; }
            _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
        }
        lock(&slots[0])[0] = HostOutcome::Interrupted;
        let rechecked = tokio::select! {
            biased;
            _ = stop.pressed() => { ending = Ending::Stopped; break; }
            r = recheck(&ctx, canary, wait_secs) => r,
        };
        let ok = rechecked == HostOutcome::Done;
        ctx.end(&slots[0], 0, canary, rechecked);
        if !ok {
            ending = Ending::Failed;
            break;
        }
    }
    // Every host's final state, again (repeats are harmless): hosts that
    // never started or were interrupted are reported only here.
    let mut hosts_out = Vec::new();
    for (hosts, slots) in batches.iter().zip(&slots) {
        let slots = lock(slots);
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
    let _ = progress.send(Progress::Finished {
        ok: ending == Ending::Completed,
        ending,
    });
    Report {
        title,
        ending,
        hosts: hosts_out,
    }
}
