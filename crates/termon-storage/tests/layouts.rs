use termon_storage::Database;

#[tokio::test]
async fn the_layout_is_one_replaceable_document() {
    let db = Database::open_in_memory().await.unwrap();
    let layouts = db.layouts();
    assert_eq!(layouts.load().await.unwrap(), None);
    layouts.save(r#"{"tabs":[]}"#).await.unwrap();
    layouts.save(r#"{"tabs":[1]}"#).await.unwrap();
    assert_eq!(
        layouts.load().await.unwrap().as_deref(),
        Some(r#"{"tabs":[1]}"#)
    );
    assert!(
        layouts.save("").await.is_err(),
        "the schema refuses empty documents"
    );
    assert!(
        layouts.save(&"x".repeat(70_000)).await.is_err(),
        "and huge ones"
    );
}
