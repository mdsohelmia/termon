//! Deletions remembered for sync, and merges applied as one.

use termon_hosts::{AuthMethod, HostDraft, HostGroup};
use termon_storage::{
    Database, DeletedRecord, KnownHost, RecordKind, StoredGroup, SyncApply, SyncState, SyncedHost,
};
use time::macros::datetime;
use uuid::Uuid;

fn draft(name: &str) -> termon_hosts::ValidatedHost {
    HostDraft {
        name: name.into(),
        hostname: "10.0.0.1".into(),
        auth_method: AuthMethod::Password,
        tags: "prod, web".into(),
        ..HostDraft::default()
    }
    .validate()
    .unwrap()
}

#[tokio::test]
async fn deletions_are_remembered_and_cleared_when_a_record_returns() {
    let db = Database::open_in_memory().await.unwrap();
    let host = db.hosts().create_host(&draft("web")).await.unwrap();
    let group = db
        .hosts()
        .create_group(&HostGroup::validate_name("prod").unwrap())
        .await
        .unwrap();
    assert!(db.sync().deletions().await.unwrap().is_empty());

    db.hosts().delete_host(host.id).await.unwrap();
    db.hosts().delete_group(group.id).await.unwrap();
    let mut gone = db.sync().deletions().await.unwrap();
    gone.sort_by_key(|d| d.kind.as_key());
    assert_eq!(gone.len(), 2);
    assert_eq!(
        (gone[0].kind, gone[0].id),
        (RecordKind::Group, group.id.as_uuid())
    );
    assert_eq!(
        (gone[1].kind, gone[1].id),
        (RecordKind::Host, host.id.as_uuid())
    );

    // A newer edit from another device brings the host back: no tombstone.
    db.sync()
        .apply(&SyncApply {
            hosts: vec![SyncedHost {
                id: host.id,
                host: draft("web again"),
                created_at: datetime!(2026-12-11 09:00 UTC),
                updated_at: datetime!(2026-12-11 13:00 UTC),
            }],
            ..SyncApply::default()
        })
        .await
        .unwrap();
    let gone = db.sync().deletions().await.unwrap();
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].kind, RecordKind::Group);
}

#[tokio::test]
async fn a_merge_keeps_local_fields_times_and_saved_host_keys() {
    let db = Database::open_in_memory().await.unwrap();
    let hosts = db.hosts();
    let mine = hosts.create_host(&draft("web")).await.unwrap();
    hosts.set_password_saved(mine.id, true).await.unwrap();
    hosts
        .mark_connected(mine.id, datetime!(2026-12-11 08:00 UTC))
        .await
        .unwrap();
    let doomed = hosts.create_host(&draft("old")).await.unwrap();
    db.known_hosts()
        .trust("web", 22, "ssh-ed25519", "MINE", "SHA256:mine")
        .await
        .unwrap();

    let group = StoredGroup {
        id: termon_hosts::GroupId::from_uuid(Uuid::now_v7()),
        name: "staging".into(),
        created_at: datetime!(2026-12-11 07:00 UTC),
        updated_at: datetime!(2026-12-11 07:00 UTC),
    };
    let edited = HostDraft {
        name: "web (renamed)".into(),
        hostname: "10.0.0.1".into(),
        group_id: Some(group.id),
        tags: "edge".into(),
        ..HostDraft::default()
    }
    .validate()
    .unwrap();
    let key = |host: &str, public_key: &str| KnownHost {
        host: host.into(),
        port: 22,
        algorithm: "ssh-ed25519".into(),
        public_key: public_key.into(),
        fingerprint: format!("SHA256:{public_key}"),
        added_at: datetime!(2026-12-11 07:00 UTC),
    };
    db.sync()
        .apply(&SyncApply {
            deletions: vec![DeletedRecord {
                kind: RecordKind::Host,
                id: doomed.id.as_uuid(),
                deleted_at: datetime!(2026-12-11 10:00 UTC),
            }],
            groups: vec![group.clone()],
            hosts: vec![SyncedHost {
                id: mine.id,
                host: edited,
                created_at: datetime!(2026-12-11 06:00 UTC),
                updated_at: datetime!(2026-12-11 11:00 UTC),
            }],
            known_hosts: vec![key("WEB", "THEIRS"), key("db", "DB")],
            ..SyncApply::default()
        })
        .await
        .unwrap();

    let all = hosts.list_hosts().await.unwrap();
    assert_eq!(all.len(), 1);
    let web = &all[0];
    assert_eq!(web.name, "web (renamed)");
    assert_eq!(web.group_id, Some(group.id));
    assert_eq!(web.tags, vec!["edge".to_string()]);
    assert_eq!(
        web.updated_at,
        datetime!(2026-12-11 11:00 UTC),
        "the record's own time"
    );
    assert_eq!(web.created_at, mine.created_at, "created stays");
    assert!(web.password_saved, "device-local");
    assert_eq!(web.last_connected_at, Some(datetime!(2026-12-11 08:00 UTC)));
    assert!(!all.iter().any(|h| h.id == doomed.id));

    // The original deletion time, not when it was applied.
    let gone = db.sync().deletions().await.unwrap();
    assert_eq!(gone[0].deleted_at, datetime!(2026-12-11 10:00 UTC));

    // A saved key is never replaced; a new host's key is added.
    let web_key = db.known_hosts().get("web", 22).await.unwrap().unwrap();
    assert_eq!(web_key.public_key, "MINE");
    assert!(db.known_hosts().get("db", 22).await.unwrap().is_some());
}

#[tokio::test]
async fn sync_settings_round_trip_and_clear() {
    let db = Database::open_in_memory().await.unwrap();
    assert_eq!(db.sync().state().await.unwrap(), None);
    let state = SyncState {
        folder: "/Users/me/Library/Mobile Documents".into(),
        device_id: Uuid::now_v7(),
        device_name: "Laptop".into(),
        key_id: Uuid::new_v4(),
        last_synced_at: Some(datetime!(2026-12-11 12:00 UTC)),
    };
    db.sync().save_state(&state).await.unwrap();
    assert_eq!(db.sync().state().await.unwrap(), Some(state.clone()));
    db.sync()
        .save_state(&SyncState {
            last_synced_at: None,
            ..state
        })
        .await
        .unwrap();
    assert_eq!(
        db.sync().state().await.unwrap().unwrap().last_synced_at,
        None
    );
    db.sync().clear_state().await.unwrap();
    assert_eq!(db.sync().state().await.unwrap(), None);
}
