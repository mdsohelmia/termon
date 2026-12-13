//! Engine tests with a fake runner under paused time.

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
    seen: Mutex<Vec<(String, String, CommandKind)>>,
    answers: Mutex<HashMap<(String, String), Result<Ran, String>>>,
    hang: Mutex<Vec<(String, String)>>,
    /// Hosts that may no longer be changed (their level changed).
    forbidden: Mutex<Vec<String>>,
    /// Every host list `may_change` was asked about.
    asked: Mutex<Vec<Vec<String>>>,
}

impl Fake {
    fn fail(&self, host: &str, command: &str) {
        self.answers.lock().unwrap().insert(
            (host.into(), command.into()),
            Ok(Ran {
                status: Some(1),
                stderr: "boom".into(),
                ..Ran::default()
            }),
        );
    }
    fn hang(&self, host: &str, command: &str) {
        self.hang
            .lock()
            .unwrap()
            .push((host.into(), command.into()));
    }
    fn forbid(&self, host: &str) {
        self.forbidden.lock().unwrap().push(host.into());
    }
    fn seen(&self, host: &str) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(h, _, _)| h == host)
            .map(|(_, c, _)| c.clone())
            .collect()
    }
    /// What `host` ran, with what each command was for.
    fn kinds(&self, host: &str) -> Vec<(CommandKind, String)> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(h, _, _)| h == host)
            .map(|(_, c, k)| (*k, c.clone()))
            .collect()
    }
}

impl Runner for Arc<Fake> {
    fn run(
        &self,
        host: String,
        command: String,
        kind: CommandKind,
    ) -> BoxFuture<Result<Ran, String>> {
        let fake = self.clone();
        Box::pin(async move {
            let key = (host.clone(), command.clone());
            fake.seen
                .lock()
                .unwrap()
                .push((host.clone(), command.clone(), kind));
            if fake.hang.lock().unwrap().contains(&key) {
                std::future::pending::<()>().await;
            }
            // Commands take a second, so Stop can land mid-way.
            tokio::time::sleep(Duration::from_secs(1)).await;
            fake.answers
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap_or(Ok(Ran {
                    status: Some(0),
                    ..Ran::default()
                }))
        })
    }
    fn may_change(&self, hosts: Vec<String>) -> BoxFuture<Result<(), String>> {
        self.asked.lock().unwrap().push(hosts.clone());
        let forbidden = self.forbidden.lock().unwrap().clone();
        Box::pin(async move {
            match hosts.iter().find(|h| forbidden.contains(h)) {
                Some(h) => Err(format!("{h} is read-only now")),
                None => Ok(()),
            }
        })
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
        strategy: Strategy {
            canary: None,
            batch: 2,
            wait_after_canary_secs: Some(30),
        },
    };
    let mut batches = vec![vec![]];
    for (i, name) in hosts.iter().enumerate() {
        let host = PlanHost {
            id: (*name).into(),
            name: (*name).into(),
            level: Level::Ask,
        };
        if i == 0 {
            batches[0].push(host)
        } else if (i - 1) % 2 == 0 {
            batches.push(vec![host])
        } else {
            batches.last_mut().unwrap().push(host)
        }
    }
    Reviewed {
        plan,
        batches,
        wait_secs: 30,
        alone: false,
    }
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
    while let Ok(p) = rx.try_recv() {
        progress.push(p)
    }
    Run { report, progress }
}

