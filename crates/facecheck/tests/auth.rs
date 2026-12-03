mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use common::{TestDb, body_json, send};
use facecheck::auth::AuthClient;
use facecheck::config::Secret;
use facecheck::services::client::create_client;
use serde_json::{Value, json};

const ADMIN_KEY: &str = "0123456789abcdef0123456789abcdef-admin";

/// Standard routes plus `GET /_t/me`, which only works for an authenticated client.
fn app(db: &TestDb) -> Router {
    let probe = Router::new()
        .route(
            "/_t/me",
            get(|client: AuthClient| async move { client.name }),
        )
        .with_state(db.state());
    let router = facecheck::routes::routes(db.state()).merge(probe);
    facecheck::routes::with_middleware(router, db.config.max_body_bytes())
}

fn with_admin(db: &mut TestDb) {
    db.config.admin_api_key = Some(Secret::new(ADMIN_KEY));
}

async fn me(app: &Router, key: Option<&str>) -> axum::http::Response<Body> {
    let mut request = Request::get("/_t/me");
    if let Some(key) = key {
        request = request.header("x-api-key", key);
    }
    send(app, request.body(Body::empty()).unwrap()).await
}

async fn admin(
    app: &Router,
    method: &str,
    uri: &str,
    key: Option<&str>,
    body: Option<Value>,
) -> axum::http::Response<Body> {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(key) = key {
        request = request.header("x-admin-key", key);
    }
    let body = match body {
        Some(value) => {
            request = request.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    send(app, request.body(body).unwrap()).await
}

async fn assert_error(
    response: axum::http::Response<Body>,
    status: StatusCode,
    code: &str,
) -> Value {
    assert_eq!(response.status(), status);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], code, "{body}");
    body
}

