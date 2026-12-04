mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use common::{TestDb, body_json, post_images};
use facecheck::engine_pool::{EngineFactory, EnginePool, PoolLimits};
use facecheck::services::client::create_client;
use facecheck::state::AppState;
use facecheck_core::FaceEngine;
use facecheck_core::fake::{FakeEngine, fake_image};
use serde_json::Value;
use sqlx::Row;

struct Setup {
    db: TestDb,
    app: Router,
    key: String,
}

async fn setup_with(tweak: impl FnOnce(&mut TestDb)) -> Option<Setup> {
    let mut db = TestDb::create().await?;
    tweak(&mut db);
    let (_, key) = create_client(&db.pool, "tester").await.unwrap();
    let app = db.app();
    Some(Setup { db, app, key })
}

async fn setup() -> Option<Setup> {
    setup_with(|_| {}).await
}

impl Setup {
    async fn verify(
        &self,
        a: &[u8],
        b: &[u8],
        headers: &[(&str, &str)],
    ) -> axum::http::Response<axum::body::Body> {
        post_images(
            &self.app,
            "/v1/verify",
            Some(&self.key),
            &[("image1", a), ("image2", b)],
            headers,
        )
        .await
    }

    async fn rows(&self) -> Vec<(String, String, Option<String>)> {
        sqlx::query("SELECT type, status, error_code FROM verifications ORDER BY created_at, id")
            .fetch_all(&self.db.pool)
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get("type"), r.get("status"), r.get("error_code")))
            .collect()
    }
}

#[tokio::test]
async fn decision_zones() {
    let Some(s) = setup().await else { return };
    // The fake embedding of "vec:<deg>" makes the score the cosine of the angle difference.
    let cases = [
        ("vec:0;a", "vec:0;b", "match", true),
        ("vec:0;a", "vec:70;b", "review", false), // cos 70 deg = 0.342, within the margin
        ("vec:0;a", "vec:90;b", "no_match", false),
    ];
    for (a, b, decision, is_match) in cases {
        let response = s.verify(&fake_image(a), &fake_image(b), &[]).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key("idempotent-replayed"));
        let body = body_json(response).await;
        assert_eq!(body["decision"], decision, "{body}");
        assert_eq!(body["is_match"], is_match);
        assert_eq!(body["threshold"], 0.363);
        assert_eq!(body["model_name"], "fake");
        assert_eq!(body["model_version"], "1");
        assert!(
            body["id"].is_string() && body["duration_ms"].is_number() && body["score"].is_number()
        );
    }
    let rows = s.rows().await;
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|r| r.0 == "pair" && r.1 == "success" && r.2.is_none())
    );
}

