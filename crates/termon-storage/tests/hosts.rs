use termon_hosts::{AuthMethod, HostDraft, HostGroup, ValidatedHost};
use termon_settings::{Settings, ThemePreference};
use termon_storage::{Database, StorageError};

fn validated(hostname: &str, tags: &str) -> ValidatedHost {
    draft(hostname, tags).validate().expect("valid draft")
}

fn draft(hostname: &str, tags: &str) -> HostDraft {
    HostDraft {
        hostname: hostname.into(),
        username: "deploy".into(),
        port: "2222".into(),
        auth_method: AuthMethod::Agent,
        tags: tags.into(),
        notes: "primary".into(),
        ..HostDraft::default()
    }
}

#[tokio::test]
async fn host_crud_round_trip() {
    let db = Database::open_in_memory().await.unwrap();
    let repo = db.hosts();

    let created = repo
        .create_host(&validated("a.example.com", "prod, web"))
        .await
        .unwrap();
    assert_eq!(created.name, "a.example.com");
    assert_eq!(created.port, 2222);
    assert_eq!(created.auth_method, AuthMethod::Agent);
    assert_eq!(created.tags, vec!["prod", "web"]);

    let listed = repo.list_hosts().await.unwrap();
    assert_eq!(listed, vec![created.clone()]);

    let changed = HostDraft {
        name: "Renamed".into(),
        ..draft("b.example.com", "web, db")
    };
    let updated = repo
        .update_host(created.id, &changed.validate().unwrap())
        .await
        .unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.name, "Renamed");
    assert_eq!(updated.tags, vec!["web", "db"]);
    assert_eq!(updated.created_at, created.created_at);

    repo.set_favorite(created.id, true).await.unwrap();
    assert!(repo.get_host(created.id).await.unwrap().favorite);

    repo.delete_host(created.id).await.unwrap();
    assert!(repo.list_hosts().await.unwrap().is_empty());
    assert!(matches!(
        repo.delete_host(created.id).await,
        Err(StorageError::NotFound("host"))
    ));
}

#[tokio::test]
async fn duplicate_copies_fields_and_tags_but_not_favorite() {
    let db = Database::open_in_memory().await.unwrap();
    let repo = db.hosts();
    let input = HostDraft {
        favorite: true,
        ..draft("a.example.com", "prod")
    };
    let source = repo.create_host(&input.validate().unwrap()).await.unwrap();

    let copy = repo.duplicate_host(source.id).await.unwrap();
    assert_ne!(copy.id, source.id);
    assert_eq!(copy.name, "a.example.com copy");
    assert_eq!(copy.hostname, source.hostname);
    assert_eq!(copy.tags, source.tags);
    assert!(!copy.favorite);
    assert_eq!(repo.list_hosts().await.unwrap().len(), 2);
}

#[tokio::test]
async fn tags_are_shared_case_insensitively_and_orphans_removed() {
    let db = Database::open_in_memory().await.unwrap();
    let repo = db.hosts();
    let a = repo.create_host(&validated("a", "Prod")).await.unwrap();
    let b = repo.create_host(&validated("b", "prod")).await.unwrap();
    // The first spelling wins: tags are one shared vocabulary.
    assert_eq!(repo.get_host(b.id).await.unwrap().tags, vec!["Prod"]);

    repo.update_host(a.id, &validated("a", "")).await.unwrap();
    repo.delete_host(b.id).await.unwrap();
    let c = repo.create_host(&validated("c", "prod")).await.unwrap();
    // The orphaned "Prod" tag was deleted, so the new spelling is kept.
    assert_eq!(c.tags, vec!["prod"]);
}

#[tokio::test]
async fn groups_reject_duplicates_and_deleting_ungroups_hosts() {
    let db = Database::open_in_memory().await.unwrap();
    let repo = db.hosts();
    let name = HostGroup::validate_name("  Customers ").unwrap();
    let group = repo.create_group(&name).await.unwrap();
    assert!(matches!(
        repo.create_group("customers").await,
        Err(StorageError::DuplicateGroup(_))
    ));

    let input = HostDraft {
        group_id: Some(group.id),
        ..draft("a", "")
    };
    let host = repo.create_host(&input.validate().unwrap()).await.unwrap();
    assert_eq!(host.group_id, Some(group.id));

    repo.delete_group(group.id).await.unwrap();
    assert_eq!(repo.get_host(host.id).await.unwrap().group_id, None);
    assert!(repo.list_groups().await.unwrap().is_empty());
}

#[tokio::test]
async fn settings_default_then_persist() {
    let db = Database::open_in_memory().await.unwrap();
    let repo = db.settings();
    assert_eq!(repo.load().await.unwrap(), Settings::default());

    let mut settings = Settings::default();
    settings.appearance.theme = ThemePreference::Dark;
    repo.save(&settings).await.unwrap();
    settings.appearance.dark_theme = "Tokyo Night".into();
    repo.save(&settings).await.unwrap();
    assert_eq!(repo.load().await.unwrap(), settings);
}

