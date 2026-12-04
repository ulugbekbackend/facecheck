//! API documentation pages. Absent (404) when `DOCS_ENABLED=false`.

use axum::Router;
use utoipa::OpenApi;
use utoipa_redoc::{Redoc, Servable};
use utoipa_swagger_ui::SwaggerUi;

use crate::openapi::ApiDoc;
use crate::state::AppState;

pub fn router(enabled: bool) -> Router<AppState> {
    if !enabled {
        return Router::new();
    }
    let doc = ApiDoc::openapi();
    Router::new()
        .merge(SwaggerUi::new("/docs").url("/openapi.json", doc.clone()))
        .merge(Redoc::with_url("/redoc", doc))
}
