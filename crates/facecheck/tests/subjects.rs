mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use common::{TestDb, body_json, post_images, send};
use facecheck::services::client::create_client;
use facecheck_core::fake::fake_image;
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
    async fn enroll(&self, external_id: &str, payloads: &[&str]) -> Response<Body> {
        self.enroll_as(&self.key, external_id, payloads).await
    }

    async fn enroll_as(&self, key: &str, external_id: &str, payloads: &[&str]) -> Response<Body> {
        let images: Vec<Vec<u8>> = payloads.iter().map(|p| fake_image(p)).collect();
        let parts: Vec<(&str, &[u8])> = images.iter().map(|i| ("images", i.as_slice())).collect();
        post_images(
            &self.app,
            &format!("/v1/subjects/{external_id}/enroll"),
            Some(key),
            &parts,
            &[],
        )
        .await
    }

    async fn check(
        &self,
        external_id: &str,
        payload: &str,
        headers: &[(&str, &str)],
    ) -> Response<Body> {
        post_images(
            &self.app,
            &format!("/v1/subjects/{external_id}/verify"),
            Some(&self.key),
            &[("image", &fake_image(payload))],
            headers,
        )
        .await
    }

    async fn delete(&self, key: &str, external_id: &str) -> Response<Body> {
        send(
            &self.app,
            Request::delete(format!("/v1/subjects/{external_id}"))
                .header("x-api-key", key)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }
}

async fn ok_json(response: Response<Body>) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    body_json(response).await
}

#[tokio::test]
async fn enroll_creates_then_replaces() {
    let Some(s) = setup().await else { return };
    let first = ok_json(s.enroll("alice", &["vec:0;a1", "vec:20;a2"]).await).await;
    assert_eq!(first["created"], true);
    assert_eq!(first["external_id"], "alice");
    assert_eq!(first["templates"].as_array().unwrap().len(), 2);
    let template = &first["templates"][0];
    assert!(template["id"].is_string() && template["quality_score"].is_number());
    assert_eq!(template["model_name"], "fake");
    assert_eq!(template["model_version"], "1");

    let second = ok_json(s.enroll("alice", &["vec:5;b1"]).await).await;
    assert_eq!(second["created"], false);
    assert_eq!(second["subject_id"], first["subject_id"]);
    assert_eq!(second["templates"].as_array().unwrap().len(), 1);

    assert_eq!(s.count("SELECT count(*) FROM subjects").await, 1);
    assert_eq!(s.count("SELECT count(*) FROM face_templates").await, 1);
    let stored: Vec<u8> = sqlx::query_scalar("SELECT embedding FROM face_templates")
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(stored.len(), 512);
}

