use termon_storage::{AuditKind, AuditOutcome, Database, JobKind, JobStatus, NewAudit, NewJob};

fn job(title: &str) -> NewJob {
    NewJob {
        title: title.into(),
        scope: "tag:web".into(),
        kind: JobKind::Chat,
    }
}

fn audit(host: &str, command: &str) -> NewAudit {
    NewAudit {
        host_id: Some(format!("id-{host}")),
        host_name: Some(host.into()),
        kind: AuditKind::Run,
        command: command.into(),
        exit_status: Some(0),
        output_head: Some("ok".into()),
        outcome: AuditOutcome::Ok,
    }
}

#[tokio::test]
async fn a_job_keeps_its_audit_in_order_and_ends() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let id = fleet.start_job(&job("Disk check")).await.unwrap();
    fleet.add_audit(id, &audit("web-1", "df -h")).await.unwrap();
    fleet.add_audit(id, &audit("web-2", "df -h")).await.unwrap();
    fleet.set_title(id, "Disk full on web-2").await.unwrap();
    fleet.save_report(id, "# Report\nAll good").await.unwrap();
    fleet.end_job(id).await.unwrap();

    let jobs = fleet.jobs(50).await.unwrap();
    assert_eq!(jobs.len(), 1);
    let j = &jobs[0];
    assert_eq!(
        (j.title.as_str(), j.status, j.audit_count),
        ("Disk full on web-2", JobStatus::Ended, 2)
    );
    assert!(j.ended_at.is_some() && j.has_report);
    let rows = fleet.audit(id).await.unwrap();
    let hosts: Vec<_> = rows
        .iter()
        .map(|r| r.host_name.as_deref().unwrap())
        .collect();
    assert_eq!(hosts, ["web-1", "web-2"]);
    assert_eq!(
        fleet.job(id).await.unwrap().report_md.as_deref(),
        Some("# Report\nAll good")
    );
}

#[tokio::test]
async fn running_jobs_are_interrupted_at_the_next_start() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let running = fleet.start_job(&job("a")).await.unwrap();
    fleet
        .add_audit(running, &audit("web-1", "df -h"))
        .await
        .unwrap();
    let reported = fleet.start_job(&job("r")).await.unwrap();
    fleet.save_report(reported, "Partial.").await.unwrap();
    let ended = fleet.start_job(&job("b")).await.unwrap();
    fleet.end_job(ended).await.unwrap();
    assert_eq!(fleet.interrupt_running().await.unwrap(), 2);
    for id in [running, reported] {
        assert_eq!(fleet.job(id).await.unwrap().status, JobStatus::Interrupted);
    }
    assert_eq!(fleet.job(ended).await.unwrap().status, JobStatus::Ended);
}

#[tokio::test]
async fn empty_running_jobs_are_deleted_at_the_next_start() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    // A thread that never used a fleet tool, cut short by a quit.
    let empty = fleet.start_job(&job("empty")).await.unwrap();
    let kept = fleet.start_job(&job("kept")).await.unwrap();
    fleet
        .add_audit(kept, &audit("web-1", "uptime"))
        .await
        .unwrap();
    // An empty job that ended is left alone: only running ones go.
    let ended = fleet.start_job(&job("ended")).await.unwrap();
    fleet.end_job(ended).await.unwrap();

    assert_eq!(fleet.interrupt_running().await.unwrap(), 1, "marked");
    assert!(fleet.job(empty).await.is_err(), "deleted");
    assert_eq!(
        fleet.job(kept).await.unwrap().status,
        JobStatus::Interrupted
    );
    assert_eq!(fleet.job(ended).await.unwrap().status, JobStatus::Ended);
    let left: Vec<_> = fleet
        .jobs(50)
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.title)
        .collect();
    assert_eq!(left, ["ended", "kept"]);
}

