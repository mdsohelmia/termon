//! Editing text files against the in-process SSH server's SFTP.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    path::PathBuf,
    time::{Duration, SystemTime},
};

use termon_secrets::Secret;
use termon_sftp::{RemoteFs, RemotePath, Saved, SftpError, TEXT_LIMIT};
use termon_ssh::{
    AuthPlan, Connection, Event, HostKeyVerdict,
    testing::{MethodKind, PASSWORD, TestServer},
};
use tokio::sync::mpsc;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("termon-edit-{name}-{}", std::process::id()));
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

/// Moves a file's modification time, as another editor saving would.
fn touch(path: &std::path::Path, secs_ago: u64) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(secs_ago))
        .unwrap();
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

async fn open(root: &std::path::Path, posix_rename: bool) -> (TestServer, Connection, RemoteFs) {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    if posix_rename {
        server.serve_files(root);
    } else {
        server.serve_files_without_posix_rename(root);
    }
    let connection = connect(&server).await;
    let fs = RemoteFs::start(connection.open_sftp().await.unwrap())
        .await
        .unwrap();
    (server, connection, fs)
}

#[tokio::test]
async fn text_files_open_and_save_without_losing_changes() {
    let root = folder("swap");
    std::fs::write(root.join("nginx.conf"), "server {\n  listen 80;\n}\n").unwrap();
    std::fs::write(root.join("app.bin"), [0x7f, b'E', b'L', b'F', 0, 1]).unwrap();
    std::fs::write(root.join("big.log"), vec![b'x'; TEXT_LIMIT as usize + 1]).unwrap();
    std::fs::create_dir(root.join("conf.d")).unwrap();
    touch(&root.join("nginx.conf"), 60);
    let (_server, _connection, fs) = open(&root, true).await;
    let path = |name: &str| RemotePath::root().join(name).unwrap();

    // Only text, only files, only up to the limit.
    let file = fs.read_text(&path("nginx.conf"), TEXT_LIMIT).await.unwrap();
    assert_eq!(file.text, "server {\n  listen 80;\n}\n");
    assert_eq!(
        fs.read_text(&path("app.bin"), TEXT_LIMIT).await,
        Err(SftpError::NotText)
    );
    assert_eq!(
        fs.read_text(&path("big.log"), TEXT_LIMIT).await,
        Err(SftpError::TooLarge {
            size: TEXT_LIMIT + 1,
            limit: TEXT_LIMIT
        })
    );
    assert_eq!(
        fs.read_text(&path("conf.d"), TEXT_LIMIT).await,
        Err(SftpError::IsFolder)
    );

    // A save swaps in a complete copy and leaves no copy behind.
    let saved = fs
        .save_text(
            &path("nginx.conf"),
            "server {\n  listen 8080;\n}\n",
            file.stamp,
            false,
        )
        .await
        .unwrap();
    assert!(matches!(saved, Saved::Swapped(_)), "{saved:?}");
    assert_eq!(
        std::fs::read_to_string(root.join("nginx.conf")).unwrap(),
        "server {\n  listen 8080;\n}\n"
    );
    assert_eq!(names(&root), ["app.bin", "big.log", "conf.d", "nginx.conf"]);

    // Someone else changes the file: saving refuses, and overwrites only
    // when told to.
    std::fs::write(root.join("nginx.conf"), "# edited elsewhere\n").unwrap();
    touch(&root.join("nginx.conf"), 5);
    let stale = saved.stamp();
    assert_eq!(
        fs.save_text(&path("nginx.conf"), "mine\n", stale, false)
            .await,
        Err(SftpError::Changed)
    );
    assert_eq!(
        std::fs::read_to_string(root.join("nginx.conf")).unwrap(),
        "# edited elsewhere\n"
    );
    fs.save_text(&path("nginx.conf"), "mine\n", stale, true)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("nginx.conf")).unwrap(),
        "mine\n"
    );

    // A file deleted meanwhile is a change too.
    let file = fs.read_text(&path("nginx.conf"), TEXT_LIMIT).await.unwrap();
    std::fs::remove_file(root.join("nginx.conf")).unwrap();
    assert_eq!(
        fs.save_text(&path("nginx.conf"), "again\n", file.stamp, false)
            .await,
        Err(SftpError::Changed)
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn servers_without_posix_rename_and_links_are_written_in_place() {
    let root = folder("inplace");
    std::fs::write(root.join("hosts"), "127.0.0.1 localhost\n").unwrap();
    std::fs::write(root.join("real.conf"), "a = 1\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("real.conf"), root.join("link.conf")).unwrap();
    let (_server, _connection, fs) = open(&root, false).await;
    let path = |name: &str| RemotePath::root().join(name).unwrap();

    let file = fs.read_text(&path("hosts"), TEXT_LIMIT).await.unwrap();
    let saved = fs
        .save_text(
            &path("hosts"),
            "127.0.0.1 localhost box\n",
            file.stamp,
            false,
        )
        .await
        .unwrap();
    assert!(matches!(saved, Saved::InPlace(_)), "{saved:?}");
    assert_eq!(
        std::fs::read_to_string(root.join("hosts")).unwrap(),
        "127.0.0.1 localhost box\n"
    );
    assert!(!names(&root).iter().any(|n| n.contains("termon-save")));

    // A link keeps pointing at its file, which gets the new text.
    #[cfg(unix)]
    {
        let file = fs.read_text(&path("link.conf"), TEXT_LIMIT).await.unwrap();
        fs.save_text(&path("link.conf"), "a = 2\n", file.stamp, false)
            .await
            .unwrap();
        assert!(
            std::fs::symlink_metadata(root.join("link.conf"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(root.join("real.conf")).unwrap(),
            "a = 2\n"
        );
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn the_limit_in_a_too_large_error_is_the_one_asked_for() {
    let root = folder("limit");
    std::fs::write(root.join("keys"), vec![b'x'; 5000]).unwrap();
    let (_server, _connection, fs) = open(&root, true).await;
    let error = fs
        .read_text(&RemotePath::root().join("keys").unwrap(), 4096)
        .await
        .unwrap_err();
    let message = error.to_string();
    assert!(message.contains("4 KB"), "{message}");
    assert!(!message.contains("2 MB"), "{message}");
    std::fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn creating_a_file_never_replaces_one() {
    let root = folder("create");
    std::fs::write(root.join("taken.txt"), "someone else's\n").unwrap();
    let (_server, _connection, fs) = open(&root, true).await;
    let path = |name: &str| RemotePath::root().join(name).unwrap();

    assert_eq!(
        fs.create_text(&path("taken.txt"), "mine\n").await,
        Err(SftpError::Exists("taken.txt".into()))
    );
    assert_eq!(
        std::fs::read_to_string(root.join("taken.txt")).unwrap(),
        "someone else's\n"
    );
    let stamp = fs.create_text(&path("new.txt"), "fresh\n").await.unwrap();
    assert_eq!(stamp.size, 6);
    assert_eq!(
        std::fs::read_to_string(root.join("new.txt")).unwrap(),
        "fresh\n"
    );
    std::fs::remove_dir_all(&root).unwrap();
}
