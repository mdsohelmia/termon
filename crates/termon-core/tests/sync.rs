//! Two devices (two cores, each with its own database and credential store)
//! syncing through one temporary folder.

use std::{path::PathBuf, time::Duration};

use futures_lite::future::block_on;
use termon_core::{
    AppCore, CoreError, PasswordChange, Secret, SnippetDraft, SyncError, SyncSetup, SyncStatus,
};
use termon_hosts::{HostDraft, HostId};

const PASS: &str = "purple otter battery staple";
const NEW_PASS: &str = "a fresh passphrase for sync";
const SSH_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("termon-core-sync-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn turn_on(
    core: &AppCore,
    dir: &std::path::Path,
    name: &str,
    pass: &str,
) -> Result<termon_core::SyncReport, CoreError> {
    block_on(core.sync().turn_on(SyncSetup {
        folder: dir.to_path_buf(),
        device_name: name.into(),
        passphrase: Secret::new(pass),
    }))
}

fn add_host(core: &AppCore, name: &str, password: Option<&str>) -> HostId {
    let draft = HostDraft {
        name: name.into(),
        hostname: format!("{name}.example.com"),
        port: "22".into(),
        username: "me".into(),
        tags: "prod, web".into(),
        ..HostDraft::default()
    };
    let password = password.map_or(PasswordChange::Keep, |p| {
        PasswordChange::Set(Secret::new(p))
    });
    block_on(core.hosts().create(draft, password)).unwrap().id
}

fn host_names(core: &AppCore) -> Vec<String> {
    let mut names: Vec<String> = block_on(core.hosts().catalog())
        .unwrap()
        .hosts
        .into_iter()
        .map(|h| h.name)
        .collect();
    names.sort();
    names
}

fn sync(core: &AppCore) -> termon_core::SyncReport {
    block_on(core.sync().sync_now()).unwrap()
}

/// Stored times are whole seconds; an edit must land in a later one.
fn next_second() {
    std::thread::sleep(Duration::from_millis(1100));
}

#[test]
fn two_devices_share_hosts_snippets_and_deletions() {
    let dir = folder("share");
    let laptop = AppCore::start_in_memory().unwrap();
    let desk = AppCore::start_in_memory().unwrap();
    assert_eq!(block_on(laptop.sync().status()).unwrap(), SyncStatus::Off);

    // The laptop starts the vault with its library.
    let web = add_host(&laptop, "web", Some("hunter2-password"));
    let group = block_on(laptop.hosts().create_group("prod".into())).unwrap();
    let mut draft = HostDraft {
        name: "db".into(),
        hostname: "db.example.com".into(),
        port: "2222".into(),
        username: "admin".into(),
        group_id: Some(group.id),
        ..HostDraft::default()
    };
    let db = block_on(laptop.hosts().create(draft.clone(), PasswordChange::Keep)).unwrap();
    block_on(laptop.snippets().save(
        None,
        SnippetDraft {
            name: "Disk".into(),
            body: "df -h".into(),
            groups: vec![group.id],
            ..SnippetDraft::default()
        },
    ))
    .unwrap();
    let scan = termon_hosts::parse_known_hosts(&format!("web.example.com {SSH_KEY}\n"));
    block_on(laptop.openssh_import().import(vec![], scan.entries)).unwrap();
    let first = turn_on(&laptop, &dir, "Laptop", PASS).unwrap();
    assert_eq!(first.devices, 0);
    assert!(matches!(
        block_on(laptop.sync().status()).unwrap(),
        SyncStatus::On { .. }
    ));

    // The password stays on the laptop: not in the folder in any form.
    for entry in walk(&dir) {
        let bytes = std::fs::read(&entry).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("hunter2"), "{entry:?}");
        assert!(!text.contains("example.com"), "{entry:?}");
    }

    // The desk joins: wrong passphrase first.
    assert!(matches!(
        turn_on(&desk, &dir, "Desk", "not the right passphrase"),
        Err(CoreError::Sync(SyncError::WrongPassphrase))
    ));
    let joined = turn_on(&desk, &dir, "Desk", PASS).unwrap();
    assert_eq!(joined.devices, 1);
    assert_eq!(joined.skipped, 0);
    assert_eq!(host_names(&desk), vec!["db", "web"]);
    let catalog = block_on(desk.hosts().catalog()).unwrap();
    let desk_web = catalog.hosts.iter().find(|h| h.id == web).unwrap();
    assert_eq!(desk_web.tags, vec!["prod", "web"]);
    assert!(!desk_web.password_saved, "passwords never sync");
    let desk_db = catalog.hosts.iter().find(|h| h.id == db.id).unwrap();
    assert_eq!(desk_db.port, 2222);
    assert_eq!(desk_db.group_id, Some(group.id));
    let snippets = block_on(desk.snippets().list()).unwrap();
    assert_eq!(snippets.len(), 1);
    assert_eq!(snippets[0].groups, vec![group.id]);
    let keys = block_on(desk.known_hosts().list()).unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].host, "web.example.com");

    // Nothing to do when nothing changed: no back and forth.
    assert_eq!(sync(&laptop).changes, 0);
    assert_eq!(sync(&desk).changes, 0);

    // An edit on the desk and a deletion on the laptop both travel.
    next_second();
    draft.name = "db primary".into();
    block_on(desk.hosts().update(db.id, draft, PasswordChange::Keep)).unwrap();
    block_on(laptop.hosts().delete(web)).unwrap();
    sync(&desk);
    sync(&laptop);
    sync(&desk);
    assert_eq!(host_names(&laptop), vec!["db primary"]);
    assert_eq!(host_names(&desk), vec!["db primary"]);
    assert_eq!(sync(&laptop).changes, 0);
    assert_eq!(sync(&desk).changes, 0);
}

