mod common;

use axum::http::StatusCode;
use common::{TestDb, body_json, get};

#[tokio::test]
async fn live_needs_nothing() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let response = get(&db.app(), "/health/live").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_json(response).await,
        serde_json::json!({ "status": "ok" })
    );
}

#[tokio::test]
async fn ready_reports_the_model() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let response = get(&db.app(), "/health/ready").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["status"], "ok");
    assert_eq!(body["model_name"], "test-model");
    assert_eq!(body["model_version"], "1");
}

#[tokio::test]
async fn ready_hides_the_reason_when_the_database_is_down() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let app = db.app();
    db.pool.close().await;
    let response = get(&app, "/health/ready").await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()["retry-after"], "1");
    let text = String::from_utf8(common::body_bytes(response).await).unwrap();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"]["code"], "server_busy");
    assert_eq!(body["error"]["message"], "Service is not ready");
    let lowered = text.to_lowercase();
    assert!(
        !lowered.contains("pool") && !lowered.contains("database"),
        "{text}"
    );
}
