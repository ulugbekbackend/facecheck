//! Request extractors that fail with the standard error format.

use axum::extract::multipart::{Multipart, MultipartError, MultipartRejection};
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, Request};
use axum::http::{HeaderMap, StatusCode};
use bytes::Bytes;
use serde::de::DeserializeOwned;

use crate::error::AppError;
use crate::state::AppState;

/// JSON body that reports problems as `validation_error` (or `payload_too_large`).
pub struct ApiJson<T>(pub T);

impl<T: DeserializeOwned> FromRequest<AppState> for ApiJson<T> {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &AppState) -> Result<Self, Self::Rejection> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(json_error(&rejection, state.config.max_body_bytes())),
        }
    }
}

fn json_error(rejection: &JsonRejection, limit: usize) -> AppError {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return AppError::payload_too_large("Request body is too large", limit);
    }
    AppError::validation(&[("body", "Invalid JSON body")])
}

/// Image fields read from a multipart request.
pub struct Upload {
    pub name: String,
    pub data: Bytes,
}

/// Turns a multipart rejection or read error into the standard error.
pub fn multipart_error(error: &MultipartError, limit_bytes: usize) -> AppError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        AppError::payload_too_large("Request body is too large", limit_bytes)
    } else {
        AppError::validation(&[("body", "Invalid multipart body")])
    }
}

pub fn multipart_rejection(_: MultipartRejection) -> AppError {
    AppError::validation(&[("body", "Expected a multipart/form-data body")])
}

/// Reads the named single-image fields. Each must be present; other fields are skipped.
///
/// A file above `max_image_bytes` is refused with 413.
pub async fn read_single_images(
    mut multipart: Multipart,
    names: &[&'static str],
    state: &AppState,
) -> Result<Vec<Upload>, AppError> {
    let max_image = state.config.max_image_bytes();
    let total_limit = state.config.max_body_bytes();
    let mut found: Vec<Upload> = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| multipart_error(&e, total_limit))?
    {
        let Some(name) = field.name().map(str::to_owned) else {
            continue;
        };
        if !names.contains(&name.as_str()) || found.iter().any(|u| u.name == name) {
            continue;
        }
        let data = field
            .bytes()
            .await
            .map_err(|e| multipart_error(&e, total_limit))?;
        if data.len() > max_image {
            return Err(AppError::payload_too_large("Image is too large", max_image));
        }
        found.push(Upload { name, data });
    }
    let missing: Vec<(&str, &str)> = names
        .iter()
        .filter(|n| !found.iter().any(|u| u.name == **n))
        .map(|n| (*n, "Field required"))
        .collect();
    if !missing.is_empty() {
        return Err(AppError::validation(&missing));
    }
    Ok(found)
}

/// Finds an upload by field name (after [`read_single_images`] guaranteed they exist).
pub fn take(uploads: &mut Vec<Upload>, name: &str) -> Bytes {
    let index = uploads.iter().position(|u| u.name == name);
    index.map_or_else(Bytes::new, |i| uploads.swap_remove(i).data)
}

/// Reads and validates an `Idempotency-Key` header: 1 to 255 visible ASCII characters.
pub fn idempotency_key(headers: &HeaderMap) -> Result<Option<String>, AppError> {
    let Some(value) = headers.get("idempotency-key") else {
        return Ok(None);
    };
    let key = value
        .to_str()
        .ok()
        .filter(|k| (1..=255).contains(&k.len()) && k.bytes().all(|b| (0x21..=0x7e).contains(&b)))
        .ok_or_else(|| {
            AppError::validation(&[("Idempotency-Key", "Must be 1 to 255 visible characters")])
        })?;
    Ok(Some(key.to_owned()))
}