#[test]
fn groups_made_on_both_devices_become_one() {
    let dir = folder("groups");
    let a = AppCore::start_in_memory().unwrap();
    let b = AppCore::start_in_memory().unwrap();
    turn_on(&a, &dir, "A", PASS).unwrap();
    turn_on(&b, &dir, "B", PASS).unwrap();
    let ga = block_on(a.hosts().create_group("ops".into())).unwrap();
    let gb = block_on(b.hosts().create_group("Ops".into())).unwrap();
    let in_group = |core: &AppCore, group, name: &str| {
        let draft = HostDraft {
            name: name.into(),
            hostname: format!("{name}.example.com"),
            port: "22".into(),
            username: "me".into(),
            group_id: Some(group),
            ..HostDraft::default()
        };
        block_on(core.hosts().create(draft, PasswordChange::Keep)).unwrap();
    };
    in_group(&a, ga.id, "a-host");
    in_group(&b, gb.id, "b-host");
    for _ in 0..3 {
        sync(&a);
        sync(&b);
    }
    for core in [&a, &b] {
        let catalog = block_on(core.hosts().catalog()).unwrap();
        assert_eq!(catalog.groups.len(), 1, "one group");
        let id = catalog.groups[0].id;
        assert_eq!(id, ga.id.min(gb.id), "the smaller id wins everywhere");
        assert_eq!(catalog.hosts.len(), 2);
        assert!(catalog.hosts.iter().all(|h| h.group_id == Some(id)));
    }
    assert_eq!(sync(&a).changes, 0);
    assert_eq!(sync(&b).changes, 0);
}

#[test]
fn removing_a_device_locks_it_out_until_it_has_the_new_passphrase() {
    let dir = folder("remove");
    let a = AppCore::start_in_memory().unwrap();
    let b = AppCore::start_in_memory().unwrap();
    let c = AppCore::start_in_memory().unwrap();
    turn_on(&a, &dir, "A", PASS).unwrap();
    turn_on(&b, &dir, "B", PASS).unwrap();
    turn_on(&c, &dir, "Lost phone", PASS).unwrap();
    let devices = block_on(a.sync().devices()).unwrap();
    assert_eq!(devices.len(), 3);
    assert!(devices[0].this_device);
    let lost = devices
        .iter()
        .find(|d| d.name.as_deref() == Some("Lost phone"))
        .unwrap()
        .id;

    assert!(matches!(
        block_on(a.sync().remove_device(
            lost,
            Secret::new("wrong passphrase!!"),
            Secret::new(NEW_PASS)
        )),
        Err(CoreError::Sync(SyncError::WrongPassphrase))
    ));
    assert!(matches!(
        block_on(
            a.sync()
                .remove_device(lost, Secret::new(PASS), Secret::new("short"))
        ),
        Err(CoreError::Sync(SyncError::WeakPassphrase))
    ));
    block_on(
        a.sync()
            .remove_device(lost, Secret::new(PASS), Secret::new(NEW_PASS)),
    )
    .unwrap();
    add_host(&a, "after-removal", None);
    sync(&a);

    // The others need the new passphrase; the old one no longer works.
    for core in [&b, &c] {
        assert!(matches!(
            block_on(core.sync().status()).unwrap(),
            SyncStatus::NeedsPassphrase { .. }
        ));
        assert!(matches!(
            block_on(core.sync().sync_now()),
            Err(CoreError::Sync(SyncError::KeyChanged))
        ));
        assert!(block_on(core.sync().unlock(Secret::new(PASS))).is_err());
    }
    assert_eq!(
        host_names(&c),
        Vec::<String>::new(),
        "the removed device read nothing new"
    );
    block_on(b.sync().unlock(Secret::new(NEW_PASS))).unwrap();
    assert_eq!(host_names(&b), vec!["after-removal"]);

    // Turning sync off removes this device's file; its hosts stay.
    block_on(b.sync().turn_off()).unwrap();
    assert_eq!(block_on(b.sync().status()).unwrap(), SyncStatus::Off);
    assert_eq!(host_names(&b), vec!["after-removal"]);
    let left = block_on(a.sync().devices()).unwrap();
    assert_eq!(left.len(), 1, "{left:?}");
}

fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