#[tokio::test]
async fn enroll_validates_input() {
    let Some(s) = setup().await else { return };
    let none = s.enroll("alice", &[]).await;
    assert_eq!(none.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body_json(none).await["error"]["details"]["errors"][0]["field"],
        "images"
    );

    let six = s
        .enroll(
            "alice",
            &[
                "vec:0;1", "vec:0;2", "vec:0;3", "vec:0;4", "vec:0;5", "vec:0;6",
            ],
        )
        .await;
    assert_eq!(six.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let five = s
        .enroll(
            "alice",
            &["vec:0;1", "vec:0;2", "vec:0;3", "vec:0;4", "vec:0;5"],
        )
        .await;
    assert_eq!(five.status(), StatusCode::OK);

    let long = "x".repeat(256);
    assert_eq!(
        s.enroll(&long, &["vec:0"]).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let longest = "x".repeat(255);
    assert_eq!(
        s.enroll(&longest, &["vec:0"]).await.status(),
        StatusCode::OK
    );

    let junk = post_images(
        &s.app,
        "/v1/subjects/bob/enroll",
        Some(&s.key),
        &[("images", b"not an image")],
        &[],
    )
    .await;
    assert_eq!(junk.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(junk).await["error"]["details"]["image"], 1);

    let unauthorized = post_images(
        &s.app,
        "/v1/subjects/bob/enroll",
        None,
        &[("images", &fake_image("vec:0"))],
        &[],
    )
    .await;
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn one_bad_photo_saves_nothing() {
    let Some(s) = setup().await else { return };
    let response = s
        .enroll("alice", &["vec:0;ok", "faces:0;none", "vec:0;ok2"])
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "no_face");
    assert_eq!(body["error"]["details"]["image"], 2);
    assert_eq!(s.count("SELECT count(*) FROM subjects").await, 0);
    assert_eq!(s.count("SELECT count(*) FROM face_templates").await, 0);

    // A failed re-enroll leaves the old photos alone.
    assert_eq!(
        s.enroll("alice", &["vec:0;good"]).await.status(),
        StatusCode::OK
    );
    let again = s.enroll("alice", &["lowq;bad"]).await;
    assert_eq!(again.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(s.count("SELECT count(*) FROM face_templates").await, 1);
}

#[tokio::test]
async fn concurrent_enrolls_do_not_mix_templates() {
    let Some(s) = setup().await else { return };
    let (a, b) = tokio::join!(
        s.enroll("alice", &["vec:0;a1;sleep:100", "vec:1;a2;sleep:100"]),
        s.enroll(
            "alice",
            &[
                "vec:2;b1;sleep:100",
                "vec:3;b2;sleep:100",
                "vec:4;b3;sleep:100"
            ]
        ),
    );
    let (a, b) = (ok_json(a).await, ok_json(b).await);
    assert_ne!(
        a["created"], b["created"],
        "exactly one of them creates the subject"
    );
    assert_eq!(a["subject_id"], b["subject_id"]);
    assert_eq!(s.count("SELECT count(*) FROM subjects").await, 1);

    let stored: Vec<String> = sqlx::query("SELECT id::text AS id FROM face_templates")
        .fetch_all(&s.db.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get("id"))
        .collect();
    let ids = |v: &Value| -> Vec<String> {
        v["templates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let mut stored_sorted = stored.clone();
    stored_sorted.sort();
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    assert!(
        stored_sorted == sorted(ids(&a)) || stored_sorted == sorted(ids(&b)),
        "the templates are those of one enrollment: {stored:?}"
    );
}

#[tokio::test]
async fn check_uses_the_best_template() {
    let Some(s) = setup().await else { return };
    ok_json(s.enroll("alice", &["vec:0;a1", "vec:40;a2"]).await).await;

    let body = ok_json(s.check("alice", "vec:10;probe", &[]).await).await;
    let expected = 10f64.to_radians().cos(); // closer to the first photo than to the second (30 deg)
    assert!(
        (body["score"].as_f64().unwrap() - expected).abs() < 1e-4,
        "{body}"
    );
    assert_eq!(body["decision"], "match");
    assert_eq!(body["templates_compared"], 2);
    assert!(body["subject_id"].is_string() && body["id"].is_string());

    let far = ok_json(s.check("alice", "vec:130;probe", &[]).await).await;
    assert_eq!(far["decision"], "no_match");

    let row = sqlx::query("SELECT type, status, image2_sha256, subject_id FROM verifications ORDER BY created_at LIMIT 1")
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("type"), "subject");
    assert_eq!(row.get::<String, _>("status"), "success");
    assert!(row.get::<Option<String>, _>("image2_sha256").is_none());
    assert!(row.get::<Option<uuid::Uuid>, _>("subject_id").is_some());
}

#[tokio::test]
async fn unknown_subject_is_recorded() {
    let Some(s) = setup().await else { return };
    let response = s.check("nobody", "vec:0", &[]).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_json(response).await["error"]["code"],
        "subject_not_found"
    );
    let row = sqlx::query("SELECT status, error_code, subject_id FROM verifications")
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("status"), "error");
    assert_eq!(row.get::<String, _>("error_code"), "subject_not_found");
    assert!(row.get::<Option<uuid::Uuid>, _>("subject_id").is_none());
}

#[tokio::test]
async fn face_problems_in_the_probe_are_recorded_with_the_subject() {
    let Some(s) = setup().await else { return };
    ok_json(s.enroll("alice", &["vec:0"]).await).await;
    let response = s.check("alice", "faces:0;empty", &[]).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let row = sqlx::query("SELECT status, error_code, subject_id FROM verifications")
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("status"), "no_face");
    assert!(row.get::<Option<uuid::Uuid>, _>("subject_id").is_some());
}

#[tokio::test]
async fn templates_of_another_model_are_not_compared() {
    let Some(s) = setup().await else { return };
    ok_json(s.enroll("alice", &["vec:0"]).await).await;
    sqlx::query("UPDATE face_templates SET model_name = 'old', model_version = '9'")
        .execute(&s.db.pool)
        .await
        .unwrap();
    let response = s.check("alice", "vec:0;probe", &[]).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "model_mismatch");
    assert_eq!(body["error"]["details"]["current_model"], "fake:1");
    assert_eq!(
        body["error"]["details"]["enrolled_models"],
        serde_json::json!(["old:9"])
    );
    let row = sqlx::query("SELECT status, error_code FROM verifications")
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("error_code"), "model_mismatch");
    assert_eq!(row.get::<String, _>("status"), "error");
}

