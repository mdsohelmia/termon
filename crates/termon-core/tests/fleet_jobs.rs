//! Fleet jobs: every fleet thread is a stored job with the audit of what
//! its tools did, ended when the thread goes and marked interrupted when
//! Termon quit first.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_lite::future::block_on;
use termon_agent::{
    AgentEvent, FleetBackend, FleetRecord, RecordKind, RecordOutcome, Target, testing,
};
use termon_core::{
    AppCore, AuditKind, AuditOutcome, AuditRow, Job, JobId, JobKind, JobStatus, MAX_JOBS,
    PasswordChange, PtySize, Secret, SessionEvent, job_markdown,
};
use termon_hosts::{AuthMethod, HostDraft, HostId};
use termon_platform::AppPaths;
use termon_settings::{AgentSettings, HostAccess};
use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

fn add_host(core: &AppCore, name: &str, port: u16) -> HostId {
    let draft = HostDraft {
        name: name.into(),
        hostname: "127.0.0.1".into(),
        port: port.to_string(),
        username: USER.into(),
        auth_method: AuthMethod::Password,
        ..HostDraft::default()
    };
    block_on(
        core.hosts()
            .create(draft, PasswordChange::Set(Secret::new(PASSWORD))),
    )
    .unwrap()
    .id
}

/// Trusts the server's key as a terminal tab would after the user said yes.
fn trust(core: &AppCore, rt: &tokio::runtime::Runtime, host: HostId) {
    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    rt.block_on(async {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), session.events.recv())
                .await
                .expect("no session event in time")
                .expect("the session ended");
            match event {
                SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
                SessionEvent::Connected { .. } => return,
                SessionEvent::Failed(failure) => panic!("{failure:?}"),
                _ => {}
            }
        }
    });
}

/// Polls `check` for up to five seconds.
fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(5), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn job(core: &AppCore, id: JobId) -> (Job, Vec<AuditRow>) {
    block_on(core.fleet_jobs().load(id)).unwrap()
}

#[test]
fn a_fleet_thread_is_a_job_with_its_audit() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let web = add_host(&core, "web-01", server.port);
    let db = add_host(&core, "db-01", server.port);
    trust(&core, &rt, web);
    let mut settings = AgentSettings::default();
    settings
        .hosts
        .insert(web.to_string(), HostAccess::Autonomous);
    settings
        .hosts
        .insert(db.to_string(), HostAccess::Autonomous);

    let agent = core.agent();
    agent.connect_with(|| termon_agent::AgentClient::connect(testing::scripted_agent().0));
    let servers = agent.fleet_servers(
        termon_core::fleet_rules(&settings),
        Target::All,
        JobKind::Chat,
    );
    let id = block_on(servers.job_id()).expect("the job started");
    let (started, audit) = job(&core, id);
    assert_eq!(started.status, JobStatus::Running);
    assert_eq!(started.kind, JobKind::Chat);
    assert_eq!(started.scope, "all");
    assert!(audit.is_empty());

    let (approver, _asks) = termon_agent::approvals();
    let mut session = rt
        .block_on(agent.open_fleet_session(
            termon_agent::AgentConfig::npx(termon_agent::Provider::Claude).unwrap(),
            Arc::new(servers.clone()),
            termon_agent::FleetStop::new(),
            "all".into(),
            approver,
        ))
        .unwrap();
    // Read-only, so it runs on several hosts at once without asking.
    assert!(session.control.prompt("fleet all cat /etc/os-release"));
    rt.block_on(async {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), session.events.recv())
                .await
                .expect("no event in time")
                .expect("the session ended");
            if let AgentEvent::TurnEnded(_) = event {
                return;
            }
        }
    });

    eventually("one run row per host", || job(&core, id).1.len() == 2);
    let (_, audit) = job(&core, id);
    let mut hosts: Vec<_> = audit
        .iter()
        .map(|row| row.host_name.clone().unwrap())
        .collect();
    hosts.sort();
    assert_eq!(hosts, ["db-01", "web-01"]);
    for row in &audit {
        assert_eq!(row.kind, AuditKind::Run);
        assert_eq!(row.command, "cat /etc/os-release");
        assert_eq!(row.outcome, AuditOutcome::Ok);
        assert_eq!(row.exit_status, Some(0));
        assert!(
            row.output_head.as_deref().unwrap_or("").contains("Ubuntu"),
            "{row:?}"
        );
    }

    // The thread ends: every clone of the backend goes, and the job ends.
    drop(session);
    drop(servers);
    eventually("the job ended", || {
        job(&core, id).0.status == JobStatus::Ended
    });
    assert!(job(&core, id).0.ended_at.is_some());
    drop(rt);
}

