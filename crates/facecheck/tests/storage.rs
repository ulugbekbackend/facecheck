mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{TestDb, files_in, post_images, send};
use facecheck::services::client::create_client;
use facecheck::services::retention::{BATCH_SIZE, PurgeReport, purge_images};
use facecheck::storage::LocalStorage;
use facecheck_core::fake::fake_image;
use sqlx::Row;
use std::path::PathBuf;

struct Setup {
    db: TestDb,
    app: Router,
    key: String,
    dir: PathBuf,
}

async fn setup() -> Option<Setup> {
    let mut db = TestDb::create().await?;
    let dir = db.with_storage();
    let (_, key) = create_client(&db.pool, "tester").await.unwrap();
    let app = db.app();
    Some(Setup { db, app, key, dir })
}

impl Setup {
    async fn enroll(&self, payloads: &[&str]) -> StatusCode {
        let images: Vec<Vec<u8>> = payloads.iter().map(|p| fake_image(p)).collect();
        let parts: Vec<(&str, &[u8])> = images.iter().map(|i| ("images", i.as_slice())).collect();
        post_images(
            &self.app,
            "/v1/subjects/alice/enroll",
            Some(&self.key),
            &parts,
            &[],
        )
        .await
        .status()
    }

    async fn check(&self, payload: &str) -> StatusCode {
        post_images(
            &self.app,
            "/v1/subjects/alice/verify",
            Some(&self.key),
            &[("image", &fake_image(payload))],
            &[],
        )
        .await
        .status()
    }
}

#[tokio::test]
async fn enroll_stores_files_and_replaces_them() {
    let Some(s) = setup().await else { return };
    assert_eq!(
        s.enroll(&["vec:0;1", "vec:1;2", "vec:2;3"]).await,
        StatusCode::OK
    );
    let first = files_in(&s.dir);
    assert_eq!(first.len(), 3);

    assert_eq!(s.enroll(&["vec:0;n1", "vec:1;n2"]).await, StatusCode::OK);
    let second = files_in(&s.dir);
    assert_eq!(second.len(), 2, "the old files are gone");
    assert!(second.iter().all(|f| !first.contains(f)));

    let keys: Vec<String> =
        sqlx::query_scalar("SELECT image_key FROM face_templates ORDER BY image_key")
            .fetch_all(&s.db.pool)
            .await
            .unwrap();
    assert_eq!(keys, second);
}

