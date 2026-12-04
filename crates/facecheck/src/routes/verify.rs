//! `POST /v1/verify`: are these two photos of the same person?

use axum::Router;
use axum::extract::State;
use axum::extract::multipart::{Multipart, MultipartRejection};
use axum::http::HeaderMap;
use axum::routing::post;

use crate::auth::AuthClient;
use crate::dto::{Idempotent, VerifyBody};
use crate::error::AppError;
use crate::extract::{idempotency_key, multipart_rejection, read_single_images, take};
use crate::services::verify::verify_pair;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/v1/verify", post(verify))
}

async fn verify(
    client: AuthClient,
    State(state): State<AppState>,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Idempotent<VerifyBody>, AppError> {
    let key = idempotency_key(&headers)?;
    let multipart = multipart.map_err(multipart_rejection)?;
    let mut uploads = read_single_images(multipart, &["image1", "image2"], &state).await?;
    let image1 = take(&mut uploads, "image1");
    let image2 = take(&mut uploads, "image2");
    verify_pair(&state, client.id, key, image1, image2).await
}