#[tokio::test]
async fn file_database_survives_reopen_and_is_private() {
    let dir = std::env::temp_dir().join(format!("termon-storage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = termon_platform::AppPaths::at(dir.clone());
    paths.ensure_data_dir().unwrap();
    let file = paths.database_file();

    let db = Database::open(&file).await.unwrap();
    let host = db
        .hosts()
        .create_host(&validated("persist", ""))
        .await
        .unwrap();
    db.close().await;

    let db = Database::open(&file).await.unwrap();
    assert_eq!(db.hosts().list_hosts().await.unwrap(), vec![host]);
    db.close().await;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

fn new_key(fingerprint: &str) -> termon_storage::NewKey {
    termon_storage::NewKey {
        id: termon_hosts::KeyId::new(),
        name: "laptop".into(),
        algorithm: "ssh-ed25519".into(),
        fingerprint: fingerprint.into(),
        public_key: "ssh-ed25519 AAAA laptop".into(),
        encrypted: false,
        passphrase_saved: false,
    }
}

#[tokio::test]
async fn keys_are_unique_by_fingerprint_and_unlink_from_hosts_on_delete() {
    let db = Database::open_in_memory().await.unwrap();
    let keys = db.keys();
    let key = keys.create_key(&new_key("SHA256:abc")).await.unwrap();
    assert_eq!(keys.list_keys().await.unwrap(), vec![key.clone()]);
    assert!(matches!(
        keys.create_key(&new_key("SHA256:abc")).await,
        Err(StorageError::DuplicateKey(name)) if name == "laptop"
    ));

    let input = HostDraft {
        auth_method: AuthMethod::PublicKey,
        key_id: Some(key.id),
        os: termon_hosts::HostOs::Debian,
        ..draft("a.example.com", "")
    };
    let host = db
        .hosts()
        .create_host(&input.validate().unwrap())
        .await
        .unwrap();
    assert_eq!(host.key_id, Some(key.id));
    assert_eq!(host.os, termon_hosts::HostOs::Debian);
    assert!(!host.password_saved);

    db.hosts().set_password_saved(host.id, true).await.unwrap();
    assert!(db.hosts().get_host(host.id).await.unwrap().password_saved);
    // Editing other fields leaves the saved-password flag alone.
    let updated = db
        .hosts()
        .update_host(host.id, &input.validate().unwrap())
        .await
        .unwrap();
    assert!(updated.password_saved);

    keys.delete_key(key.id).await.unwrap();
    let host = db.hosts().get_host(host.id).await.unwrap();
    assert_eq!(host.key_id, None, "deleting a key unlinks it");
    assert_eq!(host.auth_method, AuthMethod::PublicKey);
}

#[tokio::test]
async fn agent_forwarding_is_off_unless_turned_on_and_survives_edits() {
    let db = Database::open_in_memory().await.unwrap();
    let repo = db.hosts();
    let host = repo.create_host(&validated("a", "")).await.unwrap();
    assert!(!host.connection.forward_agent, "off by default");
    let on = HostDraft {
        hostname: "a".into(),
        auth_method: AuthMethod::Agent,
        forward_agent: true,
        ..HostDraft::default()
    }
    .validate()
    .unwrap();
    let edited = repo.update_host(host.id, &on).await.unwrap();
    assert!(edited.connection.forward_agent);
    assert!(
        repo.get_host(host.id)
            .await
            .unwrap()
            .connection
            .forward_agent
    );
    let copy = repo.duplicate_host(host.id).await.unwrap();
    assert!(copy.connection.forward_agent, "a copy keeps it");
}

#[tokio::test]
async fn creating_the_same_group_or_key_at_once_reports_a_duplicate() {
    let db = Database::open_in_memory().await.unwrap();
    let repo = db.hosts();
    let (a, b) = tokio::join!(repo.create_group("Prod"), repo.create_group("prod"));
    assert!(a.is_ok() != b.is_ok(), "exactly one wins: {a:?} / {b:?}");
    assert!(matches!(
        a.err().or(b.err()),
        Some(StorageError::DuplicateGroup(_))
    ));

    let keys = db.keys();
    let (one, two) = (new_key("SHA256:same"), new_key("SHA256:same"));
    let (a, b) = tokio::join!(keys.create_key(&one), keys.create_key(&two));
    assert!(a.is_ok() != b.is_ok(), "exactly one wins: {a:?} / {b:?}");
    assert!(matches!(
        a.err().or(b.err()),
        Some(StorageError::DuplicateKey(name)) if name == "laptop"
    ));
}