#[tokio::test]
async fn failed_commit_keeps_the_old_files_and_drops_the_new_ones() {
    let Some(s) = setup().await else { return };
    assert_eq!(
        s.enroll(&["vec:0;1", "vec:1;2", "vec:2;3"]).await,
        StatusCode::OK
    );
    let before = files_in(&s.dir);

    sqlx::query(
        "CREATE FUNCTION refuse_templates() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'refused'; END $$ LANGUAGE plpgsql",
    )
    .execute(&s.db.pool)
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER refuse BEFORE INSERT ON face_templates FOR EACH ROW EXECUTE FUNCTION refuse_templates()")
        .execute(&s.db.pool)
        .await
        .unwrap();

    assert_eq!(
        s.enroll(&["vec:0;x1", "vec:1;x2"]).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(files_in(&s.dir), before);
    let templates: i64 = sqlx::query_scalar("SELECT count(*) FROM face_templates")
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(templates, 3);
}

#[tokio::test]
async fn delete_removes_every_file_of_the_person() {
    let Some(s) = setup().await else { return };
    assert_eq!(s.enroll(&["vec:0;1", "vec:1;2"]).await, StatusCode::OK);
    assert_eq!(s.check("vec:0;p1").await, StatusCode::OK);
    assert_eq!(s.check("vec:0;p2").await, StatusCode::OK);
    assert_eq!(files_in(&s.dir).len(), 4);

    let response = send(
        &s.app,
        Request::delete("/v1/subjects/alice")
            .header("x-api-key", &s.key)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(files_in(&s.dir).is_empty());

    let rows = sqlx::query("SELECT image1_key, image2_key, subject_id FROM verifications")
        .fetch_all(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2, "the records stay");
    for row in rows {
        assert!(row.get::<Option<String>, _>("image1_key").is_none());
        assert!(row.get::<Option<String>, _>("image2_key").is_none());
        assert!(row.get::<Option<uuid::Uuid>, _>("subject_id").is_some());
    }
}

#[tokio::test]
async fn pair_verification_stores_both_images() {
    let Some(s) = setup().await else { return };
    let (a, b) = (fake_image("vec:0;a"), fake_image("vec:0;b"));
    let response = post_images(
        &s.app,
        "/v1/verify",
        Some(&s.key),
        &[("image1", &a), ("image2", &b)],
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let files = files_in(&s.dir);
    assert_eq!(files.len(), 2);
    let row = sqlx::query("SELECT image1_key, image2_key FROM verifications")
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    let mut keys = vec![
        row.get::<String, _>("image1_key"),
        row.get::<String, _>("image2_key"),
    ];
    keys.sort();
    assert_eq!(keys, files);
}

#[tokio::test]
async fn the_loser_of_an_idempotency_race_leaves_no_files() {
    let Some(s) = setup().await else { return };
    let (a, b) = (
        fake_image("vec:0;race-a;sleep:150"),
        fake_image("vec:5;race-b"),
    );
    let send_one = || async {
        post_images(
            &s.app,
            "/v1/verify",
            Some(&s.key),
            &[("image1", &a), ("image2", &b)],
            &[("idempotency-key", "race")],
        )
        .await
    };
    let (r1, r2) = tokio::join!(send_one(), send_one());
    assert_eq!((r1.status(), r2.status()), (StatusCode::OK, StatusCode::OK));

    let rows = sqlx::query("SELECT image1_key, image2_key FROM verifications")
        .fetch_all(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        files_in(&s.dir).len(),
        2,
        "only the winner's two files remain"
    );
}

async fn insert_old_verification(
    db: &TestDb,
    client: uuid::Uuid,
    key: Option<&str>,
    days_old: i32,
) {
    sqlx::query(
        "INSERT INTO verifications (id, client_id, type, status, image1_key, duration_ms, created_at) \
         VALUES ($1, $2, 'pair', 'success', $3, 1, now() - make_interval(days => $4))",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(client)
    .bind(key)
    .bind(days_old)
    .execute(&db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn retention_removes_only_old_images() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    let dir = db.with_storage();
    let storage = LocalStorage::new(dir.clone());
    let (client, _) = create_client(&db.pool, "tester").await.unwrap();
    let old_key = storage
        .save(&bytes::Bytes::from_static(b"old"))
        .await
        .unwrap();
    let new_key = storage
        .save(&bytes::Bytes::from_static(b"new"))
        .await
        .unwrap();
    insert_old_verification(&db, client.id, Some(&old_key), 31).await;
    insert_old_verification(&db, client.id, Some(&new_key), 29).await;

    let report = purge_images(&db.pool, &storage, 30).await.unwrap();
    assert_eq!(
        report,
        PurgeReport {
            verifications: 1,
            batches: 1
        }
    );
    assert_eq!(files_in(&dir), vec![new_key.clone()]);

    let keys: Vec<Option<String>> =
        sqlx::query_scalar("SELECT image1_key FROM verifications ORDER BY created_at")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(keys, vec![None, Some(new_key)]);

    // Nothing left to do the second time.
    assert_eq!(
        purge_images(&db.pool, &storage, 30).await.unwrap(),
        PurgeReport::default()
    );
}

#[tokio::test]
async fn retention_works_in_batches_and_ignores_missing_files() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    let dir = db.with_storage();
    let storage = LocalStorage::new(dir);
    let (client, _) = create_client(&db.pool, "tester").await.unwrap();
    let total = BATCH_SIZE * 2 + 200;
    sqlx::query(
        "INSERT INTO verifications (id, client_id, type, status, image1_key, duration_ms, created_at) \
         SELECT gen_random_uuid(), $1, 'pair', 'success', md5(i::text) || '.jpg', 1, now() - interval '40 days' \
         FROM generate_series(1, $2) AS i",
    )
    .bind(client.id)
    .bind(total)
    .execute(&db.pool)
    .await
    .unwrap();

    let report = purge_images(&db.pool, &storage, 30).await.unwrap();
    assert_eq!(report.verifications as i64, total);
    assert_eq!(report.batches, 3);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM verifications WHERE image1_key IS NOT NULL")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(left, 0);
}