fn record(i: usize) -> FleetRecord {
    FleetRecord {
        host: Some((format!("id-{i}"), format!("host-{i}"))),
        kind: RecordKind::Run,
        command: format!("echo {i}"),
        exit_status: Some(0),
        output: Some(format!("{i}\n")),
        outcome: RecordOutcome::Ok,
    }
}

#[test]
fn records_are_written_in_order() {
    let core = AppCore::start_in_memory().unwrap();
    let servers = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Health);
    for i in 0..50 {
        servers.record(record(i));
    }
    let id = block_on(servers.job_id()).unwrap();
    eventually("all 50 rows", || job(&core, id).1.len() == 50);
    let (started, audit) = job(&core, id);
    assert_eq!(started.kind, JobKind::Health);
    let commands: Vec<_> = audit.iter().map(|row| row.command.clone()).collect();
    let expected: Vec<_> = (0..50).map(|i| format!("echo {i}")).collect();
    assert_eq!(commands, expected);
    assert_eq!(audit[7].host_id.as_deref(), Some("id-7"));
    assert_eq!(audit[7].host_name.as_deref(), Some("host-7"));
    assert_eq!(audit[7].output_head.as_deref(), Some("7\n"));
}

#[test]
fn jobs_left_running_are_interrupted_when_termon_starts() {
    let dir = std::env::temp_dir().join(format!("termon-core-fleet-jobs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let core = AppCore::start_with_memory_secrets(AppPaths::at(dir.clone())).unwrap();
    let servers = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Chat);
    let id = block_on(servers.job_id()).unwrap();
    servers.record(record(1));
    eventually("the row is stored", || job(&core, id).1.len() == 1);
    // Termon quits without the thread ending (as in a crash): the job is
    // never ended.
    std::mem::forget(servers);
    drop(core);

    let core = AppCore::start_with_memory_secrets(AppPaths::at(dir.clone())).unwrap();
    let (job, audit) = job(&core, id);
    assert_eq!(job.status, JobStatus::Interrupted);
    assert!(job.ended_at.is_some());
    assert_eq!(audit.len(), 1, "the audit is kept");
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

fn at(seconds: i64) -> time::OffsetDateTime {
    time::OffsetDateTime::from_unix_timestamp(seconds).unwrap()
}

#[test]
fn markdown_has_the_report_and_the_audit() {
    let job = Job {
        id: JobId(uuid::Uuid::nil()),
        title: "Restart nginx on web".into(),
        scope: "tag:web".into(),
        kind: JobKind::Chat,
        status: JobStatus::Ended,
        started_at: at(1_800_000_000),
        ended_at: Some(at(1_800_000_600)),
        has_report: true,
        audit_count: 2,
        report_md: Some("## Summary\n\nnginx restarted.".into()),
        bypass: false,
    };
    let rows = vec![
        AuditRow {
            at: at(1_800_000_010),
            host_id: Some("1".into()),
            host_name: Some("web-01".into()),
            kind: AuditKind::Run,
            command: "ps aux | grep nginx\nuptime".into(),
            exit_status: Some(0),
            output_head: Some("...".into()),
            outcome: AuditOutcome::Ok,
        },
        AuditRow {
            at: at(1_800_000_020),
            host_id: None,
            host_name: None,
            kind: AuditKind::Plan,
            command: "Restart nginx".into(),
            exit_status: None,
            output_head: None,
            outcome: AuditOutcome::Refused,
        },
    ];
    let md = job_markdown(&job, &rows);
    assert!(md.starts_with("# Restart nginx on web\n"), "{md}");
    assert!(md.contains("Scope: tag:web"), "{md}");
    assert!(md.contains("Started: 2027-01-15"), "{md}");
    let report = md.find("nginx restarted.").expect("the report");
    let audit = md.find("## Audit").expect("the audit");
    assert!(report < audit, "{md}");
    assert!(
        md.contains("| Time | Host | Kind | Command | Exit | Outcome |"),
        "{md}"
    );
    let table: Vec<&str> = md[audit..]
        .lines()
        .filter(|line| line.starts_with('|'))
        .collect();
    assert_eq!(table.len(), 4, "header, rule, two rows: {md}");
    assert!(table[2].contains("web-01"), "{md}");
    assert!(table[2].contains(r"ps aux \| grep nginx"), "{md}");
    assert!(!table[2].contains('\n'));
    assert!(
        table[2].contains("uptime"),
        "the second line stays in the cell"
    );
    assert!(
        table[2].contains("| 0 |") && table[2].contains("ok"),
        "{md}"
    );
    assert!(
        table[3].contains("plan") && table[3].contains("refused"),
        "{md}"
    );

    let empty = job_markdown(
        &Job {
            report_md: None,
            has_report: false,
            ..job
        },
        &[],
    );
    assert!(empty.contains("## Audit"), "{empty}");
}

#[test]
fn old_jobs_are_trimmed_when_a_job_starts() {
    let core = AppCore::start_in_memory().unwrap();
    let agent = core.agent();
    let mut first = None;
    for i in 0..MAX_JOBS as usize + 1 {
        let servers = agent.fleet_servers(Default::default(), Target::All, JobKind::Chat);
        // Empty jobs aren't kept: each one records something.
        servers.record(record(i));
        let id = block_on(servers.job_id()).unwrap();
        first.get_or_insert(id);
    }
    let jobs = core.fleet_jobs();
    eventually("every job ended", || {
        block_on(jobs.list())
            .unwrap()
            .iter()
            .all(|job| job.status == JobStatus::Ended)
    });

    let servers = agent.fleet_servers(Default::default(), Target::All, JobKind::Chat);
    let id = block_on(servers.job_id()).unwrap();
    let listed = block_on(jobs.list()).unwrap();
    assert_eq!(listed.len(), MAX_JOBS as usize, "{}", listed.len());
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].status, JobStatus::Running);
    assert!(listed.iter().all(|job| job.id != first.unwrap()));
    assert!(block_on(jobs.load(first.unwrap())).is_err());
}

