//! Enrolled people: `/v1/subjects/...`.

use axum::extract::multipart::{Multipart, MultipartRejection};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, post};
use axum::{Json, Router};
use bytes::Bytes;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::AuthClient;
use crate::dto::{Idempotent, SubjectVerifyBody};
use crate::error::AppError;
use crate::extract::{
    idempotency_key, multipart_error, multipart_rejection, read_single_images, take,
};
use crate::services::subject::{
    Enrolled, MAX_ENROLL_IMAGES, delete_subject, enroll, validate_external_id, verify_subject,
};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/subjects/{external_id}/enroll", post(enroll_handler))
        .route("/v1/subjects/{external_id}/verify", post(verify_handler))
        .route("/v1/subjects/{external_id}", delete(delete_handler))
}

/// One enrolled photo.
#[derive(Serialize, ToSchema)]
pub struct TemplateOut {
    pub id: Uuid,
    pub quality_score: f64,
    pub model_name: String,
    pub model_version: String,
}

/// The person after enrolling.
#[derive(Serialize, ToSchema)]
pub struct EnrollOut {
    pub subject_id: Uuid,
    pub external_id: String,
    /// True when the person did not exist before.
    pub created: bool,
    pub templates: Vec<TemplateOut>,
}

impl From<Enrolled> for EnrollOut {
    fn from(e: Enrolled) -> Self {
        Self {
            subject_id: e.subject_id,
            external_id: e.external_id,
            created: e.created,
            templates: e
                .templates
                .into_iter()
                .map(|t| TemplateOut {
                    id: t.id,
                    quality_score: t.quality_score,
                    model_name: t.model_name,
                    model_version: t.model_version,
                })
                .collect(),
        }
    }
}

/// Reads the `images` fields. The count is checked as the fields arrive, so a sixth photo is
/// refused before its content is read.
async fn read_enroll_images(
    mut multipart: Multipart,
    state: &AppState,
) -> Result<Vec<Bytes>, AppError> {
    let max_image = state.config.max_image_bytes();
    let total_limit = state.config.max_body_bytes();
    let mut images = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| multipart_error(&e, total_limit))?
    {
        if field.name() != Some("images") {
            continue;
        }
        if images.len() == MAX_ENROLL_IMAGES {
            return Err(AppError::validation(&[(
                "images",
                "At most 5 images are allowed",
            )]));
        }
        let data = field
            .bytes()
            .await
            .map_err(|e| multipart_error(&e, total_limit))?;
        if data.len() > max_image {
            return Err(AppError::payload_too_large("Image is too large", max_image));
        }
        images.push(data);
    }
    if images.is_empty() {
        return Err(AppError::validation(&[(
            "images",
            "At least 1 image is required",
        )]));
    }
    Ok(images)
}

async fn enroll_handler(
    client: AuthClient,
    State(state): State<AppState>,
    Path(external_id): Path<String>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Json<EnrollOut>, AppError> {
    validate_external_id(&external_id)?;
    let multipart = multipart.map_err(multipart_rejection)?;
    let images = read_enroll_images(multipart, &state).await?;
    let enrolled = enroll(&state, client.id, &external_id, images).await?;
    Ok(Json(enrolled.into()))
}

async fn verify_handler(
    client: AuthClient,
    State(state): State<AppState>,
    Path(external_id): Path<String>,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Idempotent<SubjectVerifyBody>, AppError> {
    validate_external_id(&external_id)?;
    let key = idempotency_key(&headers)?;
    let multipart = multipart.map_err(multipart_rejection)?;
    let mut uploads = read_single_images(multipart, &["image"], &state).await?;
    let image = take(&mut uploads, "image");
    verify_subject(&state, client.id, key, &external_id, image).await
}

async fn delete_handler(
    client: AuthClient,
    State(state): State<AppState>,
    Path(external_id): Path<String>,
) -> Result<StatusCode, AppError> {
    validate_external_id(&external_id)?;
    delete_subject(&state, client.id, &external_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
