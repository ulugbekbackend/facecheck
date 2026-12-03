//! Shared test helpers: a throwaway database per test and request helpers.
#![allow(dead_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use facecheck::config::Config;
use facecheck::state::{AppState, ModelInfo, StaticEngineHealth};
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgConnection, PgPool};
use tower::ServiceExt;
use uuid::Uuid;

/// A database that exists only for one test.
pub struct TestDb {
    pub pool: PgPool,
    pub config: Config,
    name: String,
}

impl TestDb {
    /// Creates a migrated database. Returns `None` (the test is skipped) when no database is
    /// configured, unless `REQUIRE_DB=1`, in which case a missing database fails the test.
    pub async fn create() -> Option<Self> {
        let require = std::env::var("REQUIRE_DB").is_ok_and(|v| v == "1");
        let mut config = match Config::from_env() {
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
        Some(Self { pool, config, name })
    }

    pub fn state(&self) -> AppState {
        AppState {
            pool: self.pool.clone(),
            config: Arc::new(self.config.clone()),
            engine: Arc::new(StaticEngineHealth(ModelInfo {
                name: "test-model".into(),
                version: "1".into(),
            })),
        }
    }

    pub fn app(&self) -> Router {
        facecheck::routes::app(self.state())
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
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
