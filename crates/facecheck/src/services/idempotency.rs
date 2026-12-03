//! Replaying earlier results for repeated `Idempotency-Key`s.

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::dto::VerifyBody;
use crate::error::AppError;
use crate::repo::verifications::{self, VerificationRow};

/// Looks the key up. `None` means it is new.
pub async fn find(
    pool: &PgPool,
    client_id: Uuid,
    key: &str,
) -> Result<Option<VerificationRow>, AppError> {
    Ok(verifications::find_by_idempotency(pool, client_id, key).await?)
}

/// Checks that a stored verification belongs to the same request as the new one.
pub fn ensure_same_request(
    row: &VerificationRow,
    kind: &str,
    image1_sha256: &str,
    image2_sha256: Option<&str>,
) -> Result<(), AppError> {
    let same = row.kind == kind
        && row.image1_sha256.as_deref() == Some(image1_sha256)
        && row.image2_sha256.as_deref() == image2_sha256;
    if same {
        Ok(())
    } else {
        Err(AppError::idempotency_conflict())
    }
}

/// The stored error of a failed verification, as the client saw it the first time (without
/// the per-request details, which are not stored).
pub fn replay_error(row: &VerificationRow) -> AppError {
    let (status, code, message) = match row.error_code.as_deref() {
        Some("no_face") => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "no_face",
            "No face found in the image",
        ),
        Some("multiple_faces") => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "multiple_faces",
            "Multiple faces found in the image",
        ),
        Some("low_quality") => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "low_quality",
            "Face quality is too low",
        ),
        Some("invalid_image") => (StatusCode::BAD_REQUEST, "invalid_image", "Invalid image"),
        Some("subject_not_found") => (
            StatusCode::NOT_FOUND,
            "subject_not_found",
            "Subject not found",
        ),
        Some("model_mismatch") => (
            StatusCode::CONFLICT,
            "model_mismatch",
            "The subject was enrolled with a different model",
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal server error",
        ),
    };
    AppError::from_parts(status, code, message)
        .with_details(json!({ "replayed": true, "verification_id": row.id }))
        .replayed()
}

/// The stored result of a successful verification.
pub fn replay_body(row: &VerificationRow) -> Option<VerifyBody> {
    Some(VerifyBody {
        id: row.id,
        is_match: row.is_match?,
        score: row.score?,
        threshold: row.threshold?,
        decision: row.decision.clone()?,
        model_name: row.model_name.clone()?,
        model_version: row.model_version.clone()?,
        duration_ms: row.duration_ms,
    })
}