#[test]
fn the_service_saves_reports_titles_and_clears_ended_jobs() {
    let core = AppCore::start_in_memory().unwrap();
    let jobs = core.fleet_jobs();
    let servers =
        core.agent()
            .fleet_servers(Default::default(), Target::Tag("web".into()), JobKind::Chat);
    let id = block_on(servers.job_id()).unwrap();
    assert_eq!(job(&core, id).0.scope, "tag:web");
    assert_eq!(job(&core, id).0.title, "Fleet thread");

    block_on(jobs.set_title(id, "Disk check")).unwrap();
    block_on(jobs.save_report(id, "## Summary\n\nAll fine.")).unwrap();
    let (saved, _) = job(&core, id);
    assert_eq!(saved.title, "Disk check");
    assert_eq!(saved.report_md.as_deref(), Some("## Summary\n\nAll fine."));
    let md = block_on(jobs.markdown(id)).unwrap();
    assert!(md.starts_with("# Disk check"), "{md}");
    assert!(md.contains("All fine."), "{md}");

    // A running job isn't cleared; once ended, it is.
    block_on(jobs.clear_ended()).unwrap();
    assert_eq!(block_on(jobs.list()).unwrap().len(), 1);
    drop(servers);
    eventually("the job ended", || {
        job(&core, id).0.status == JobStatus::Ended
    });
    block_on(jobs.clear_ended()).unwrap();
    assert!(block_on(jobs.list()).unwrap().is_empty());

    let other = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Chat);
    other.record(record(1));
    let other_id = block_on(other.job_id()).unwrap();
    // A running job can't be deleted; once ended, it can.
    assert!(block_on(jobs.delete(other_id)).is_err());
    assert_eq!(block_on(jobs.list()).unwrap().len(), 1);
    drop(other);
    eventually("the other job ended", || {
        job(&core, other_id).0.status == JobStatus::Ended
    });
    block_on(jobs.delete(other_id)).unwrap();
    assert!(block_on(jobs.list()).unwrap().is_empty());
}

