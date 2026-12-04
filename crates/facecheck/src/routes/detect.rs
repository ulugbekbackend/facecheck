//! `POST /v1/detect`: find faces and rate their quality. Nothing is stored.

use std::time::Instant;

use axum::extract::State;
use axum::extract::multipart::{Multipart, MultipartRejection};
use axum::routing::post;
use axum::{Json, Router};

use crate::auth::AuthClient;
use crate::dto::{DetectOut, FaceOut};
use crate::error::AppError;
use crate::extract::{multipart_rejection, read_single_images, take};
use crate::services::attempt::{INVALID_FORMAT_MESSAGE, elapsed_ms};
use crate::services::hashing::is_jpeg_or_png;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/v1/detect", post(detect))
}

async fn detect(
    _client: AuthClient,
    State(state): State<AppState>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Json<DetectOut>, AppError> {
    let started = Instant::now();
    let multipart = multipart.map_err(multipart_rejection)?;
    let mut uploads = read_single_images(multipart, &["image"], &state).await?;
    let image = take(&mut uploads, "image");
    if !is_jpeg_or_png(&image) {
        return Err(AppError::invalid_image(INVALID_FORMAT_MESSAGE));
    }
    let faces = state
        .engine
        .detect(image)
        .await
        .map_err(AppError::from_pool)?;
    let model = state.engine.model();
    Ok(Json(DetectOut {
        faces: faces.iter().map(FaceOut::from).collect(),
        model_name: model.name.clone(),
        model_version: model.version.clone(),
        duration_ms: elapsed_ms(started),
    }))
}
