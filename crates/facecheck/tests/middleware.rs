mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use common::{TestDb, body_json, send};
use futures_util::stream;
use tracing_subscriber::fmt::MakeWriter;

/// The standard routes plus two probes that read the body or echo a path parameter.
fn app_with_probes(db: &TestDb) -> Router {
    let extra = Router::new()
        .route(
            "/_t/echo",
            post(|body: Bytes| async move { body.len().to_string() }),
        )
        .route("/_t/{external_id}/verify", get(|| async { "ok" }));
    let router = facecheck::routes::routes(db.state()).merge(extra);
    facecheck::routes::with_middleware(router, db.config.max_body_bytes())
}

#[tokio::test]
async fn request_id_is_generated_accepted_and_replaced() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let app = db.app();

    let response = send(
        &app,
        Request::get("/health/live").body(Body::empty()).unwrap(),
    )
    .await;
    let generated = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(generated.len(), 32);

    for ok in ["abc-123_X.y", &"a".repeat(128)] {
        let req = Request::get("/health/live")
            .header("x-request-id", ok)
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&app, req).await.headers()["x-request-id"], ok);
    }
    for bad in ["has space", "semi;colon", &"a".repeat(129)] {
        let req = Request::get("/health/live")
            .header("x-request-id", bad)
            .body(Body::empty())
            .unwrap();
        let echoed = send(&app, req).await.headers()["x-request-id"]
            .to_str()
            .unwrap()
            .to_owned();
        assert_ne!(echoed, bad);
        assert_eq!(echoed.len(), 32);
    }
}

#[tokio::test]
async fn errors_carry_a_request_id_too() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let response = send(
        &db.app(),
        Request::get("/missing").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(response.headers().contains_key("x-request-id"));
}

#[tokio::test]
async fn declared_oversized_body_is_rejected_with_json() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let app = app_with_probes(&db);
    let limit = db.config.max_body_bytes();
    let request = Request::post("/_t/echo")
        .header("content-length", (limit + 1).to_string())
        .body(Body::from("tiny"))
        .unwrap();
    let response = send(&app, request).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(response.headers().contains_key("x-request-id"));
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "payload_too_large");
    assert_eq!(body["error"]["message"], "Request body is too large");
    assert_eq!(body["error"]["details"]["limit_bytes"], limit);
}

#[tokio::test]
async fn chunked_oversized_body_is_rejected_with_json() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let app = app_with_probes(&db);
    let limit = db.config.max_body_bytes();
    let chunks = (0..8).map(|_| Ok::<_, std::io::Error>(Bytes::from(vec![0u8; 1024 * 1024])));
    let request = Request::post("/_t/echo")
        .body(Body::from_stream(stream::iter(chunks)))
        .unwrap();
    let response = send(&app, request).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "payload_too_large");
    assert_eq!(body["error"]["details"]["limit_bytes"], limit);
}

#[tokio::test]
async fn body_within_the_limit_passes() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let app = app_with_probes(&db);
    let request = Request::post("/_t/echo")
        .body(Body::from(vec![1u8; 2 * 1024 * 1024]))
        .unwrap();
    let response = send(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(common::body_bytes(response).await, b"2097152");
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = CaptureWriter;
    fn make_writer(&'a self) -> Self::Writer {
        CaptureWriter(self.0.clone())
    }
}

/// A process-wide subscriber: per-thread subscribers race with other parallel tests over
/// tracing's callsite cache, so the capture is installed once for the whole test binary.
fn global_capture() -> &'static Capture {
    static CAPTURE: std::sync::OnceLock<Capture> = std::sync::OnceLock::new();
    CAPTURE.get_or_init(|| {
        let capture = Capture::default();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .flatten_event(true)
            .with_writer(capture.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("single global subscriber");
        capture
    })
}

#[tokio::test]
async fn access_log_has_the_route_template_not_the_real_path() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let capture = global_capture();
    let app = app_with_probes(&db);
    let id = format!("log-test-{}", uuid::Uuid::new_v4().simple());

    let request = Request::get("/_t/secret-person-42/verify")
        .header("x-request-id", &id)
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, request).await.status(), StatusCode::OK);

    let logged = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    let line = logged
        .lines()
        .find(|l| l.contains(&id))
        .expect("access log line for this request");
    let entry: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(entry["route"], "/_t/{external_id}/verify");
    assert_eq!(entry["request_id"], id.as_str());
    assert_eq!(entry["method"], "GET");
    assert_eq!(entry["status"], 200);
    assert!(entry["duration_ms"].is_number());
    assert!(!logged.contains("secret-person-42"), "{logged}");
}
