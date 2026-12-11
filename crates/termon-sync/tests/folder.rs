//! Two devices sharing a temporary folder.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use termon_sync::{Device, FolderVault, Snapshot, SyncError, VAULT_DIR};
use time::macros::datetime;
use uuid::Uuid;

const PASS: &str = "purple otter battery staple";

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("termon-sync-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn snapshot(name: &str) -> Snapshot {
    let mut s = Snapshot::empty(
        Device {
            id: Uuid::now_v7(),
            name: name.into(),
        },
        datetime!(2026-12-11 12:00 UTC),
    );
    s.known_hosts.push(termon_sync::KnownHostRecord {
        host: "secret-hostname.internal".into(),
        port: 22,
        algorithm: "ssh-ed25519".into(),
        public_key: "AAAA".into(),
        fingerprint: "SHA256:x".into(),
    });
    s
}

#[test]
fn a_second_device_joins_with_the_passphrase_and_reads_the_first() {
    let dir = folder("join");
    let vault = FolderVault::in_folder(&dir);
    assert!(!vault.exists());
    assert_eq!(vault.unlock(PASS).unwrap_err(), SyncError::NotSetUp);
    assert_eq!(
        vault.create("short").unwrap_err(),
        SyncError::WeakPassphrase
    );

    let (header, key) = vault.create(PASS).unwrap();
    assert_eq!(
        vault.create(PASS).unwrap_err(),
        SyncError::AlreadySetUp,
        "never replaced"
    );
    let laptop = snapshot("Laptop");
    vault.write_snapshot(&key, header.key_id, &laptop).unwrap();

    // Nothing readable in the folder: no host names, no device names.
    for entry in walk(&dir.join(VAULT_DIR)) {
        let text = String::from_utf8_lossy(&std::fs::read(&entry).unwrap()).into_owned();
        assert!(!text.contains("secret-hostname"), "{entry:?}");
        assert!(!text.contains("Laptop"), "{entry:?}");
        assert!(!text.contains(PASS));
    }

    // Another device, wrong then right passphrase.
    let other = FolderVault::in_folder(&dir);
    assert_eq!(
        other.unlock("not the passphrase at all").unwrap_err(),
        SyncError::WrongPassphrase
    );
    let (joined, key2) = other.unlock(PASS).unwrap();
    assert_eq!(joined.key_id, header.key_id);
    let desk = snapshot("Desk");
    let remotes = other
        .read_others(&key2, joined.key_id, desk.device.id)
        .unwrap();
    assert_eq!(remotes.snapshots, vec![laptop.clone()]);
    assert_eq!(remotes.unreadable, 0);

    // Its own file isn't read back as another device's.
    other.write_snapshot(&key2, joined.key_id, &desk).unwrap();
    let mine = other
        .read_others(&key2, joined.key_id, desk.device.id)
        .unwrap();
    assert_eq!(mine.snapshots.len(), 1);
    assert_eq!(vault.device_files().unwrap().len(), 2);
}

#[test]
fn swapped_damaged_or_foreign_files_are_not_read() {
    let dir = folder("tamper");
    let vault = FolderVault::in_folder(&dir);
    let (header, key) = vault.create(PASS).unwrap();
    let a = snapshot("A");
    let b = snapshot("B");
    vault.write_snapshot(&key, header.key_id, &a).unwrap();
    vault.write_snapshot(&key, header.key_id, &b).unwrap();
    let devices = dir.join(VAULT_DIR).join("devices");
    let path = |s: &Snapshot| devices.join(format!("{}.tsync", s.device.id));

    // B's file renamed to pose as A's: refused.
    std::fs::copy(path(&b), path(&a)).unwrap();
    // A damaged copy and a cloud service's conflict copy.
    std::fs::write(
        devices.join(format!("{}.tsync", Uuid::now_v7())),
        b"{not json",
    )
    .unwrap();
    std::fs::write(devices.join("whatever (conflicted copy).tsync"), b"x").unwrap();
    let me = Uuid::now_v7();
    let remotes = vault.read_others(&key, header.key_id, me).unwrap();
    assert_eq!(remotes.snapshots, vec![b]);
    assert_eq!(remotes.unreadable, 2);
}

#[test]
fn removing_a_device_changes_the_key_so_old_copies_cant_read_on() {
    let dir = folder("rekey");
    let vault = FolderVault::in_folder(&dir);
    let (old, old_key) = vault.create(PASS).unwrap();
    let keep = snapshot("Keep");
    let lost = snapshot("Lost phone");
    vault.write_snapshot(&old_key, old.key_id, &keep).unwrap();
    vault.write_snapshot(&old_key, old.key_id, &lost).unwrap();

    assert_eq!(
        vault
            .rekey("wrong passphrase here", "a whole new passphrase")
            .unwrap_err(),
        SyncError::WrongPassphrase
    );
    vault.remove_device(lost.device.id).unwrap();
    let (new, new_key) = vault.rekey(PASS, "a whole new passphrase").unwrap();
    assert_ne!(new.key_id, old.key_id);
    assert_eq!(vault.unlock(PASS).unwrap_err(), SyncError::WrongPassphrase);
    vault.unlock("a whole new passphrase").unwrap();

    // What's written now can't be read with the old key; old files can't be
    // read with the new one until their device joins again.
    let fresh = snapshot("Fresh");
    vault.write_snapshot(&new_key, new.key_id, &fresh).unwrap();
    let with_old = vault
        .read_others(&old_key, old.key_id, lost.device.id)
        .unwrap();
    assert!(
        with_old
            .snapshots
            .iter()
            .all(|s| s.device.id != fresh.device.id)
    );
    let with_new = vault
        .read_others(&new_key, new.key_id, fresh.device.id)
        .unwrap();
    assert!(with_new.snapshots.is_empty());
    assert_eq!(with_new.unreadable, 1, "Keep still has the old key");
    assert!(
        !vault
            .device_files()
            .unwrap()
            .iter()
            .any(|f| f.id == lost.device.id)
    );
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