#[test]
fn a_thread_that_did_nothing_leaves_no_job() {
    let core = AppCore::start_in_memory().unwrap();
    let jobs = core.fleet_jobs();
    let servers = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Chat);
    // Its id is there while it runs, for the UI.
    let id = block_on(servers.job_id()).expect("the job started");
    assert_eq!(job(&core, id).0.status, JobStatus::Running);
    drop(servers);
    eventually("the empty job went", || {
        block_on(jobs.list()).unwrap().is_empty()
    });
    assert!(block_on(jobs.load(id)).is_err());
}

#[test]
fn markdown_cells_survive_backticks_html_and_pipes() {
    let job = Job {
        id: JobId(uuid::Uuid::nil()),
        title: "t".into(),
        scope: "all".into(),
        kind: JobKind::Chat,
        status: JobStatus::Ended,
        started_at: at(1_800_000_000),
        ended_at: None,
        has_report: false,
        audit_count: 1,
        report_md: None,
        bypass: false,
    };
    let row = AuditRow {
        at: at(1_800_000_010),
        host_id: Some("1".into()),
        host_name: Some("<b>web</b> & | co".into()),
        kind: AuditKind::Run,
        command: "echo `id` ``x`` | grep <script>\nuptime".into(),
        exit_status: Some(0),
        output_head: None,
        outcome: AuditOutcome::Ok,
    };
    let md = job_markdown(&job, &[row]);
    let line = md
        .lines()
        .filter(|line| line.starts_with('|'))
        .nth(2)
        .expect("the row");
    // The host: HTML escaped, the pipe escaped.
    assert!(
        line.contains("| &lt;b&gt;web&lt;/b&gt; &amp; \\| co |"),
        "{line}"
    );
    // The command: one code span fenced longer than any backtick run
    // inside (code spans are literal, so no HTML escaping there), pipes
    // escaped for the table, the line break a space.
    assert!(
        line.contains("| ```echo `id` ``x`` \\| grep <script> uptime``` |"),
        "{line}"
    );
    assert_eq!(md.lines().filter(|l| l.starts_with('|')).count(), 3, "{md}");
}

#[test]
fn a_report_saved_as_the_thread_ends_is_kept() {
    let core = AppCore::start_in_memory().unwrap();
    let jobs = core.fleet_jobs();
    for _ in 0..20 {
        // A thread that ran nothing: its job is empty until the report.
        let servers = core
            .agent()
            .fleet_servers(Default::default(), Target::All, JobKind::Chat);
        let id = block_on(servers.job_id()).unwrap();
        // The report is saved, then the thread ends at once: the job's
        // writer saves it before it finishes the job.
        let saved = servers.save_report("## Summary\nAll good.");
        drop(servers);
        block_on(saved).unwrap();
        eventually("the job ended", || {
            block_on(jobs.load(id)).is_ok_and(|(job, _)| job.status == JobStatus::Ended)
        });
        assert_eq!(
            job(&core, id).0.report_md.as_deref(),
            Some("## Summary\nAll good.")
        );
    }
}

#[test]
fn turning_bypass_on_marks_the_job_for_good() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let servers = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Chat);
    let id = rt.block_on(servers.job_id()).expect("job stored");
    let job = |core: &AppCore| rt.block_on(core.fleet_jobs().load(id)).unwrap().0;
    assert!(!job(&core).bypass);
    servers.set_bypass(true);
    servers.set_bypass(false);
    eventually("bypass recorded", || job(&core).bypass);
    let md = rt.block_on(core.fleet_jobs().markdown(id)).unwrap();
    assert!(
        md.contains("Bypass permissions was on in this thread."),
        "{md}"
    );
}