#[tokio::test]
async fn face_problems_are_reported_and_recorded() {
    let Some(s) = setup().await else { return };
    let good = fake_image("vec:0;good");

    let no_face = s.verify(&good, &fake_image("faces:0;x"), &[]).await;
    assert_eq!(no_face.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(no_face).await;
    assert_eq!(body["error"]["code"], "no_face");
    assert_eq!(body["error"]["details"]["image"], 2);

    let multi = s.verify(&fake_image("faces:2;x"), &good, &[]).await;
    assert_eq!(multi.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(multi).await;
    assert_eq!(body["error"]["code"], "multiple_faces");
    assert_eq!(body["error"]["details"]["faces"], 2);
    assert_eq!(body["error"]["details"]["image"], 1);

    let low = s.verify(&good, &fake_image("lowq;x"), &[]).await;
    assert_eq!(low.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(low).await;
    assert_eq!(body["error"]["code"], "low_quality");
    assert_eq!(body["error"]["details"]["reasons"][0], "blurry");
    assert!(body["error"]["details"]["metrics"].is_object());
    assert_eq!(body["error"]["details"]["image"], 2);

    let rows = s.rows().await;
    let statuses: Vec<(&str, Option<&str>)> = rows
        .iter()
        .map(|r| (r.1.as_str(), r.2.as_deref()))
        .collect();
    assert_eq!(
        statuses,
        [
            ("no_face", Some("no_face")),
            ("multiple_faces", Some("multiple_faces")),
            ("low_quality", Some("low_quality")),
        ]
    );
}

#[tokio::test]
async fn other_file_types_are_refused_and_recorded() {
    let Some(s) = setup().await else { return };
    let response = s
        .verify(&fake_image("vec:0"), b"GIF89a-not-allowed", &[])
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "invalid_image");
    assert_eq!(
        body["error"]["message"],
        "Only JPEG and PNG images are accepted"
    );
    assert_eq!(body["error"]["details"]["image"], 2);
    assert_eq!(
        s.rows().await,
        [("pair".into(), "error".into(), Some("invalid_image".into()))]
    );
}

#[tokio::test]
async fn request_problems_are_not_recorded() {
    let Some(s) = setup().await else { return };
    let img = fake_image("vec:0");

    let no_key = post_images(
        &s.app,
        "/v1/verify",
        None,
        &[("image1", &img), ("image2", &img)],
        &[],
    )
    .await;
    assert_eq!(no_key.status(), StatusCode::UNAUTHORIZED);

    let missing = post_images(&s.app, "/v1/verify", Some(&s.key), &[("image1", &img)], &[]).await;
    assert_eq!(missing.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(missing).await;
    assert_eq!(body["error"]["code"], "validation_error");
    assert_eq!(body["error"]["details"]["errors"][0]["field"], "image2");

    let bad_key = s.verify(&img, &img, &[("idempotency-key", "")]).await;
    assert_eq!(bad_key.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let long_key = "k".repeat(256);
    let too_long = s
        .verify(&img, &img, &[("idempotency-key", long_key.as_str())])
        .await;
    assert_eq!(too_long.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let json_body = common::send(
        &s.app,
        axum::http::Request::post("/v1/verify")
            .header("x-api-key", &s.key)
            .header("content-type", "application/json")
            .body(axum::body::Body::from("{}"))
            .unwrap(),
    )
    .await;
    assert_eq!(json_body.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let mut huge = fake_image("vec:0");
    huge.resize(1024 * 1024 + 1, b' ');
    let too_big = s.verify(&huge, &img, &[]).await;
    assert_eq!(too_big.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = body_json(too_big).await;
    assert_eq!(body["error"]["code"], "payload_too_large");
    assert_eq!(body["error"]["details"]["limit_bytes"], 1024 * 1024);

    assert!(s.rows().await.is_empty());
}

#[tokio::test]
async fn idempotent_replay_returns_the_first_result() {
    let Some(s) = setup().await else { return };
    let (a, b) = (fake_image("vec:0;a"), fake_image("vec:30;b"));
    let headers = [("idempotency-key", "order-1")];

    let first = s.verify(&a, &b, &headers).await;
    assert_eq!(first.status(), StatusCode::OK);
    assert!(!first.headers().contains_key("idempotent-replayed"));
    let first = body_json(first).await;

    let again = s.verify(&a, &b, &headers).await;
    assert_eq!(again.status(), StatusCode::OK);
    assert_eq!(again.headers()["idempotent-replayed"], "true");
    assert_eq!(body_json(again).await, first);
    assert_eq!(s.rows().await.len(), 1);

    let other = s.verify(&a, &fake_image("vec:99;other"), &headers).await;
    assert_eq!(other.status(), StatusCode::CONFLICT);
    assert_eq!(
        body_json(other).await["error"]["code"],
        "idempotency_conflict"
    );

    // Another client may reuse the same key.
    let (_, other_key) = create_client(&s.db.pool, "other").await.unwrap();
    let theirs = post_images(
        &s.app,
        "/v1/verify",
        Some(&other_key),
        &[("image1", &a), ("image2", &b)],
        &headers,
    )
    .await;
    assert_eq!(theirs.status(), StatusCode::OK);
    assert!(!theirs.headers().contains_key("idempotent-replayed"));
}

#[tokio::test]
async fn failed_requests_replay_their_error() {
    let Some(s) = setup().await else { return };
    let (good, bad) = (fake_image("vec:0;a"), fake_image("faces:0;b"));
    let headers = [("idempotency-key", "will-fail")];

    let first = s.verify(&good, &bad, &headers).await;
    assert_eq!(first.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let replay = s.verify(&good, &bad, &headers).await;
    assert_eq!(replay.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(replay.headers()["idempotent-replayed"], "true");
    let body: Value = body_json(replay).await;
    assert_eq!(body["error"]["code"], "no_face");
    assert_eq!(body["error"]["details"]["replayed"], true);
    assert!(body["error"]["details"]["verification_id"].is_string());
    assert_eq!(s.rows().await.len(), 1);
}

#[tokio::test]
async fn concurrent_requests_with_one_key_store_one_verification() {
    let Some(s) = setup().await else { return };
    let (a, b) = (
        fake_image("vec:0;race-a;sleep:150"),
        fake_image("vec:10;race-b"),
    );
    let headers = [("idempotency-key", "race")];
    let (r1, r2) = tokio::join!(s.verify(&a, &b, &headers), s.verify(&a, &b, &headers));
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(r2.status(), StatusCode::OK);
    let replayed = [
        r1.headers().contains_key("idempotent-replayed"),
        r2.headers().contains_key("idempotent-replayed"),
    ];
    assert_eq!(
        replayed.iter().filter(|r| **r).count(),
        1,
        "exactly one is a replay"
    );
    let (b1, b2) = (body_json(r1).await, body_json(r2).await);
    assert_eq!(b1["id"], b2["id"]);
    assert_eq!(s.rows().await.len(), 1);
}

#[tokio::test]
async fn detect_lists_faces_and_stores_nothing() {
    let Some(s) = setup().await else { return };
    let response = post_images(
        &s.app,
        "/v1/detect",
        Some(&s.key),
        &[("image", &fake_image("faces:2"))],
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let faces = body["faces"].as_array().unwrap();
    assert_eq!(faces.len(), 2);
    for key in ["x", "y", "width", "height"] {
        assert!(faces[0]["bbox"][key].is_number());
    }
    assert!(faces[0]["detection_score"].is_number());
    assert_eq!(faces[0]["quality"]["ok"], true);
    assert!(
        faces[0]["quality"]["reasons"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(faces[0]["quality"]["metrics"].is_object());
    assert_eq!(body["model_name"], "fake");

    let none = post_images(
        &s.app,
        "/v1/detect",
        Some(&s.key),
        &[("image", &fake_image("nothing"))],
        &[],
    )
    .await;
    assert_eq!(none.status(), StatusCode::OK);
    assert_eq!(body_json(none).await["faces"].as_array().unwrap().len(), 0);

    let junk = post_images(
        &s.app,
        "/v1/detect",
        Some(&s.key),
        &[("image", b"%PDF-1.7")],
        &[],
    )
    .await;
    assert_eq!(junk.status(), StatusCode::BAD_REQUEST);

    let unauthorized = post_images(
        &s.app,
        "/v1/detect",
        None,
        &[("image", &fake_image("vec:0"))],
        &[],
    )
    .await;
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    assert!(s.rows().await.is_empty());
}

#[tokio::test]
async fn full_queue_answers_503_without_recording() {
    let Some(s) = setup_with(|db| {
        db.config.workers = 1;
        db.config.max_queue = 1;
    })
    .await
    else {
        return;
    };
    let slow = |tag: &str| fake_image(&format!("vec:0;{tag};sleep:400"));
    let (a1, a2) = (slow("a1"), slow("a2"));
    let (b1, b2) = (slow("b1"), slow("b2"));
    let (c1, c2) = (fake_image("vec:0;c1"), fake_image("vec:0;c2"));

    let run_a = tokio::spawn({
        let (app, key) = (s.app.clone(), s.key.clone());
        async move {
            post_images(
                &app,
                "/v1/verify",
                Some(&key),
                &[("image1", &a1), ("image2", &a2)],
                &[],
            )
            .await
            .status()
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await; // A is running
    let run_b = tokio::spawn({
        let (app, key) = (s.app.clone(), s.key.clone());
        async move {
            post_images(
                &app,
                "/v1/verify",
                Some(&key),
                &[("image1", &b1), ("image2", &b2)],
                &[],
            )
            .await
            .status()
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await; // B is waiting

    let busy = s.verify(&c1, &c2, &[]).await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(busy.headers()["retry-after"], "1");
    assert_eq!(body_json(busy).await["error"]["code"], "server_busy");

    assert_eq!(run_a.await.unwrap(), StatusCode::OK);
    assert_eq!(run_b.await.unwrap(), StatusCode::OK);
    assert_eq!(
        s.rows().await.len(),
        2,
        "the refused request left no record"
    );
}

#[tokio::test]
async fn byte_limit_applies_only_when_something_else_is_running() {
    let Some(s) = setup_with(|db| {
        db.config.workers = 2;
        db.config.max_queue_mb = 1;
    })
    .await
    else {
        return;
    };
    let padded = |payload: &str, size: usize| {
        let mut data = fake_image(payload);
        data.resize(size, b' ');
        data
    };
    // Together 1.8 MiB, above the 1 MiB limit, but alone it is always accepted.
    let (big1, big2) = (
        padded("vec:0;big1;sleep:300", 900 * 1024),
        padded("vec:0;big2", 900 * 1024),
    );
    let solo = s.verify(&big1, &big2, &[]).await;
    assert_eq!(solo.status(), StatusCode::OK);

    let running = tokio::spawn({
        let (app, key) = (s.app.clone(), s.key.clone());
        async move {
            post_images(
                &app,
                "/v1/verify",
                Some(&key),
                &[("image1", &big1), ("image2", &big2)],
                &[],
            )
            .await
            .status()
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (small1, small2) = (
        padded("vec:0;s1", 300 * 1024),
        padded("vec:0;s2", 300 * 1024),
    );
    let refused = s.verify(&small1, &small2, &[]).await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(running.await.unwrap(), StatusCode::OK);

    let later = s.verify(&small1, &small2, &[]).await;
    assert_eq!(later.status(), StatusCode::OK);
}

#[tokio::test]
async fn engine_recovers_after_a_panic() {
    let Some(mut s) = setup().await else { return };
    let created = Arc::new(AtomicUsize::new(0));
    let counter = created.clone();
    let factory: EngineFactory = Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeEngine) as Box<dyn FaceEngine>)
    });
    s.db.config.workers = 1;
    let pool = EnginePool::start(
        1,
        PoolLimits {
            max_queue: 10,
            max_bytes: 10 << 20,
        },
        factory,
    )
    .unwrap();
    s.app = facecheck::routes::app(AppState::new(s.db.pool.clone(), s.db.config.clone(), pool));
    assert_eq!(created.load(Ordering::SeqCst), 1);

    let crash = s
        .verify(&fake_image("vec:0;panic"), &fake_image("vec:0;x"), &[])
        .await;
    assert_eq!(crash.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = body_json(crash).await;
    assert_eq!(body["error"]["code"], "internal_error");
    assert_eq!(body["error"]["message"], "Internal server error");

    let next = s
        .verify(&fake_image("vec:0;y"), &fake_image("vec:0;z"), &[])
        .await;
    assert_eq!(next.status(), StatusCode::OK);
    assert_eq!(
        created.load(Ordering::SeqCst),
        2,
        "the engine was recreated once"
    );

    let ready = common::get(&s.app, "/health/ready").await;
    assert_eq!(ready.status(), StatusCode::OK);
}