#[tokio::test]
async fn delete_forgets_the_person_but_keeps_the_records() {
    let Some(s) = setup().await else { return };
    ok_json(s.enroll("alice", &["vec:0"]).await).await;
    ok_json(s.check("alice", "vec:0;probe", &[]).await).await;

    assert_eq!(
        s.delete(&s.key, "alice").await.status(),
        StatusCode::NO_CONTENT
    );
    let again = s.delete(&s.key, "alice").await;
    assert_eq!(again.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(again).await["error"]["code"], "subject_not_found");

    assert_eq!(s.count("SELECT count(*) FROM face_templates").await, 0);
    assert_eq!(s.count("SELECT count(*) FROM verifications").await, 1);
    assert_eq!(
        s.count("SELECT count(*) FROM subjects WHERE deleted_at IS NOT NULL")
            .await,
        1
    );
    assert_eq!(
        s.check("alice", "vec:0;probe2", &[]).await.status(),
        StatusCode::NOT_FOUND
    );

    // The same external id can be enrolled again as a new subject.
    let again = ok_json(s.enroll("alice", &["vec:0;new"]).await).await;
    assert_eq!(again["created"], true);
}

#[tokio::test]
async fn people_belong_to_their_client() {
    let Some(s) = setup().await else { return };
    let (_, other_key) = create_client(&s.db.pool, "other").await.unwrap();
    ok_json(s.enroll("alice", &["vec:0"]).await).await;

    assert_eq!(
        s.delete(&other_key, "alice").await.status(),
        StatusCode::NOT_FOUND
    );
    // The other client can use the same external id for somebody else.
    let theirs = ok_json(s.enroll_as(&other_key, "alice", &["vec:90"]).await).await;
    assert_eq!(theirs["created"], true);
    assert_eq!(s.count("SELECT count(*) FROM subjects").await, 2);
}

#[tokio::test]
async fn subject_checks_are_idempotent() {
    let Some(s) = setup().await else { return };
    ok_json(s.enroll("alice", &["vec:0"]).await).await;
    let headers = [("idempotency-key", "check-1")];
    let first = s.check("alice", "vec:10;probe", &headers).await;
    assert_eq!(first.status(), StatusCode::OK);
    let first = body_json(first).await;
    assert_eq!(first["templates_compared"], 1);

    let replay = s.check("alice", "vec:10;probe", &headers).await;
    assert_eq!(replay.headers()["idempotent-replayed"], "true");
    let replay = body_json(replay).await;
    assert_eq!(replay["id"], first["id"]);
    assert_eq!(replay["subject_id"], first["subject_id"]);
    assert!(replay["templates_compared"].is_null());
    assert_eq!(s.count("SELECT count(*) FROM verifications").await, 1);

    let other = s.check("alice", "vec:99;different", &headers).await;
    assert_eq!(other.status(), StatusCode::CONFLICT);

    // The same key used for the pair endpoint is a different kind of request.
    let img = fake_image("vec:10;probe");
    let pair = post_images(
        &s.app,
        "/v1/verify",
        Some(&s.key),
        &[("image1", &img), ("image2", &img)],
        &headers,
    )
    .await;
    assert_eq!(pair.status(), StatusCode::CONFLICT);
}
