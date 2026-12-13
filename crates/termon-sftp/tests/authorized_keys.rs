//! Adding a public key to `~/.ssh/authorized_keys` over the in-process
//! server's SFTP. The server's home is its `/`, a temp folder.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use termon_secrets::Secret;
use termon_sftp::{Authorized, RemoteFs, SftpError};
use termon_ssh::{
    AuthPlan, Connection, Event, HostKeyVerdict,
    testing::{MethodKind, PASSWORD, TestServer},
};
use tokio::sync::mpsc;

const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl laptop";
const OTHER: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb desk";

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("termon-authkeys-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn open(root: &Path) -> (TestServer, Connection, RemoteFs) {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    server.serve_files(root);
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
    let connection = termon_ssh::connect(spec, tx).await.unwrap();
    let fs = RemoteFs::start(connection.open_sftp().await.unwrap())
        .await
        .unwrap();
    (server, connection, fs)
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn a_key_is_added_once_with_private_permissions() {
    let root = folder("new");
    let (_server, _connection, fs) = open(&root).await;

    assert_eq!(fs.authorize_key(KEY).await, Ok(Authorized::Added));
    let file = root.join(".ssh/authorized_keys");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{KEY}\n"));
    #[cfg(unix)]
    {
        assert_eq!(mode(&root.join(".ssh")), 0o700);
        assert_eq!(mode(&file), 0o600);
    }

    // The same key again, even with another comment, isn't added twice.
    let renamed = KEY.replace("laptop", "renamed");
    assert_eq!(
        fs.authorize_key(&renamed).await,
        Ok(Authorized::AlreadyThere)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{KEY}\n"));

    // Not a public key: nothing is written.
    assert!(
        fs.authorize_key("ssh-ed25519 AAAA\nssh-rsa BBBB")
            .await
            .is_err()
    );
    assert_eq!(
        fs.authorize_key("-----BEGIN OPENSSH PRIVATE KEY-----")
            .await,
        Err(SftpError::NotPublicKey),
        "a bad local key isn't the server refusing"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{KEY}\n"));
}

#[tokio::test]
async fn existing_keys_are_kept_and_the_new_one_appended() {
    let root = folder("append");
    std::fs::create_dir(root.join(".ssh")).unwrap();
    let file = root.join(".ssh/authorized_keys");
    // No trailing newline, a comment, and options on a line: all kept as is.
    let before = format!("# work\nfrom=\"10.0.0.0/8\" {OTHER}");
    std::fs::write(&file, &before).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    }
    let (_server, _connection, fs) = open(&root).await;

    assert_eq!(fs.authorize_key(KEY).await, Ok(Authorized::Added));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("{before}\n{KEY}\n")
    );
    #[cfg(unix)]
    assert_eq!(mode(&file), 0o640, "an existing file's mode is left alone");

    // A key behind options counts as already there.
    assert_eq!(fs.authorize_key(OTHER).await, Ok(Authorized::AlreadyThere));
}

#[tokio::test]
async fn a_dot_ssh_that_isnt_a_folder_is_left_alone() {
    let root = folder("notdir");
    std::fs::write(root.join(".ssh"), "odd").unwrap();
    let (_server, _connection, fs) = open(&root).await;
    assert!(fs.authorize_key(KEY).await.is_err());
    assert_eq!(std::fs::read_to_string(root.join(".ssh")).unwrap(), "odd");
}