fn outcomes(report: &Report) -> Vec<(&str, &'static str)> {
    report
        .hosts
        .iter()
        .map(|h| (h.name.as_str(), h.outcome.label()))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn all_goes_well_canary_wait_then_batches() {
    let fake = Arc::new(Fake::default());
    let run = go(&fake, reviewed(&["a", "b", "c"]), None).await;
    assert_eq!(run.report.ending, Ending::Completed);
    assert_eq!(
        outcomes(&run.report),
        vec![("a", "done"), ("b", "done"), ("c", "done")]
    );
    // The canary: steps, checks, verify, then verify again after the wait.
    assert_eq!(fake.seen("a"), ["s1", "c1", "s2", "c2", "v", "v"]);
    assert_eq!(fake.seen("b"), ["s1", "c1", "s2", "c2", "v"]);
    assert!(run.progress.contains(&Progress::Waiting { secs: 30 }));
    assert!(matches!(
        run.progress.last(),
        Some(Progress::Finished {
            ok: true,
            ending: Ending::Completed
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_failed_check_rolls_back_that_host_and_its_batch_and_stops() {
    let fake = Arc::new(Fake::default());
    fake.fail("c", "c2");
    let run = go(&fake, reviewed(&["a", "b", "c", "d"]), None).await;
    assert_eq!(run.report.ending, Ending::Failed);
    assert_eq!(
        outcomes(&run.report),
        vec![
            ("a", "done"),
            ("b", "rolled back"),
            ("c", "rolled back"),
            ("d", "not started")
        ]
    );
    // c: its own rollbacks for steps 2 and 1, in reverse.
    assert_eq!(fake.seen("c"), ["s1", "c1", "s2", "c2", "r2", "r1"]);
    // b finished, then was rolled back with its batch.
    assert_eq!(fake.seen("b"), ["s1", "c1", "s2", "c2", "v", "r2", "r1"]);
    assert!(fake.seen("d").is_empty());
    assert!(
        run.report
            .text()
            .contains("c: rolled back: check after “step 2” failed")
    );
}

#[tokio::test(start_paused = true)]
async fn the_runner_is_told_what_each_command_is_for() {
    use CommandKind::*;
    let fake = Arc::new(Fake::default());
    fake.fail("c", "c2");
    go(&fake, reviewed(&["a", "b", "c", "d"]), None).await;
    let k = |v: &[(CommandKind, &str)]| -> Vec<(CommandKind, String)> {
        v.iter().map(|(k, c)| (*k, (*c).to_owned())).collect()
    };
    assert_eq!(
        fake.kinds("c"),
        k(&[
            (Step, "s1"),
            (Check, "c1"),
            (Step, "s2"),
            (Check, "c2"),
            (Rollback, "r2"),
            (Rollback, "r1")
        ])
    );
    // The canary's verify, and its re-check after the wait.
    assert_eq!(
        fake.kinds("a"),
        k(&[
            (Step, "s1"),
            (Check, "c1"),
            (Step, "s2"),
            (Check, "c2"),
            (Verify, "v"),
            (Verify, "v")
        ])
    );
    // b: rolled back with its batch.
    assert_eq!(
        fake.kinds("b")[4..],
        k(&[(Verify, "v"), (Rollback, "r2"), (Rollback, "r1")])
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_step_rolls_back_through_itself() {
    let fake = Arc::new(Fake::default());
    fake.fail("a", "s1");
    let run = go(&fake, reviewed(&["a", "b"]), None).await;
    assert_eq!(
        outcomes(&run.report),
        vec![("a", "rolled back"), ("b", "not started")]
    );
    assert_eq!(fake.seen("a"), ["s1", "r1"]);
}

#[tokio::test(start_paused = true)]
async fn a_step_that_didnt_finish_isnt_rolled_back_itself() {
    let fake = Arc::new(Fake::default());
    fake.answers
        .lock()
        .unwrap()
        .insert(("a".into(), "s1".into()), Err("needs sign-in".into()));
    let run = go(&fake, reviewed(&["a"]), None).await;
    assert_eq!(outcomes(&run.report), vec![("a", "failed")]);
    assert_eq!(fake.seen("a"), ["s1"]);
    assert!(run.report.text().contains("its state is unknown"));
}

#[tokio::test(start_paused = true)]
async fn a_failed_rollback_is_loud_and_stops_that_hosts_rollbacks() {
    let fake = Arc::new(Fake::default());
    fake.fail("a", "c2");
    fake.fail("a", "r2");
    let run = go(&fake, reviewed(&["a", "b"]), None).await;
    assert_eq!(
        outcomes(&run.report),
        vec![("a", "rollback failed"), ("b", "not started")]
    );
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
        fn run(
            &self,
            host: String,
            command: String,
            kind: CommandKind,
        ) -> BoxFuture<Result<Ran, String>> {
            if command == "v" {
                let mut n = self.1.lock().unwrap();
                *n += 1;
                if *n == 2 {
                    self.0.seen.lock().unwrap().push((host, command, kind));
                    return Box::pin(async {
                        Ok(Ran {
                            status: Some(1),
                            ..Ran::default()
                        })
                    });
                }
            }
            self.0.run(host, command, kind)
        }
        fn may_change(&self, hosts: Vec<String>) -> BoxFuture<Result<(), String>> {
            self.0.may_change(hosts)
        }
    }
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_s, stop) = watch::channel(0u64);
    let (_w, wind) = watch::channel(false);
    let report = run(
        reviewed(&["a", "b"]),
        Arc::new(Flaky(fake.clone(), calls)),
        tx,
        stop,
        wind,
    )
    .await;
    assert_eq!(
        outcomes(&report),
        vec![("a", "rolled back"), ("b", "not started")]
    );
    assert_eq!(
        fake.seen("a"),
        ["s1", "c1", "s2", "c2", "v", "v", "r2", "r1"]
    );
}

#[tokio::test(start_paused = true)]
async fn checks_retry_until_they_pass() {
    let fake = Arc::new(Fake::default());
    let mut r = reviewed(&["a"]);
    r.plan.steps[0].check.attempts = 3;
    r.plan.steps[0].check.expect = Expect::StdoutContains {
        text: "active".into(),
    };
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
    let run = go(
        &fake,
        reviewed(&["a", "b", "c"]),
        Some(Duration::from_secs(60)),
    )
    .await;
    assert_eq!(run.report.ending, Ending::Stopped);
    assert_eq!(
        outcomes(&run.report),
        vec![
            ("a", "done"),
            ("b", "interrupted (state unknown)"),
            ("c", "done")
        ]
    );
    assert_eq!(fake.seen("b"), ["s1"]);
}

#[tokio::test(start_paused = true)]
async fn stop_during_the_canary_wait_stops_before_the_next_batch() {
    let fake = Arc::new(Fake::default());
    let run = go(&fake, reviewed(&["a", "b"]), Some(Duration::from_secs(10))).await;
    assert_eq!(run.report.ending, Ending::Stopped);
    assert_eq!(
        outcomes(&run.report),
        vec![("a", "done"), ("b", "not started")]
    );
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
    let report = run(
        reviewed(&["a", "b"]),
        Arc::new(fake.clone()),
        tx,
        stop,
        wind,
    )
    .await;
    assert_eq!(report.ending, Ending::WoundDown);
    assert_eq!(outcomes(&report), vec![("a", "done"), ("b", "not started")]);
    // The wait and the re-check are part of the canary's batch.
    assert_eq!(fake.seen("a"), ["s1", "c1", "s2", "c2", "v", "v"]);
    assert!(fake.seen("b").is_empty());
}

/// Wraps a [`Fake`]: after `(host, command)` finishes, presses Stop and
/// drops the sender, all in the same poll.
struct StopAfter {
    fake: Arc<Fake>,
    at: (String, String),
    stop: Arc<Mutex<Option<watch::Sender<u64>>>>,
}

impl Runner for StopAfter {
    fn run(
        &self,
        host: String,
        command: String,
        kind: CommandKind,
    ) -> BoxFuture<Result<Ran, String>> {
        let hit = (host.clone(), command.clone()) == self.at;
        let inner = self.fake.run(host, command, kind);
        let stop = self.stop.clone();
        Box::pin(async move {
            let r = inner.await;
            if hit && let Some(tx) = stop.lock().unwrap().take() {
                tx.send_modify(|n| *n += 1);
            }
            r
        })
    }
    fn may_change(&self, hosts: Vec<String>) -> BoxFuture<Result<(), String>> {
        self.fake.may_change(hosts)
    }
}

#[tokio::test(start_paused = true)]
async fn stop_then_a_dropped_sender_still_stops_at_the_batch_boundary() {
    // `select!` without `biased` would pick at random: try many times.
    for _ in 0..32 {
        let fake = Arc::new(Fake::default());
        let mut r = reviewed(&["a", "b", "c"]);
        r.wait_secs = 0;
        let (stop_tx, stop) = watch::channel(0u64);
        let (_w, wind) = watch::channel(false);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let runner = StopAfter {
            fake: fake.clone(),
            at: ("a".into(), "v".into()),
            stop: Arc::new(Mutex::new(Some(stop_tx))),
        };
        let report = run(r, Arc::new(runner), tx, stop, wind).await;
        assert_eq!(report.ending, Ending::Stopped);
        assert!(fake.seen("b").is_empty(), "{:?}", fake.seen("b"));
        assert!(fake.seen("c").is_empty());
        while let Ok(p) = rx.try_recv() {
            assert_ne!(p, Progress::Batch { index: 1 });
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_stop_pressed_before_the_run_stops_it_even_if_the_sender_is_gone() {
    let fake = Arc::new(Fake::default());
    let (stop_tx, mut stop) = watch::channel(0u64);
    stop.mark_unchanged();
    stop_tx.send_modify(|n| *n += 1);
    drop(stop_tx);
    let (_w, wind) = watch::channel(false);
    let (tx, _rx) = mpsc::unbounded_channel();
    let report = run(
        reviewed(&["a", "b"]),
        Arc::new(fake.clone()),
        tx,
        stop,
        wind,
    )
    .await;
    assert_eq!(report.ending, Ending::Stopped);
    assert_eq!(
        outcomes(&report),
        vec![("a", "not started"), ("b", "not started")]
    );
    assert!(fake.seen.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_hand_built_plan_without_steps_or_with_an_empty_batch_fails_cleanly() {
    let mut no_steps = reviewed(&["a", "b"]);
    no_steps.plan.steps.clear();
    let mut empty_batch = reviewed(&["a", "b"]);
    empty_batch.batches.push(vec![]);
    let mut empty_canary = reviewed(&["a", "b"]);
    empty_canary.batches.insert(0, vec![]);
    for r in [no_steps, empty_batch, empty_canary] {
        let fake = Arc::new(Fake::default());
        let run = go(&fake, r, None).await;
        assert_eq!(run.report.ending, Ending::Failed);
        assert_eq!(
            outcomes(&run.report),
            vec![("a", "not started"), ("b", "not started")]
        );
        assert!(fake.seen.lock().unwrap().is_empty());
        assert!(matches!(
            run.progress.last(),
            Some(Progress::Finished {
                ok: false,
                ending: Ending::Failed
            })
        ));
    }
}

fn position(progress: &[Progress], want: &Progress) -> usize {
    progress
        .iter()
        .position(|p| p == want)
        .unwrap_or_else(|| panic!("no {want:?} in {progress:#?}"))
}

fn host_state(name: &str, state: HostState) -> Progress {
    Progress::Host {
        id: name.into(),
        name: name.into(),
        state,
    }
}

#[tokio::test(start_paused = true)]
async fn each_host_is_reported_ended_as_soon_as_it_ends() {
    let fake = Arc::new(Fake::default());
    fake.fail("c", "c2");
    let run = go(&fake, reviewed(&["a", "b", "c", "d"]), None).await;
    let p = &run.progress;
    // The canary is reported done before the wait.
    let a_done = position(p, &host_state("a", HostState::Ended(HostOutcome::Done)));
    assert!(a_done < position(p, &Progress::Waiting { secs: 30 }));
    // c, rolled back by itself, before its batch's other host is.
    let c_ended = position(
        p,
        &host_state("c", HostState::Ended(run.report.hosts[2].outcome.clone())),
    );
    let b_rolling = position(p, &host_state("b", HostState::RollingBack));
    assert!(c_ended < b_rolling, "{p:#?}");
    // b, as soon as its batch rollback ends: before the end-of-plan sweep.
    let b_ended = position(
        p,
        &host_state("b", HostState::Ended(run.report.hosts[1].outcome.clone())),
    );
    let d_ended = position(
        p,
        &host_state("d", HostState::Ended(HostOutcome::NotStarted)),
    );
    assert!(b_rolling < b_ended && b_ended < d_ended, "{p:#?}");
    // Every host still gets its final state at the end.
    for h in &run.report.hosts {
        let last = p
            .iter()
            .rev()
            .find_map(|e| match e {
                Progress::Host { id, state, .. } if *id == h.id => Some(state.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(last, HostState::Ended(h.outcome.clone()));
    }
}

#[tokio::test(start_paused = true)]
async fn stop_while_the_failed_batch_rolls_back_interrupts_it() {
    let fake = Arc::new(Fake::default());
    fake.fail("c", "c2");
    // b is rolled back with its batch; its first rollback hangs.
    fake.hang("b", "r2");
    let run = go(
        &fake,
        reviewed(&["a", "b", "c", "d"]),
        Some(Duration::from_secs(100)),
    )
    .await;
    assert_eq!(run.report.ending, Ending::Stopped);
    assert_eq!(
        outcomes(&run.report),
        vec![
            ("a", "done"),
            ("b", "interrupted (state unknown)"),
            ("c", "rolled back"),
            ("d", "not started")
        ]
    );
    assert_eq!(fake.seen("b"), ["s1", "c1", "s2", "c2", "v", "r2"]);
    assert!(fake.seen("d").is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_runner_that_panics_interrupts_that_host_and_fails_its_batch() {
    struct Panicky(Arc<Fake>);
    impl Runner for Panicky {
        fn run(
            &self,
            host: String,
            command: String,
            kind: CommandKind,
        ) -> BoxFuture<Result<Ran, String>> {
            if host == "c" && command == "s2" {
                panic!("runner bug");
            }
            self.0.run(host, command, kind)
        }
        fn may_change(&self, hosts: Vec<String>) -> BoxFuture<Result<(), String>> {
            self.0.may_change(hosts)
        }
    }
    let fake = Arc::new(Fake::default());
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_s, stop) = watch::channel(0u64);
    let (_w, wind) = watch::channel(false);
    let report = run(
        reviewed(&["a", "b", "c", "d"]),
        Arc::new(Panicky(fake.clone())),
        tx,
        stop,
        wind,
    )
    .await;
    assert_eq!(report.ending, Ending::Failed);
    assert_eq!(
        outcomes(&report),
        vec![
            ("a", "done"),
            ("b", "rolled back"),
            ("c", "interrupted (state unknown)"),
            ("d", "not started")
        ]
    );
    assert_eq!(fake.seen("b"), ["s1", "c1", "s2", "c2", "v", "r2", "r1"]);
    assert_eq!(fake.seen("c"), ["s1", "c1"]);
    assert!(fake.seen("d").is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failed_canary_recheck_whose_rollback_fails_is_loud() {
    struct Flaky(Arc<Fake>, Arc<Mutex<u32>>);
    impl Runner for Flaky {
        fn run(
            &self,
            host: String,
            command: String,
            kind: CommandKind,
        ) -> BoxFuture<Result<Ran, String>> {
            if command == "v" {
                let mut n = self.1.lock().unwrap();
                *n += 1;
                if *n == 2 {
                    self.0.fail(&host, "v");
                }
            }
            self.0.run(host, command, kind)
        }
        fn may_change(&self, hosts: Vec<String>) -> BoxFuture<Result<(), String>> {
            self.0.may_change(hosts)
        }
    }
    let fake = Arc::new(Fake::default());
    fake.fail("a", "r2");
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_s, stop) = watch::channel(0u64);
    let (_w, wind) = watch::channel(false);
    let report = run(
        reviewed(&["a", "b"]),
        Arc::new(Flaky(fake.clone(), Arc::default())),
        tx,
        stop,
        wind,
    )
    .await;
    assert_eq!(report.ending, Ending::Failed);
    assert_eq!(
        outcomes(&report),
        vec![("a", "rollback failed"), ("b", "not started")]
    );
    assert_eq!(fake.seen("a"), ["s1", "c1", "s2", "c2", "v", "v", "r2"]);
    let text = report.text();
    assert!(
        text.starts_with("ROLLBACK FAILED on a: after the 30 s wait"),
        "{text}"
    );
    assert!(fake.seen("b").is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_level_changed_before_a_batch_stops_the_plan_there() {
    let fake = Arc::new(Fake::default());
    // c turns read-only while the canary runs: its batch never starts.
    fake.forbid("c");
    let run = go(&fake, reviewed(&["a", "b", "c", "d", "e"]), None).await;
    assert_eq!(run.report.ending, Ending::SettingsChanged { batch: 1 });
    assert_eq!(
        outcomes(&run.report),
        vec![
            ("a", "done"),
            ("b", "not started"),
            ("c", "not started"),
            ("d", "not started"),
            ("e", "not started")
        ]
    );
    assert!(fake.seen("b").is_empty() && fake.seen("c").is_empty());
    // The canary's batch isn't asked about: it was just reviewed.
    assert_eq!(
        *fake.asked.lock().unwrap(),
        vec![vec!["b".to_owned(), "c".to_owned()]]
    );
    assert!(!run.progress.contains(&Progress::Batch { index: 1 }));
    assert_eq!(
        run.progress.last(),
        Some(&Progress::Finished {
            ok: false,
            ending: Ending::SettingsChanged { batch: 1 }
        })
    );
    let text = run.report.text();
    assert!(
        text.starts_with(
            "Plan “t”: stopped before batch 1 because a host's level changed in Settings; \
             earlier batches stay changed."
        ),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn every_later_batch_is_checked_before_it_starts() {
    let fake = Arc::new(Fake::default());
    fake.forbid("d");
    let run = go(&fake, reviewed(&["a", "b", "c", "d", "e"]), None).await;
    assert_eq!(run.report.ending, Ending::SettingsChanged { batch: 2 });
    assert_eq!(
        outcomes(&run.report),
        vec![
            ("a", "done"),
            ("b", "done"),
            ("c", "done"),
            ("d", "not started"),
            ("e", "not started")
        ]
    );
    assert_eq!(fake.asked.lock().unwrap().len(), 2);
}
