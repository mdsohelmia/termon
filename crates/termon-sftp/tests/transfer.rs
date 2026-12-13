//! Browsing and transfers against the in-process SSH server's SFTP.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use termon_secrets::Secret;
use termon_sftp::{Cancel, EntryKind, RemoteFs, RemotePath, SftpError};
use termon_ssh::{
    AuthPlan, Connection, Event, HostKeyVerdict,
    testing::{MethodKind, PASSWORD, TestServer},
};
use tokio::sync::mpsc;

/// A fresh, empty folder.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("termon-sftp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn connect(server: &TestServer) -> Connection {
    let (tx, mut rx) = mpsc::channel(8);
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if let Event::VerifyHostKey { reply, .. } = event {
                let _ = reply.send(HostKeyVerdict::Trusted);
            }
        }
    });
    let spec = server.spec(AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    });
    termon_ssh::connect(spec, tx).await.unwrap()
}

#[tokio::test]
async fn browse_upload_download_rename_and_delete() {
    let remote_root = folder("remote");
    let local = folder("local");
    std::fs::create_dir(remote_root.join("logs")).unwrap();
    std::fs::write(remote_root.join("Notes.txt"), b"remote notes").unwrap();
    std::fs::write(remote_root.join("app.conf"), b"x").unwrap();

    let server = TestServer::start(&[MethodKind::Password], None).await;
    server.serve_files(&remote_root);
    let connection = connect(&server).await;
    let fs = RemoteFs::start(connection.open_sftp().await.unwrap())
        .await
        .unwrap();

    // Listing: folders first, then names ignoring case.
    let home = fs.home().await.unwrap();
    assert_eq!(home, RemotePath::root());
    let names: Vec<_> = fs
        .list(&home)
        .await
        .unwrap()
        .into_iter()
        .map(|e| (e.name, e.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("logs".to_string(), EntryKind::Folder),
            ("app.conf".to_string(), EntryKind::File),
            ("Notes.txt".to_string(), EntryKind::File),
        ]
    );

    // Upload a file bigger than one chunk, with progress.
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(local.join("big.bin"), &big).unwrap();
    let mut seen = 0;
    let logs = home.join("logs").unwrap();
    let uploaded = fs
        .upload(
            &local.join("big.bin"),
            &logs,
            false,
            &Cancel::default(),
            |n| seen = n,
        )
        .await
        .unwrap();
    assert_eq!(uploaded.as_str(), "/logs/big.bin");
    assert_eq!(seen, big.len() as u64);
    assert_eq!(
        std::fs::read(remote_root.join("logs/big.bin")).unwrap(),
        big
    );

    // Uploading again doesn't replace, unless asked.
    let again = fs
        .upload(
            &local.join("big.bin"),
            &logs,
            false,
            &Cancel::default(),
            |_| {},
        )
        .await;
    assert_eq!(again, Err(SftpError::Exists("big.bin".into())));
    std::fs::write(local.join("big.bin"), b"small now").unwrap();
    fs.upload(
        &local.join("big.bin"),
        &logs,
        true,
        &Cancel::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(remote_root.join("logs/big.bin")).unwrap(),
        b"small now"
    );

    // Download twice: the second copy gets a new name, nothing is replaced.
    let notes = home.join("Notes.txt").unwrap();
    let first = fs
        .download(&notes, &local, &Cancel::default(), |_| {})
        .await
        .unwrap();
    let second = fs
        .download(&notes, &local, &Cancel::default(), |_| {})
        .await
        .unwrap();
    assert_eq!(first, local.join("Notes.txt"));
    assert_eq!(second, local.join("Notes (1).txt"));
    assert_eq!(std::fs::read(&second).unwrap(), b"remote notes");

    // A cancelled download leaves nothing behind.
    let cancel = Cancel::default();
    cancel.cancel();
    let cancelled = fs.download(&uploaded, &local, &cancel, |_| {}).await;
    assert_eq!(cancelled, Err(SftpError::Cancelled));
    let mut left: Vec<_> = std::fs::read_dir(&local)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["Notes (1).txt", "Notes.txt", "big.bin"]);

    // Folders can't be downloaded yet.
    assert_eq!(
        fs.download(&logs, &local, &Cancel::default(), |_| {}).await,
        Err(SftpError::IsFolder)
    );

    // New folder, rename (never over an existing name), delete.
    fs.create_folder(&home, "backups").await.unwrap();
    assert_eq!(
        fs.create_folder(&home, "backups").await,
        Err(SftpError::Exists("backups".into()))
    );
    assert!(matches!(
        fs.create_folder(&home, "../escape").await,
        Err(SftpError::BadName(_))
    ));
    assert_eq!(
        fs.rename(&home, "app.conf", "Notes.txt").await,
        Err(SftpError::Exists("Notes.txt".into()))
    );
    fs.rename(&home, "app.conf", "app.conf.bak").await.unwrap();
    assert!(remote_root.join("app.conf.bak").exists());

    let entries = fs.list(&home).await.unwrap();
    let logs_entry = entries.iter().find(|e| e.name == "logs").unwrap();
    assert!(
        fs.delete(&home, logs_entry).await.is_err(),
        "a folder with files isn't deleted"
    );
    let backups = entries.iter().find(|e| e.name == "backups").unwrap();
    fs.delete(&home, backups).await.unwrap();
    let conf = entries.iter().find(|e| e.name == "app.conf.bak").unwrap();
    fs.delete(&home, conf).await.unwrap();
    assert!(!remote_root.join("backups").exists());
    assert!(!remote_root.join("app.conf.bak").exists());

    std::fs::remove_dir_all(&remote_root).unwrap();
    std::fs::remove_dir_all(&local).unwrap();
}

