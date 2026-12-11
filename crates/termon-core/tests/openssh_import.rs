//! Importing hosts and host keys from OpenSSH's files.

use futures_lite::future::block_on;
use termon_core::AppCore;

const ED: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
const OTHER: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBRuxF6Es/TUMvFWrOIBbHqwMy0Fb/0tWlFmvTAlvKQC";

fn ssh_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("termon-import-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn hosts_and_keys_come_in_without_replacing_anything() {
    let core = AppCore::start_in_memory().unwrap();
    let import = core.openssh_import();

    // No files: nothing to offer, no error.
    let empty = ssh_dir("empty");
    let preview = block_on(import.preview(empty.clone())).unwrap();
    assert_eq!((preview.hosts, preview.known_hosts), (None, None));

    let dir = ssh_dir("full");
    std::fs::write(
        dir.join("config"),
        "Host web\n  HostName web.example.com\n  User deploy\nHost db\n  HostName db.example.com\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("known_hosts"),
        format!("web.example.com {ED}\ndb.example.com {ED}\n|1|x=|y= {ED}\n"),
    )
    .unwrap();
    // A different key is already trusted for db: it must survive.
    let other = termon_keys::parse_public_key(OTHER).unwrap();
    let saved = termon_storage_trust(&core, "db.example.com", &other);

    let preview = block_on(import.preview(dir.clone())).unwrap();
    let hosts = preview.hosts.unwrap();
    assert_eq!(hosts.len(), 2);
    assert!(hosts.iter().all(|c| !c.saved));
    let scan = preview.known_hosts.unwrap();
    assert_eq!((scan.entries.len(), scan.hashed), (2, 1));

    let result = block_on(import.import(
        hosts.iter().map(|c| c.host.draft()).collect(),
        scan.entries.clone(),
    ))
    .unwrap();
    assert_eq!(result.hosts_added, 2);
    assert_eq!(result.keys_added, 1);
    assert_eq!(result.keys_kept, 1, "db's saved key is kept");
    let db = block_on(core.known_hosts().get("db.example.com", 22))
        .unwrap()
        .unwrap();
    assert_eq!(db.fingerprint, saved);

    // Again: hosts show as saved, keys as already there.
    let preview = block_on(import.preview(dir.clone())).unwrap();
    assert!(preview.hosts.unwrap().iter().all(|c| c.saved));
    let again = block_on(import.import(Vec::new(), scan.entries)).unwrap();
    assert_eq!(
        (again.keys_added, again.keys_already_saved, again.keys_kept),
        (0, 1, 1)
    );

    // The files are untouched.
    assert!(
        std::fs::read_to_string(dir.join("known_hosts"))
            .unwrap()
            .contains("|1|x=")
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(empty);
}

/// Trusts `key` for `host` the way a first connection does; returns its
/// fingerprint.
fn termon_storage_trust(core: &AppCore, host: &str, key: &termon_keys::PublicKeyInfo) -> String {
    let entry = termon_hosts::KnownHostEntry {
        host: host.into(),
        port: 22,
        key: key.clone(),
    };
    let result = block_on(core.openssh_import().import(Vec::new(), vec![entry])).unwrap();
    assert_eq!(result.keys_added, 1);
    key.fingerprint.clone()
}
