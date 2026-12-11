use termon_storage::{Database, StorageError};

#[tokio::test]
async fn a_trusted_key_is_never_silently_replaced() {
    let db = Database::open_in_memory().await.unwrap();
    let repo = db.known_hosts();
    assert_eq!(repo.get("Example.COM", 22).await.unwrap(), None);

    let saved = repo
        .trust(
            "Example.COM",
            22,
            "ssh-ed25519",
            "ssh-ed25519 AAAA1",
            "SHA256:one",
        )
        .await
        .unwrap();
    assert_eq!(saved.host, "example.com");
    assert_eq!(
        repo.get("example.com", 22).await.unwrap(),
        Some(saved.clone())
    );
    assert_eq!(
        repo.get("example.com", 2222).await.unwrap(),
        None,
        "ports are separate"
    );

    // Trusting the same key again is a no-op; a different one is refused.
    repo.trust(
        "example.com",
        22,
        "ssh-ed25519",
        "ssh-ed25519 AAAA1",
        "SHA256:one",
    )
    .await
    .unwrap();
    let err = repo
        .trust("example.com", 22, "ssh-rsa", "ssh-rsa BBBB", "SHA256:two")
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::HostKeyExists), "{err:?}");
    assert_eq!(
        repo.get("example.com", 22)
            .await
            .unwrap()
            .unwrap()
            .fingerprint,
        "SHA256:one"
    );

    assert!(repo.remove("EXAMPLE.com", 22).await.unwrap());
    assert!(!repo.remove("example.com", 22).await.unwrap());
    assert!(repo.list().await.unwrap().is_empty());
}
