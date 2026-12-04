mod common;

use std::collections::HashSet;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use common::{TestDb, body_json, post_images, send};
use facecheck::services::client::create_client;
use facecheck_core::fake::fake_image;
use serde_json::Value;
use uuid::Uuid;

struct Setup {
    db: TestDb,
    app: Router,
    key: String,
    client_id: Uuid,
}

async fn setup() -> Option<Setup> {
    let db = TestDb::create().await?;
    let (client, key) = create_client(&db.pool, "tester").await.unwrap();
    let app = db.app();
    Some(Setup {
        db,
        app,
        key,
        client_id: client.id,
    })
}

impl Setup {
    async fn get(&self, uri: &str) -> Response<Body> {
        self.get_as(&self.key, uri).await
    }

    async fn get_as(&self, key: &str, uri: &str) -> Response<Body> {
        send(
            &self.app,
            Request::get(uri)
                .header("x-api-key", key)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    async fn list(&self, query: &str) -> Value {
        let response = self.get(&format!("/v1/verifications{query}")).await;
        assert_eq!(response.status(), StatusCode::OK, "{query}");
        body_json(response).await
    }

    async fn pair(&self, a: &[u8], b: &[u8]) -> Response<Body> {
        post_images(
            &self.app,
            "/v1/verify",
            Some(&self.key),
            &[("image1", a), ("image2", b)],
            &[],
        )
        .await
    }

    /// Inserts `count` verifications; the first `ties` of them share one timestamp.
    async fn insert_rows(&self, count: i32, ties: i32) {
        sqlx::query(
            "INSERT INTO verifications (id, client_id, type, status, duration_ms, created_at) \
             SELECT gen_random_uuid(), $1, 'pair', 'success', 1, \
                    CASE WHEN i <= $3 THEN timestamptz '2026-01-01 00:00:00+00' \
                         ELSE timestamptz '2026-01-01 00:00:00+00' + make_interval(secs => i) END \
             FROM generate_series(1, $2) AS i",
        )
        .bind(self.client_id)
        .bind(count)
        .bind(ties)
        .execute(&self.db.pool)
        .await
        .unwrap();
    }
}

fn ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn cursor_pages_do_not_repeat_or_skip() {
    let Some(s) = setup().await else { return };
    // 7 rows, 3 of which have exactly the same timestamp: the id breaks the tie.
    s.insert_rows(7, 3).await;

    let mut seen: Vec<String> = Vec::new();
    let mut pages = 0;
    let mut cursor: Option<String> = None;
    loop {
        let query = match &cursor {
            Some(c) => format!("?limit=3&cursor={c}"),
            None => "?limit=3".to_owned(),
        };
        let page = s.list(&query).await;
        seen.extend(ids(&page));
        pages += 1;
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
        assert!(pages < 10, "paging does not end");
    }
    assert_eq!(pages, 3);
    assert_eq!(seen.len(), 7);
    assert_eq!(seen.iter().collect::<HashSet<_>>().len(), 7, "no repeats");

    // Same order as one big page: newest first, ties by id descending.
    let all = ids(&s.list("").await);
    assert_eq!(seen, all);
    let created: Vec<String> = s.list("").await["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["created_at"].as_str().unwrap().to_owned())
        .collect();
    let mut sorted = created.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(created, sorted);
}

#[tokio::test]
async fn limit_bounds() {
    let Some(s) = setup().await else { return };
    s.insert_rows(3, 0).await;
    assert_eq!(
        s.list("?limit=1").await["items"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        s.list("?limit=200").await["items"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(
        s.list("?limit=3").await["next_cursor"].is_null(),
        "exactly one full page is the last page"
    );
    for bad in ["0", "201", "-1", "abc", ""] {
        let response = s.get(&format!("/v1/verifications?limit={bad}")).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "limit={bad}"
        );
    }
    // The default page size is 50.
    s.insert_rows(60, 0).await;
    assert_eq!(s.list("").await["items"].as_array().unwrap().len(), 50);
}

#[tokio::test]
async fn invalid_parameters_are_reported() {
    let Some(s) = setup().await else { return };
    for query in [
        "?cursor=garbage",
        "?status=weird",
        "?type=other",
        "?created_from=yesterday",
        "?created_to=2026-13-45",
    ] {
        let response = s.get(&format!("/v1/verifications{query}")).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}"
        );
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "validation_error");
    }
    let body = body_json(s.get("/v1/verifications?cursor=garbage").await).await;
    assert_eq!(
        body["error"]["details"]["errors"][0]["message"],
        "Invalid cursor"
    );
    let long = "x".repeat(256);
    assert_eq!(
        s.get(&format!("/v1/verifications?subject={long}"))
            .await
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn filters_work_together() {
    let Some(s) = setup().await else { return };
    let good = fake_image("vec:0;g");
    let alt = fake_image("vec:5;h");
    let none = fake_image("faces:0;n");
    assert_eq!(s.pair(&good, &alt).await.status(), StatusCode::OK);
    assert_eq!(
        s.pair(&good, &none).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let enroll = post_images(
        &s.app,
        "/v1/subjects/alice/enroll",
        Some(&s.key),
        &[("images", &good)],
        &[],
    )
    .await;
    assert_eq!(enroll.status(), StatusCode::OK);
    let check = post_images(
        &s.app,
        "/v1/subjects/alice/verify",
        Some(&s.key),
        &[("image", &alt)],
        &[],
    )
    .await;
    assert_eq!(check.status(), StatusCode::OK);
    let missing = post_images(
        &s.app,
        "/v1/subjects/bob/verify",
        Some(&s.key),
        &[("image", &alt)],
        &[],
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    assert_eq!(s.list("").await["items"].as_array().unwrap().len(), 4);
    assert_eq!(
        s.list("?type=pair").await["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        s.list("?type=subject").await["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        s.list("?status=success").await["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        s.list("?status=no_face").await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        s.list("?status=error").await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let alice = s.list("?subject=alice").await;
    assert_eq!(alice["items"].as_array().unwrap().len(), 1);
    assert_eq!(alice["items"][0]["type"], "subject");
    assert_eq!(
        s.list("?subject=nobody").await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        s.list("?subject=alice&type=pair").await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let future = "2999-01-01T00:00:00Z";
    let past = "2000-01-01T00:00:00Z";
    assert_eq!(
        s.list(&format!("?created_from={future}")).await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        s.list(&format!("?created_to={past}")).await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        s.list(&format!("?created_from={past}&created_to={future}"))
            .await["items"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    // `+` in an offset must be percent-encoded to survive a query string.
    assert_eq!(
        s.list("?created_from=2000-01-01T00:00:00%2B05:00").await["items"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[tokio::test]
async fn a_single_verification_has_the_documented_fields() {
    let Some(s) = setup().await else { return };
    let a = fake_image("vec:0;a");
    let b = fake_image("vec:0;b");
    let made = body_json(
        post_images(
            &s.app,
            "/v1/verify",
            Some(&s.key),
            &[("image1", &a), ("image2", &b)],
            &[],
        )
        .await,
    )
    .await;
    let id = made["id"].as_str().unwrap();

    let response = s.get(&format!("/v1/verifications/{id}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    for field in [
        "id",
        "subject_id",
        "type",
        "status",
        "decision",
        "is_match",
        "score",
        "threshold",
        "model_name",
        "model_version",
        "error_code",
        "duration_ms",
        "created_at",
    ] {
        assert!(body.get(field).is_some(), "missing {field}");
    }
    assert_eq!(body["id"], made["id"]);
    assert_eq!(body["type"], "pair");
    assert_eq!(body["status"], "success");
    assert_eq!(body["decision"], "match");
    assert!(body["subject_id"].is_null() && body["error_code"].is_null());
    assert!(body.get("image1_sha256").is_none() && body.get("image1_key").is_none());
}

#[tokio::test]
async fn other_clients_records_are_invisible() {
    let Some(s) = setup().await else { return };
    let (_, other_key) = create_client(&s.db.pool, "other").await.unwrap();
    let a = fake_image("vec:0;a");
    let made = body_json(
        post_images(
            &s.app,
            "/v1/verify",
            Some(&s.key),
            &[("image1", &a), ("image2", &a)],
            &[],
        )
        .await,
    )
    .await;
    let id = made["id"].as_str().unwrap();

    let response = s
        .get_as(&other_key, &format!("/v1/verifications/{id}"))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(response).await["error"]["code"], "not_found");
    let listed = body_json(s.get_as(&other_key, "/v1/verifications").await).await;
    assert!(listed["items"].as_array().unwrap().is_empty());

    assert_eq!(
        s.get("/v1/verifications/not-a-uuid").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        s.get(&format!("/v1/verifications/{}", Uuid::new_v4()))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let unauthorized = send(
        &s.app,
        Request::get("/v1/verifications")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
}