#[tokio::test]
async fn a_server_without_sftp_says_so() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let connection = connect(&server).await;
    assert!(connection.open_sftp().await.is_err());
}

#[tokio::test]
async fn a_failed_replace_keeps_the_old_file() {
    let remote_root = folder("replace-remote");
    let local = folder("replace-local");
    std::fs::write(remote_root.join("app.conf"), b"the original").unwrap();
    std::fs::write(local.join("app.conf"), b"the new version").unwrap();

    let server = TestServer::start(&[MethodKind::Password], None).await;
    server.serve_files(&remote_root);
    let connection = connect(&server).await;
    let fs = RemoteFs::start(connection.open_sftp().await.unwrap())
        .await
        .unwrap();
    let home = fs.home().await.unwrap();

    // Cancelled: the old file is untouched and no copy is left behind.
    let cancel = Cancel::default();
    cancel.cancel();
    let cancelled = fs
        .upload(&local.join("app.conf"), &home, true, &cancel, |_| {})
        .await;
    assert_eq!(cancelled, Err(SftpError::Cancelled));
    assert_eq!(
        std::fs::read(remote_root.join("app.conf")).unwrap(),
        b"the original"
    );
    let names = |dir: &std::path::Path| {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(&remote_root), ["app.conf"]);

    // Finished: swapped in, keeping the permissions.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            remote_root.join("app.conf"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
    }
    fs.upload(
        &local.join("app.conf"),
        &home,
        true,
        &Cancel::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(remote_root.join("app.conf")).unwrap(),
        b"the new version"
    );
    assert_eq!(names(&remote_root), ["app.conf"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(remote_root.join("app.conf"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    std::fs::remove_dir_all(&remote_root).unwrap();
    std::fs::remove_dir_all(&local).unwrap();
}

#[tokio::test]
async fn servers_that_cant_swap_get_the_replacement_in_place() {
    let remote_root = folder("inplace-remote");
    let local = folder("inplace-local");
    std::fs::write(remote_root.join("app.conf"), b"the original").unwrap();
    std::fs::write(local.join("app.conf"), b"the new version").unwrap();

    let server = TestServer::start(&[MethodKind::Password], None).await;
    server.serve_files_without_posix_rename(&remote_root);
    let connection = connect(&server).await;
    let fs = RemoteFs::start(connection.open_sftp().await.unwrap())
        .await
        .unwrap();
    let home = fs.home().await.unwrap();
    fs.upload(
        &local.join("app.conf"),
        &home,
        true,
        &Cancel::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(remote_root.join("app.conf")).unwrap(),
        b"the new version"
    );
    assert_eq!(std::fs::read_dir(&remote_root).unwrap().count(), 1);

    std::fs::remove_dir_all(&remote_root).unwrap();
    std::fs::remove_dir_all(&local).unwrap();
}
