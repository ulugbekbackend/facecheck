mod common;

use common::TestDb;
use facecheck::services::client::{create_client, hash_api_key};
use sqlx::Row;

#[tokio::test]
async fn migration_creates_all_tables() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let rows = sqlx::query(
        "SELECT table_name FROM information_schema.tables WHERE table_schema = 'public'",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let names: Vec<String> = rows.iter().map(|r| r.get("table_name")).collect();
    for table in ["api_clients", "subjects", "face_templates", "verifications"] {
        assert!(
            names.iter().any(|n| n == table),
            "missing {table}: {names:?}"
        );
    }
}

#[tokio::test]
async fn create_client_stores_only_the_hash() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let (client, key) = create_client(&db.pool, "  Acme  ").await.unwrap();
    assert_eq!(client.name, "Acme");
    assert!(client.is_active);
    assert_eq!(key.len(), 47);
    assert!(key.starts_with("fva_"));

    let stored: String = sqlx::query_scalar("SELECT api_key_hash FROM api_clients WHERE id = $1")
        .bind(client.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(stored, hash_api_key(&key));
    assert_ne!(stored, key);
}

#[tokio::test]
async fn client_name_is_validated() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    assert!(create_client(&db.pool, "   ").await.is_err());
    assert!(create_client(&db.pool, &"x".repeat(121)).await.is_err());
    assert!(create_client(&db.pool, &"x".repeat(120)).await.is_ok());
}
