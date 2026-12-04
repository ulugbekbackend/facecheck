//! Shared test helpers: a throwaway database per test and request helpers.
#![allow(dead_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use facecheck::config::Config;
use facecheck::engine_pool::{EngineFactory, EnginePool, PoolLimits};
use facecheck::state::AppState;
use facecheck_core::FaceEngine;
use facecheck_core::fake::FakeEngine;
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgConnection, PgPool};
use tower::ServiceExt;
use uuid::Uuid;

/// The configuration of a test run: the environment (and `.env`), where the port the server would
/// listen on is irrelevant and may be absent.
fn test_config() -> Result<Config, facecheck::config::ConfigError> {
    let _ = dotenvy::dotenv();
    let mut pairs: Vec<(String, String)> = std::env::vars().collect();
    let has_port = pairs
        .iter()
        .any(|(key, value)| key == "API_PORT" && !value.trim().is_empty());
    if !has_port {
        pairs.retain(|(key, _)| key != "API_PORT");
        pairs.push(("API_PORT".to_owned(), u16::MAX.to_string()));
    }
    Config::from_pairs(pairs)
}

/// A database that exists only for one test.
pub struct TestDb {
    pub pool: PgPool,
    pub config: Config,
    name: String,
    storage_dir: Option<std::path::PathBuf>,
}

impl TestDb {
    /// Creates a migrated database. Returns `None` (the test is skipped) when no database is
    /// configured, unless `REQUIRE_DB=1`, in which case a missing database fails the test.
    pub async fn create() -> Option<Self> {
        let require = std::env::var("REQUIRE_DB").is_ok_and(|v| v == "1");
        let mut config = match test_config() {
            Ok(c) => c,
            Err(e) if !require => {
                eprintln!("skipping, no database configured: {e}");
                return None;
            }
            Err(e) => panic!("REQUIRE_DB=1 but the configuration is incomplete: {e}"),
        };
        let admin_options = config.db.connect_options();
        let mut admin = match PgConnection::connect_with(&admin_options).await {
            Ok(c) => c,
            Err(e) if !require => {
                eprintln!("skipping, database is not reachable: {e}");
                return None;
            }
            Err(e) => panic!("REQUIRE_DB=1 but the database is not reachable: {e}"),
        };
        let name = format!("facecheck_test_{}", Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&mut admin)
            .await
            .expect("create test database");
        config.db.name = name.clone();
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect_with(config.db.connect_options())
            .await
            .expect("connect to test database");
        facecheck::db::migrate(&pool).await.expect("migrate");
        config.max_image_mb = 1;
        config.workers = 2;
        Some(Self {
            pool,
            config,
            name,
            storage_dir: None,
        })
    }

    pub fn state(&self) -> AppState {
        AppState::new(self.pool.clone(), self.config.clone(), self.engine())
    }

    pub fn app(&self) -> Router {
        facecheck::routes::app(self.state())
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        if let Some(dir) = &self.storage_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        let options = self.config.db.connect_options().database("postgres");
        let name = self.name.clone();
        let _ = std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                if let Ok(mut conn) = PgConnection::connect_with(&options).await {
                    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
                        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
                    )))
                    .execute(&mut conn)
                    .await;
                }
            });
        })
        .join();
    }
}

pub async fn send(app: &Router, request: Request<Body>) -> Response<Body> {
    app.clone().oneshot(request).await.expect("infallible")
}

pub async fn get(app: &Router, uri: &str) -> Response<Body> {
    send(app, Request::get(uri).body(Body::empty()).unwrap()).await
}

pub async fn body_bytes(response: Response<Body>) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
        .to_vec()
}

pub async fn body_json(response: Response<Body>) -> Value {
    serde_json::from_slice(&body_bytes(response).await).expect("json body")
}

impl TestDb {
    /// Engine workers running the fake engine, sized by the test configuration.
    pub fn engine(&self) -> Arc<EnginePool> {
        let factory: EngineFactory = Arc::new(|| Ok(Box::new(FakeEngine) as Box<dyn FaceEngine>));
        EnginePool::start(
            self.config.workers,
            PoolLimits {
                max_queue: self.config.max_queue,
                max_bytes: self.config.max_queue_mb * 1024 * 1024,
            },
            factory,
        )
        .expect("start the fake engine pool")
    }
}

/// A multipart/form-data body: `(field name, file name, content)` parts.
pub fn multipart(parts: &[(&str, &[u8])]) -> (String, Vec<u8>) {
    const BOUNDARY: &str = "----facecheck-test-boundary";
    let mut body = Vec::new();
    for (name, content) in parts {
        body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{name}.bin\"\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

/// POST a multipart request with an API key and optional extra headers.
pub async fn post_images(
    app: &Router,
    uri: &str,
    key: Option<&str>,
    parts: &[(&str, &[u8])],
    headers: &[(&str, &str)],
) -> Response<Body> {
    let (content_type, body) = multipart(parts);
    let mut request = Request::post(uri).header("content-type", content_type);
    if let Some(key) = key {
        request = request.header("x-api-key", key);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    send(app, request.body(Body::from(body)).unwrap()).await
}

impl TestDb {
    /// Turns on image storage in a private temporary directory (removed with the test).
    pub fn with_storage(&mut self) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("facecheck-test-{}", Uuid::new_v4().simple()));
        self.config.store_images = true;
        self.config.storage_dir = dir.clone();
        self.storage_dir = Some(dir.clone());
        dir
    }
}

/// Names of the files in a directory (empty when it does not exist).
pub fn files_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}
