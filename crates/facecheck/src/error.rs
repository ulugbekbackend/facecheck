//! API error type and its JSON representation.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use facecheck_core::FaceError;
use serde_json::{Value, json};

use crate::dto::{REPLAYED_HEADER, metrics_json};
use crate::engine_pool::PoolError;

/// An error returned to the client as `{"error": {"code", "message", "details"}}`.
#[derive(Debug, Clone)]
pub struct AppError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub details: Value,
    pub retry_after: Option<u64>,
    /// The error is the stored outcome of an earlier request with the same idempotency key.
    pub replayed: bool,
}

impl AppError {
    pub fn from_parts(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: json!({}),
            retry_after: None,
            replayed: false,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    pub fn replayed(mut self) -> Self {
        self.replayed = true;
        self
    }

    /// Adds one entry to `details`.
    pub fn with_detail(mut self, key: &str, value: impl Into<Value>) -> Self {
        if let Some(map) = self.details.as_object_mut() {
            map.insert(key.to_owned(), value.into());
        }
        self
    }

    pub fn unauthorized() -> Self {
        Self::from_parts(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Invalid or missing API key",
        )
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::from_parts(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn subject_not_found() -> Self {
        Self::from_parts(
            StatusCode::NOT_FOUND,
            "subject_not_found",
            "Subject not found",
        )
    }

    pub fn invalid_image(message: impl Into<String>) -> Self {
        Self::from_parts(StatusCode::BAD_REQUEST, "invalid_image", message)
    }

    pub fn payload_too_large(message: impl Into<String>, limit_bytes: usize) -> Self {
        Self::from_parts(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
            .with_details(json!({ "limit_bytes": limit_bytes }))
    }

    /// 422 with a list of `{field, message}` entries.
    pub fn validation(errors: &[(&str, &str)]) -> Self {
        let list: Vec<Value> = errors
            .iter()
            .map(|(field, message)| json!({ "field": field, "message": message }))
            .collect();
        Self::from_parts(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_error",
            "Validation failed",
        )
        .with_details(json!({ "errors": list }))
    }

    pub fn rate_limited(retry_after: u64) -> Self {
        let mut e = Self::from_parts(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many requests",
        );
        e.retry_after = Some(retry_after.max(1));
        e
    }

    pub fn server_busy(message: impl Into<String>) -> Self {
        let mut e = Self::from_parts(StatusCode::SERVICE_UNAVAILABLE, "server_busy", message);
        e.retry_after = Some(1);
        e
    }

    pub fn model_mismatch(details: Value) -> Self {
        Self::from_parts(
            StatusCode::CONFLICT,
            "model_mismatch",
            "The subject was enrolled with a different model",
        )
        .with_details(details)
    }

    pub fn idempotency_conflict() -> Self {
        Self::from_parts(
            StatusCode::CONFLICT,
            "idempotency_conflict",
            "Idempotency key was already used with a different request",
        )
    }

    /// Unexpected failure. The cause is logged, never sent to the client.
    pub fn internal(cause: impl std::fmt::Display) -> Self {
        tracing::error!(error = %cause, "internal error");
        Self::from_parts(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal server error",
        )
    }

    /// Maps an engine error. `image` says which upload it is about (1-based), when several.
    pub fn from_face(error: &FaceError, image: Option<u8>) -> Self {
        let mut mapped = match error {
            FaceError::InvalidImage(message) => Self::invalid_image(message.clone()),
            FaceError::NoFace => Self::from_parts(
                StatusCode::UNPROCESSABLE_ENTITY,
                "no_face",
                "No face found in the image",
            ),
            FaceError::MultipleFaces { faces } => Self::from_parts(
                StatusCode::UNPROCESSABLE_ENTITY,
                "multiple_faces",
                "Multiple faces found in the image",
            )
            .with_details(json!({ "faces": faces })),
            FaceError::LowQuality(report) => Self::from_parts(
                StatusCode::UNPROCESSABLE_ENTITY,
                "low_quality",
                "Face quality is too low",
            )
            .with_details(json!({
                "reasons": report.reasons,
                "metrics": metrics_json(&report.metrics),
            })),
            FaceError::Model(_) | FaceError::OpenCv(_) => return Self::internal(error),
        };
        if let Some(image) = image {
            mapped = mapped.with_detail("image", image);
        }
        mapped
    }

    pub fn from_pool(error: PoolError) -> Self {
        match error {
            PoolError::Busy => Self::server_busy("Server is busy, retry shortly"),
            PoolError::Face { image, error } => Self::from_face(&error, image),
            PoolError::Internal(cause) => Self::internal(cause),
        }
    }
}

impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        Self::internal(err)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let body = json!({
            "error": { "code": self.code, "message": self.message, "details": self.details }
        });
        let mut response = (self.status, Json(body)).into_response();
        if let Some(seconds) = self.retry_after
            && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        if self.replayed {
            response
                .headers_mut()
                .insert(REPLAYED_HEADER, HeaderValue::from_static("true"));
        }
        response
    }
}
