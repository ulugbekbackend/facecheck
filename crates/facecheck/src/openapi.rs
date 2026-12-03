//! The OpenAPI document served at `/openapi.json`, `/docs` and `/redoc`.
//!
//! The functions below are never called: they only carry the `#[utoipa::path]` descriptions,
//! which keeps the handlers free of documentation noise. `tests/docs.rs` checks that the
//! document matches the routes that really exist.

#![allow(clippy::needless_pass_by_value)]

use utoipa::openapi::security::{ApiKey, ApiKeyValue, SecurityScheme};
use utoipa::{IntoParams, IntoResponses, Modify, OpenApi, ToSchema};

use crate::dto::{
    DetectOut, ErrorBody, ReadyOut, StatusOut, SubjectVerifyBody, VerificationList,
    VerificationOut, VerifyBody,
};
use crate::routes::admin::{ClientOut, ClientWithKey, CreateClient, UpdateClient};
use crate::routes::subjects::EnrollOut;

/// Errors every authenticated endpoint can return.
#[derive(IntoResponses)]
#[allow(dead_code)]
pub enum ClientErrors {
    /// Missing, unknown or deactivated API key.
    #[response(status = 401)]
    Unauthorized(ErrorBody),
    /// The request is larger than 5 x MAX_IMAGE_MB + 1 MiB, or one image is above MAX_IMAGE_MB.
    #[response(status = 413)]
    TooLarge(ErrorBody),
    /// The client's rate limit is used up.
    #[response(status = 429, headers(("Retry-After" = String, description = "Seconds to wait")))]
    RateLimited(ErrorBody),
}

/// Errors of endpoints that analyse images.
#[derive(IntoResponses)]
#[allow(dead_code)]
pub enum ImageErrors {
    /// Not a JPEG or PNG image, or it cannot be decoded (`invalid_image`).
    #[response(status = 400)]
    InvalidImage(ErrorBody),
    /// `validation_error` (a field is missing or invalid), or a face problem: `no_face`,
    /// `multiple_faces` (`details.faces`) or `low_quality` (`details.reasons`, `details.metrics`).
    /// For several uploads `details.image` tells which one (starting at 1).
    #[response(status = 422)]
    Unprocessable(ErrorBody),
    /// The server is busy (`server_busy`): retry after a moment. Nothing was recorded.
    #[response(status = 503, headers(("Retry-After" = String, description = "Seconds to wait")))]
    Busy(ErrorBody),
}

/// Upload form of `/v1/detect`.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct DetectUpload {
    /// JPEG or PNG
    #[schema(format = Binary, value_type = String)]
    image: Vec<u8>,
}

/// Upload form of `/v1/verify`.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct PairUpload {
    /// First JPEG or PNG
    #[schema(format = Binary, value_type = String)]
    image1: Vec<u8>,
    /// Second JPEG or PNG
    #[schema(format = Binary, value_type = String)]
    image2: Vec<u8>,
}

/// Upload form of `/v1/subjects/{external_id}/enroll`.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct EnrollUpload {
    /// 1 to 5 JPEG or PNG photos of the same person (repeat the field)
    #[schema(format = Binary, value_type = Vec<String>)]
    images: Vec<Vec<u8>>,
}

/// Upload form of `/v1/subjects/{external_id}/verify`.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct SubjectUpload {
    /// JPEG or PNG
    #[schema(format = Binary, value_type = String)]
    image: Vec<u8>,
}

/// Query of `GET /v1/verifications`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct HistoryQuery {
    /// Only checks of this person (external id).
    subject: Option<String>,
    /// `success`, `no_face`, `multiple_faces`, `low_quality` or `error`.
    status: Option<String>,
    /// `pair` or `subject`.
    #[param(rename = "type")]
    kind: Option<String>,
    /// Earliest creation time (ISO 8601), inclusive.
    #[param(value_type = Option<String>, format = DateTime)]
    created_from: Option<String>,
    /// Latest creation time (ISO 8601), inclusive.
    #[param(value_type = Option<String>, format = DateTime)]
    created_to: Option<String>,
    /// Page size, 1 to 200 (default 50).
    #[param(minimum = 1, maximum = 200)]
    limit: Option<i64>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
}

