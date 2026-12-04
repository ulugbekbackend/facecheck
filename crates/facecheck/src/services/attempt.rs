//! What every verification shares: recording the attempt, saving images, idempotent replay.

use std::time::Instant;

use bytes::Bytes;
use facecheck_core::DEFAULT_THRESHOLD;
use uuid::Uuid;

use crate::dto::VerifyBody;
use crate::error::AppError;
use crate::repo::verifications::{self, NewVerification, VerificationRow};
use crate::services::hashing::is_jpeg_or_png;
use crate::services::idempotency;
use crate::state::AppState;

pub const INVALID_FORMAT_MESSAGE: &str = "Only JPEG and PNG images are accepted";

/// `status` of a failed verification: face problems keep their code, the rest is `error`.
pub fn status_for_error(code: &str) -> &'static str {
    match code {
        "no_face" => "no_face",
        "multiple_faces" => "multiple_faces",
        "low_quality" => "low_quality",
        _ => "error",
    }
}

pub fn elapsed_ms(started: Instant) -> i32 {
    i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX)
}

pub fn threshold(state: &AppState) -> f64 {
    state.config.threshold.unwrap_or(DEFAULT_THRESHOLD)
}

/// A stored result, read back for a repeated idempotency key.
pub struct Replayed {
    pub body: VerifyBody,
    pub subject_id: Option<Uuid>,
}

/// Turns a stored verification into the reply the client would have got.
pub fn replay(
    row: &VerificationRow,
    kind: &str,
    image1_sha256: &str,
    image2_sha256: Option<&str>,
) -> Result<Replayed, AppError> {
    idempotency::ensure_same_request(row, kind, image1_sha256, image2_sha256)?;
    if row.status != "success" {
        return Err(idempotency::replay_error(row));
    }
    let body = idempotency::replay_body(row)
        .ok_or_else(|| AppError::internal("stored verification is incomplete"))?;
    Ok(Replayed {
        body,
        subject_id: row.subject_id,
    })
}

/// One verification request in progress.
pub struct Attempt {
    pub client_id: Uuid,
    pub key: Option<String>,
    pub kind: &'static str,
    pub subject_id: Option<Uuid>,
    pub sha1: String,
    pub sha2: Option<String>,
    /// The uploaded images, in order (one for a subject check, two for a pair).
    pub images: Vec<Bytes>,
    pub started: Instant,
}

impl Attempt {
    pub fn record(&self, status: &str) -> NewVerification {
        NewVerification {
            id: Uuid::new_v4(),
            client_id: self.client_id,
            subject_id: self.subject_id,
            kind: self.kind,
            status: status.to_owned(),
            decision: None,
            is_match: None,
            score: None,
            threshold: None,
            model_name: None,
            model_version: None,
            image1_sha256: Some(self.sha1.clone()),
            image2_sha256: self.sha2.clone(),
            image1_key: None,
            image2_key: None,
            idempotency_key: self.key.clone(),
            duration_ms: elapsed_ms(self.started),
            error_code: None,
        }
    }

    /// Looks up an earlier request with the same idempotency key and replays it.
    pub async fn find_replay(&self, state: &AppState) -> Result<Option<Replayed>, AppError> {
        let Some(key) = &self.key else {
            return Ok(None);
        };
        match idempotency::find(&state.pool, self.client_id, key).await? {
            Some(row) => replay(&row, self.kind, &self.sha1, self.sha2.as_deref()).map(Some),
            None => Ok(None),
        }
    }
}

/// What happened when storing an attempt.
pub enum Stored {
    Done,
    /// A concurrent request with the same idempotency key was stored first: answer like it.
    Replay(Result<Replayed, AppError>),
}

/// Writes the attempt (and its images, when enabled) to the database.
///
/// Files saved for an attempt that ends up not being stored are removed again.
pub async fn store(
    state: &AppState,
    attempt: &Attempt,
    mut record: NewVerification,
) -> Result<Stored, AppError> {
    let mut saved: Vec<String> = Vec::new();
    if let Some(storage) = &state.storage {
        for (index, image) in attempt.images.iter().enumerate() {
            if !is_jpeg_or_png(image) {
                continue;
            }
            let key = match storage.save(image).await {
                Ok(key) => key,
                Err(error) => {
                    storage.delete_quietly(&saved).await;
                    return Err(AppError::internal(error));
                }
            };
            saved.push(key.clone());
            if index == 0 {
                record.image1_key = Some(key);
            } else {
                record.image2_key = Some(key);
            }
        }
    }
    let cleanup = |saved: Vec<String>| async move {
        if let Some(storage) = &state.storage {
            storage.delete_quietly(&saved).await;
        }
    };

    match verifications::insert(&state.pool, &record).await {
        Ok(true) => Ok(Stored::Done),
        Ok(false) => {
            cleanup(saved).await;
            let Some(key) = &attempt.key else {
                return Err(AppError::internal("verification was not stored"));
            };
            let winner = idempotency::find(&state.pool, attempt.client_id, key)
                .await?
                .ok_or_else(|| AppError::internal("idempotency winner disappeared"))?;
            Ok(Stored::Replay(replay(
                &winner,
                attempt.kind,
                &attempt.sha1,
                attempt.sha2.as_deref(),
            )))
        }
        Err(error) => {
            cleanup(saved).await;
            Err(error.into())
        }
    }
}

/// Records a failed attempt and returns its error (or the winner's reply after a lost race).
pub async fn fail(
    state: &AppState,
    attempt: &Attempt,
    error: AppError,
) -> Result<Replayed, AppError> {
    let mut record = attempt.record(status_for_error(error.code));
    record.error_code = Some(error.code.to_owned());
    match store(state, attempt, record).await? {
        Stored::Done => Err(error),
        Stored::Replay(result) => result,
    }
}