#[tokio::test]
async fn long_text_is_cut_to_fit_and_old_jobs_go() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let id = fleet
        .start_job(&NewJob {
            title: "t".repeat(500),
            ..job("x")
        })
        .await
        .unwrap();
    let mut long = audit("h", &"x".repeat(10_000));
    long.output_head = Some("é".repeat(5_000));
    fleet.add_audit(id, &long).await.unwrap();
    let row = &fleet.audit(id).await.unwrap()[0];
    assert!(row.command.len() <= 4096 && row.output_head.as_ref().unwrap().len() <= 4096);
    assert!(fleet.job(id).await.unwrap().title.chars().count() <= 200);

    fleet.end_job(id).await.unwrap();
    for i in 0..5 {
        let j = fleet.start_job(&job(&format!("j{i}"))).await.unwrap();
        fleet.end_job(j).await.unwrap();
    }
    assert_eq!(fleet.trim(3).await.unwrap(), 3);
    assert_eq!(fleet.jobs(50).await.unwrap().len(), 3);
    assert!(
        fleet.audit(id).await.unwrap().is_empty(),
        "its audit went with it"
    );
}

#[tokio::test]
async fn clearing_keeps_running_jobs() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let running = fleet.start_job(&job("a")).await.unwrap();
    let ended = fleet.start_job(&job("b")).await.unwrap();
    fleet.end_job(ended).await.unwrap();
    assert_eq!(fleet.clear_ended().await.unwrap(), 1);
    let left: Vec<_> = fleet
        .jobs(50)
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(left, [running]);
    // Nor deleted one by one while it runs.
    assert!(fleet.delete_job(running).await.is_err());
    assert_eq!(fleet.jobs(50).await.unwrap().len(), 1);
    fleet.end_job(running).await.unwrap();
    fleet.delete_job(running).await.unwrap();
    assert!(fleet.jobs(50).await.unwrap().is_empty());
}

#[tokio::test]
async fn control_characters_never_make_an_empty_title() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let id = fleet
        .start_job(&NewJob {
            title: "\0\0".into(),
            scope: "\u{7}".into(),
            kind: JobKind::Chat,
        })
        .await
        .unwrap();
    let job = fleet.job(id).await.unwrap();
    assert_eq!(
        (job.title.as_str(), job.scope.as_str()),
        ("Fleet thread", "all")
    );
    fleet.set_title(id, "Disk\0 check\u{1b}").await.unwrap();
    assert_eq!(fleet.job(id).await.unwrap().title, "Disk check");
    fleet.set_title(id, "\0").await.unwrap();
    assert_eq!(fleet.job(id).await.unwrap().title, "Fleet thread");
    let mut nul = audit("\0", "uptime");
    nul.host_name = Some("\0".into());
    fleet.add_audit(id, &nul).await.unwrap();
    assert_eq!(
        fleet.audit(id).await.unwrap()[0].host_name.as_deref(),
        Some("?")
    );
}

#[tokio::test]
async fn an_empty_job_is_discarded_but_not_one_with_audit_or_a_report() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let empty = fleet.start_job(&job("a")).await.unwrap();
    let audited = fleet.start_job(&job("b")).await.unwrap();
    fleet
        .add_audit(audited, &audit("web-1", "df -h"))
        .await
        .unwrap();
    let reported = fleet.start_job(&job("c")).await.unwrap();
    fleet.save_report(reported, "All fine.").await.unwrap();
    for id in [empty, audited, reported] {
        fleet.finish_job(id).await.unwrap();
    }
    assert!(fleet.job(empty).await.is_err(), "the empty job went");
    for id in [audited, reported] {
        assert_eq!(fleet.job(id).await.unwrap().status, JobStatus::Ended);
    }
}

#[tokio::test]
async fn a_job_remembers_bypass_once_on() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let id = fleet.start_job(&job("Restart")).await.unwrap();
    assert!(!fleet.job(id).await.unwrap().bypass, "off by default");
    fleet.mark_bypass(id).await.unwrap();
    assert!(fleet.job(id).await.unwrap().bypass);
    assert!(fleet.jobs(10).await.unwrap()[0].bypass, "listed too");
}