pub mod paths {
    use super::*;

    /// Find faces in an image and rate their quality. Nothing is stored.
    #[utoipa::path(
        post, path = "/v1/detect", tag = "Detection",
        security(("api_key" = [])),
        request_body(content = DetectUpload, content_type = "multipart/form-data"),
        responses((status = 200, description = "Faces found (an empty list is not an error)", body = DetectOut), ClientErrors, ImageErrors)
    )]
    pub fn detect() {}

    /// Are the two photos of the same person? Every attempt is recorded in the history.
    #[utoipa::path(
        post, path = "/v1/verify", tag = "Verification",
        security(("api_key" = [])),
        params(("Idempotency-Key" = Option<String>, Header, description = "1 to 255 characters. A retry with the same key and images returns the first result.")),
        request_body(content = PairUpload, content_type = "multipart/form-data"),
        responses(
            (status = 200, description = "The comparison result", body = VerifyBody,
                headers(("Idempotent-Replayed" = String, description = "`true` when this is the stored result of an earlier request"))),
            (status = 409, description = "`idempotency_conflict`: the key was used with different images", body = ErrorBody),
            ClientErrors, ImageErrors
        )
    )]
    pub fn verify() {}

    /// Register a person with 1 to 5 photos, replacing any earlier photos.
    #[utoipa::path(
        post, path = "/v1/subjects/{external_id}/enroll", tag = "Subjects",
        security(("api_key" = [])),
        params(("external_id" = String, Path, description = "Your own id of the person, 1 to 255 characters")),
        request_body(content = EnrollUpload, content_type = "multipart/form-data"),
        responses((status = 200, description = "The person and their stored photos", body = EnrollOut), ClientErrors, ImageErrors)
    )]
    pub fn enroll() {}

    /// Check a photo against an enrolled person. The best match over their photos counts.
    #[utoipa::path(
        post, path = "/v1/subjects/{external_id}/verify", tag = "Subjects",
        security(("api_key" = [])),
        params(
            ("external_id" = String, Path, description = "Your own id of the person"),
            ("Idempotency-Key" = Option<String>, Header, description = "1 to 255 characters")
        ),
        request_body(content = SubjectUpload, content_type = "multipart/form-data"),
        responses(
            (status = 200, description = "The check result", body = SubjectVerifyBody,
                headers(("Idempotent-Replayed" = String, description = "`true` for a replay"))),
            (status = 404, description = "`subject_not_found`", body = ErrorBody),
            (status = 409, description = "`model_mismatch` (the person was enrolled with another model) or `idempotency_conflict`", body = ErrorBody),
            ClientErrors, ImageErrors
        )
    )]
    pub fn verify_subject() {}

    /// Forget a person: photos and templates are removed, the history records stay.
    #[utoipa::path(
        delete, path = "/v1/subjects/{external_id}", tag = "Subjects",
        security(("api_key" = [])),
        params(("external_id" = String, Path, description = "Your own id of the person")),
        responses(
            (status = 204, description = "Deleted"),
            (status = 404, description = "`subject_not_found`", body = ErrorBody),
            ClientErrors
        )
    )]
    pub fn delete_subject() {}

    /// One stored verification.
    #[utoipa::path(
        get, path = "/v1/verifications/{id}", tag = "History",
        security(("api_key" = [])),
        params(("id" = String, Path, description = "Verification id")),
        responses(
            (status = 200, description = "The verification", body = VerificationOut),
            (status = 404, description = "Not found (or belongs to another client)", body = ErrorBody),
            ClientErrors
        )
    )]
    pub fn get_verification() {}

    /// List verifications, newest first. Follow `next_cursor` for more.
    #[utoipa::path(
        get, path = "/v1/verifications", tag = "History",
        security(("api_key" = [])),
        params(HistoryQuery),
        responses(
            (status = 200, description = "A page of verifications", body = VerificationList),
            (status = 422, description = "`validation_error`, e.g. an invalid cursor", body = ErrorBody),
            ClientErrors
        )
    )]
    pub fn list_verifications() {}

    /// Create an API client. The key is returned only here.
    #[utoipa::path(
        post, path = "/v1/admin/clients", tag = "Admin",
        security(("admin_key" = [])),
        request_body = CreateClient,
        responses(
            (status = 201, description = "The client with its key", body = ClientWithKey),
            (status = 401, description = "Wrong admin key", body = ErrorBody),
            (status = 404, description = "The admin API is disabled (no ADMIN_API_KEY)", body = ErrorBody),
            (status = 422, description = "`validation_error`", body = ErrorBody)
        )
    )]
    pub fn create_client() {}

    /// List all API clients (without keys).
    #[utoipa::path(
        get, path = "/v1/admin/clients", tag = "Admin",
        security(("admin_key" = [])),
        responses(
            (status = 200, description = "All clients", body = Vec<ClientOut>),
            (status = 401, description = "Wrong admin key", body = ErrorBody),
            (status = 404, description = "The admin API is disabled", body = ErrorBody)
        )
    )]
    pub fn list_clients() {}

    /// Activate or deactivate a client.
    #[utoipa::path(
        patch, path = "/v1/admin/clients/{id}", tag = "Admin",
        security(("admin_key" = [])),
        params(("id" = String, Path, description = "Client id")),
        request_body = UpdateClient,
        responses(
            (status = 200, description = "The updated client", body = ClientOut),
            (status = 401, description = "Wrong admin key", body = ErrorBody),
            (status = 404, description = "Unknown client, or the admin API is disabled", body = ErrorBody),
            (status = 422, description = "`validation_error`", body = ErrorBody)
        )
    )]
    pub fn update_client() {}

    /// Give a client a new key. The old key stops working at once.
    #[utoipa::path(
        post, path = "/v1/admin/clients/{id}/rotate-key", tag = "Admin",
        security(("admin_key" = [])),
        params(("id" = String, Path, description = "Client id")),
        responses(
            (status = 200, description = "The client with its new key", body = ClientWithKey),
            (status = 401, description = "Wrong admin key", body = ErrorBody),
            (status = 404, description = "Unknown client, or the admin API is disabled", body = ErrorBody)
        )
    )]
    pub fn rotate_key() {}

    /// The process is up. Checks nothing else.
    #[utoipa::path(
        get, path = "/health/live", tag = "Health",
        responses((status = 200, description = "Alive", body = StatusOut))
    )]
    pub fn live() {}

    /// The database and the engine workers are usable.
    #[utoipa::path(
        get, path = "/health/ready", tag = "Health",
        responses(
            (status = 200, description = "Ready", body = ReadyOut),
            (status = 503, description = "`server_busy` with the message \"Service is not ready\"", body = ErrorBody)
        )
    )]
    pub fn ready() {}
}

struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "api_key",
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::with_description(
                "X-API-Key",
                "Key of an API client",
            ))),
        );
        components.add_security_scheme(
            "admin_key",
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::with_description(
                "X-Admin-Key",
                "The ADMIN_API_KEY of the server",
            ))),
        );
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "facecheck",
        description = "Face verification service: detect faces, compare two photos, enroll people \
            and check photos against them. This service has no liveness check: it cannot tell a \
            live person from a photo of one.",
        license(name = "MIT"),
    ),
    paths(
        paths::detect, paths::verify, paths::enroll, paths::verify_subject,
        paths::delete_subject, paths::get_verification, paths::list_verifications,
        paths::create_client, paths::list_clients, paths::update_client, paths::rotate_key,
        paths::live, paths::ready,
    ),
    components(schemas(ErrorBody)),
    modifiers(&SecurityAddon),
    tags(
        (name = "Detection", description = "Find faces and rate their quality"),
        (name = "Verification", description = "Compare two photos"),
        (name = "Subjects", description = "Enrolled people"),
        (name = "History", description = "Past verifications"),
        (name = "Admin", description = "Client management (X-Admin-Key)"),
        (name = "Health", description = "Probes"),
    )
)]
pub struct ApiDoc;
