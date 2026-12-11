use termon_hosts::{AuthMethod, HostDraft, HostGroup};
use termon_snippets::SnippetDraft;
use termon_storage::{Database, StorageError};

#[tokio::test]
async fn snippets_round_trip_and_lose_deleted_hosts() {
    let db = Database::open_in_memory().await.unwrap();
    let hosts = db.hosts();
    let host = hosts
        .create_host(
            &HostDraft {
                hostname: "web".into(),
                auth_method: AuthMethod::Agent,
                ..HostDraft::default()
            }
            .validate()
            .unwrap(),
        )
        .await
        .unwrap();
    let group = hosts
        .create_group(&HostGroup::validate_name("prod").unwrap())
        .await
        .unwrap();

    let repo = db.snippets();
    let input = SnippetDraft {
        name: "Tail".into(),
        body: "tail -f {{path}}\nls".into(),
        tags: "logs, ops".into(),
        run_immediately: true,
        hosts: vec![host.id],
        groups: vec![group.id],
    }
    .validate()
    .unwrap();
    let id = repo.create(&input).await.unwrap();
    let saved = repo.list().await.unwrap();
    assert_eq!(saved.len(), 1);
    let s = &saved[0];
    assert_eq!(
        (s.id, s.name.as_str(), s.body.as_str(), s.run_immediately),
        (id, "Tail", "tail -f {{path}}\nls", true)
    );
    assert_eq!(s.tags, ["logs", "ops"]);
    assert_eq!(
        (s.hosts.clone(), s.groups.clone()),
        (vec![host.id], vec![group.id])
    );

    // Editing replaces everything, including where it applies.
    let mut global = input.clone();
    global.hosts.clear();
    global.tags = vec!["x".into()];
    repo.update(id, &global).await.unwrap();
    let s = repo.list().await.unwrap().remove(0);
    assert_eq!(
        (s.tags, s.hosts, s.groups.len()),
        (vec!["x".to_owned()], vec![], 1)
    );

    // Deleting the group leaves the snippet, now for every host.
    hosts.delete_group(group.id).await.unwrap();
    assert!(repo.list().await.unwrap()[0].is_global());

    repo.delete(id).await.unwrap();
    assert!(repo.list().await.unwrap().is_empty());
    assert!(matches!(
        repo.delete(id).await,
        Err(StorageError::NotFound(_))
    ));
    assert!(matches!(
        repo.update(id, &input).await,
        Err(StorageError::NotFound(_))
    ));
}
