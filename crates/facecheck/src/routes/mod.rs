//! HTTP routes and the middleware stack.

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::{from_fn, from_fn_with_state};

use crate::middleware::{access_log, body_limit, request_id};
use crate::state::AppState;

pub mod admin;
pub mod detect;
pub mod docs;
pub mod health;
pub mod subjects;
pub mod verifications;
pub mod verify;

/// Routes without middleware (tests add their own routes before layering).
pub fn routes(state: AppState) -> Router {
    Router::new()
        .merge(health::router())
        .merge(admin::router())
        .merge(detect::router())
        .merge(verify::router())
        .merge(subjects::router())
        .merge(verifications::router())
        .merge(docs::router(state.config.docs_enabled))
        .with_state(state)
}

/// Wraps routes in the standard middleware: request id (outermost), access log, body limit.
pub fn with_middleware(router: Router, max_body_bytes: usize) -> Router {
    router
        .layer(DefaultBodyLimit::disable())
        .layer(from_fn_with_state(max_body_bytes, body_limit))
        .layer(from_fn(access_log))
        .layer(from_fn(request_id))
}

/// The complete application.
pub fn app(state: AppState) -> Router {
    let limit = state.config.max_body_bytes();
    with_middleware(routes(state), limit)
}