#[tokio::test]
async fn api_key_is_required_and_checked() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let app = app(&db);
    let (_, key) = create_client(&db.pool, "acme").await.unwrap();

    assert_error(
        me(&app, None).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert_error(
        me(&app, Some("")).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert_error(
        me(&app, Some("fva_wrong")).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;

    let ok = me(&app, Some(&key)).await;
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(common::body_bytes(ok).await, b"acme");
}

#[tokio::test]
async fn inactive_client_is_rejected() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let app = app(&db);
    let (client, key) = create_client(&db.pool, "acme").await.unwrap();
    sqlx::query("UPDATE api_clients SET is_active = false WHERE id = $1")
        .bind(client.id)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_error(
        me(&app, Some(&key)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
}

#[tokio::test]
async fn admin_api_is_hidden_without_a_configured_key() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    db.config.admin_api_key = None;
    let app = app(&db);
    for key in [None, Some(ADMIN_KEY)] {
        let response = admin(&app, "GET", "/v1/admin/clients", key, None).await;
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    }
}

#[tokio::test]
async fn admin_key_is_checked() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    with_admin(&mut db);
    let app = app(&db);
    for key in [
        None,
        Some(""),
        Some("wrong"),
        Some("0123456789abcdef0123456789abcdef-admiN"),
    ] {
        let response = admin(&app, "GET", "/v1/admin/clients", key, None).await;
        assert_error(response, StatusCode::UNAUTHORIZED, "unauthorized").await;
    }
    let ok = admin(&app, "GET", "/v1/admin/clients", Some(ADMIN_KEY), None).await;
    assert_eq!(ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_creates_lists_and_the_key_works() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    with_admin(&mut db);
    let app = app(&db);

    let response = admin(
        &app,
        "POST",
        "/v1/admin/clients",
        Some(ADMIN_KEY),
        Some(json!({"name": "Acme"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = body_json(response).await;
    let key = created["api_key"].as_str().unwrap().to_owned();
    assert_eq!(key.len(), 47);
    assert_eq!(created["name"], "Acme");
    assert_eq!(created["is_active"], true);
    assert!(created["id"].is_string() && created["created_at"].is_string());

    let listed =
        body_json(admin(&app, "GET", "/v1/admin/clients", Some(ADMIN_KEY), None).await).await;
    let items = listed.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], created["id"]);
    assert!(
        items[0].get("api_key").is_none(),
        "the key must not be shown again"
    );

    assert_eq!(me(&app, Some(&key)).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_input_is_validated() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    with_admin(&mut db);
    let app = app(&db);
    for body in [
        json!({"name": ""}),
        json!({"name": "   "}),
        json!({"name": "x".repeat(121)}),
    ] {
        let response = admin(
            &app,
            "POST",
            "/v1/admin/clients",
            Some(ADMIN_KEY),
            Some(body),
        )
        .await;
        let error = assert_error(
            response,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
        )
        .await;
        assert_eq!(error["error"]["details"]["errors"][0]["field"], "name");
    }
    let wrong_shape = admin(
        &app,
        "POST",
        "/v1/admin/clients",
        Some(ADMIN_KEY),
        Some(json!({"nope": 1})),
    )
    .await;
    assert_error(
        wrong_shape,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    )
    .await;

    let not_json = send(
        &app,
        Request::post("/v1/admin/clients")
            .header("x-admin-key", ADMIN_KEY)
            .header("content-type", "application/json")
            .body(Body::from("{broken"))
            .unwrap(),
    )
    .await;
    assert_error(
        not_json,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_error",
    )
    .await;
}

#[tokio::test]
async fn admin_can_deactivate_and_reactivate() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    with_admin(&mut db);
    let app = app(&db);
    let (client, key) = create_client(&db.pool, "acme").await.unwrap();
    let uri = format!("/v1/admin/clients/{}", client.id);

    let off = admin(
        &app,
        "PATCH",
        &uri,
        Some(ADMIN_KEY),
        Some(json!({"is_active": false})),
    )
    .await;
    assert_eq!(off.status(), StatusCode::OK);
    assert_eq!(body_json(off).await["is_active"], false);
    assert_error(
        me(&app, Some(&key)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;

    let on = admin(
        &app,
        "PATCH",
        &uri,
        Some(ADMIN_KEY),
        Some(json!({"is_active": true})),
    )
    .await;
    assert_eq!(on.status(), StatusCode::OK);
    assert_eq!(me(&app, Some(&key)).await.status(), StatusCode::OK);

    let missing = format!("/v1/admin/clients/{}", uuid::Uuid::new_v4());
    let response = admin(
        &app,
        "PATCH",
        &missing,
        Some(ADMIN_KEY),
        Some(json!({"is_active": false})),
    )
    .await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;

    let bad_id = admin(
        &app,
        "PATCH",
        "/v1/admin/clients/not-a-uuid",
        Some(ADMIN_KEY),
        Some(json!({"is_active": false})),
    )
    .await;
    assert_error(bad_id, StatusCode::UNPROCESSABLE_ENTITY, "validation_error").await;
}

#[tokio::test]
async fn rotating_a_key_retires_the_old_one() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    with_admin(&mut db);
    let app = app(&db);
    let (client, old_key) = create_client(&db.pool, "acme").await.unwrap();
    let uri = format!("/v1/admin/clients/{}/rotate-key", client.id);

    let response = admin(&app, "POST", &uri, Some(ADMIN_KEY), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let rotated = body_json(response).await;
    let new_key = rotated["api_key"].as_str().unwrap();
    assert_ne!(new_key, old_key);

    assert_error(
        me(&app, Some(&old_key)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert_eq!(me(&app, Some(new_key)).await.status(), StatusCode::OK);

    let missing = format!("/v1/admin/clients/{}/rotate-key", uuid::Uuid::new_v4());
    assert_error(
        admin(&app, "POST", &missing, Some(ADMIN_KEY), None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    assert_error(
        admin(&app, "POST", &uri, None, None).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
}

#[tokio::test]
async fn rate_limit_applies_after_auth_and_per_client() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    db.config.rate_limit_per_minute = 2;
    let app = app(&db);
    let (_, key_a) = create_client(&db.pool, "a").await.unwrap();
    let (_, key_b) = create_client(&db.pool, "b").await.unwrap();

    // Failed authentication does not use up anyone's tokens.
    for _ in 0..5 {
        assert_eq!(
            me(&app, Some("wrong")).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(me(&app, Some(&key_a)).await.status(), StatusCode::OK);
    assert_eq!(me(&app, Some(&key_a)).await.status(), StatusCode::OK);

    let limited = me(&app, Some(&key_a)).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = limited.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(retry >= 1);
    let body = body_json(limited).await;
    assert_eq!(body["error"]["code"], "rate_limited");

    assert_eq!(me(&app, Some(&key_b)).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn rate_limit_zero_means_unlimited() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    db.config.rate_limit_per_minute = 0;
    let app = app(&db);
    let (_, key) = create_client(&db.pool, "a").await.unwrap();
    for _ in 0..50 {
        assert_eq!(me(&app, Some(&key)).await.status(), StatusCode::OK);
    }
}
