mod common;

use axum::http::StatusCode;
use common::{TestDb, body_bytes, body_json, get};

/// Every operation the service really serves.
const OPERATIONS: [(&str, &str); 13] = [
    ("post", "/v1/detect"),
    ("post", "/v1/verify"),
    ("post", "/v1/subjects/{external_id}/enroll"),
    ("post", "/v1/subjects/{external_id}/verify"),
    ("delete", "/v1/subjects/{external_id}"),
    ("get", "/v1/verifications/{id}"),
    ("get", "/v1/verifications"),
    ("post", "/v1/admin/clients"),
    ("get", "/v1/admin/clients"),
    ("patch", "/v1/admin/clients/{id}"),
    ("post", "/v1/admin/clients/{id}/rotate-key"),
    ("get", "/health/live"),
    ("get", "/health/ready"),
];

#[tokio::test]
async fn the_document_describes_every_operation() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let response = get(&db.app(), "/openapi.json").await;
    assert_eq!(response.status(), StatusCode::OK);
    let doc = body_json(response).await;

    let paths = doc["paths"].as_object().unwrap();
    for (method, path) in OPERATIONS {
        assert!(
            paths.get(path).is_some_and(|p| p.get(method).is_some()),
            "{method} {path} is missing"
        );
    }
    let documented: usize = paths.values().map(|p| p.as_object().unwrap().len()).sum();
    assert_eq!(
        documented,
        OPERATIONS.len(),
        "an operation is documented but not listed here"
    );

    let schemes = &doc["components"]["securitySchemes"];
    assert_eq!(schemes["api_key"]["name"], "X-API-Key");
    assert_eq!(schemes["api_key"]["in"], "header");
    assert_eq!(schemes["admin_key"]["name"], "X-Admin-Key");
    assert!(
        doc["paths"]["/v1/verify"]["post"]["security"][0]
            .get("api_key")
            .is_some()
    );
    assert!(
        doc["paths"]["/v1/admin/clients"]["post"]["security"][0]
            .get("admin_key")
            .is_some()
    );
    assert!(
        doc["paths"]["/health/live"]["get"]
            .get("security")
            .is_none()
    );

    // Every operation has a description and at least one response; image endpoints list errors.
    for (method, path) in OPERATIONS {
        let op = &doc["paths"][path][method];
        assert!(
            op["summary"].is_string() || op["description"].is_string(),
            "{method} {path}"
        );
        assert!(
            op["responses"].as_object().is_some_and(|r| !r.is_empty()),
            "{method} {path}"
        );
    }
    let verify = &doc["paths"]["/v1/verify"]["post"]["responses"];
    for status in ["200", "400", "401", "409", "413", "422", "429", "503"] {
        assert!(
            verify.get(status).is_some(),
            "verify lacks the {status} response"
        );
    }
    assert!(doc["components"]["schemas"].get("ErrorBody").is_some());
    assert!(
        doc["info"]["description"]
            .as_str()
            .unwrap()
            .contains("liveness")
    );
}

#[tokio::test]
async fn documentation_pages_are_served() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let app = db.app();
    let swagger = get(&app, "/docs/").await;
    assert_eq!(swagger.status(), StatusCode::OK);
    let html = String::from_utf8(body_bytes(swagger).await).unwrap();
    assert!(html.to_lowercase().contains("swagger"));

    let redoc = get(&app, "/redoc").await;
    assert_eq!(redoc.status(), StatusCode::OK);
    assert!(
        String::from_utf8(body_bytes(redoc).await)
            .unwrap()
            .to_lowercase()
            .contains("redoc")
    );
}

#[tokio::test]
async fn documentation_can_be_switched_off() {
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    db.config.docs_enabled = false;
    let app = db.app();
    for path in ["/docs", "/docs/", "/redoc", "/openapi.json"] {
        let response = get(&app, path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(get(&app, "/health/live").await.status(), StatusCode::OK);
}
