use termon_hosts::{AuthMethod, HostDraft};
use termon_storage::{Database, HISTORY_PER_HOST};

#[tokio::test]
async fn history_counts_uses_trims_per_host_and_goes_with_its_host() {
    let db = Database::open_in_memory().await.unwrap();
    let draft = |name: &str| {
        HostDraft {
            hostname: name.into(),
            auth_method: AuthMethod::Agent,
            ..HostDraft::default()
        }
        .validate()
        .unwrap()
    };
    let a = db.hosts().create_host(&draft("a")).await.unwrap().id;
    let b = db.hosts().create_host(&draft("b")).await.unwrap().id;
    let history = db.history();

    history.record(a, "uptime").await.unwrap();
    history.record(a, "uptime").await.unwrap();
    history.record(b, "df -h").await.unwrap();
    let recent = history.recent(10).await.unwrap();
    assert_eq!(recent.len(), 2);
    let uptime = recent.iter().find(|r| r.command == "uptime").unwrap();
    assert_eq!((uptime.host, uptime.uses), (a, 2));

    // Each host keeps at most HISTORY_PER_HOST commands.
    for i in 0..HISTORY_PER_HOST + 5 {
        history.record(a, &format!("echo {i}")).await.unwrap();
    }
    let on_a = history
        .recent(10_000)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.host == a)
        .count();
    assert_eq!(on_a as i64, HISTORY_PER_HOST);

    // Deleting a host deletes its history; clearing deletes the rest.
    db.hosts().delete_host(a).await.unwrap();
    let recent = history.recent(10_000).await.unwrap();
    assert!(recent.iter().all(|r| r.host == b));
    assert_eq!(history.clear().await.unwrap(), 1);
    assert!(history.recent(10).await.unwrap().is_empty());
}
