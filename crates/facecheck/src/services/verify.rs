//! Pair verification (1:1) with failure recording and idempotent replay.

use std::time::Instant;

use bytes::Bytes;
use facecheck_core::DEFAULT_THRESHOLD;
use uuid::Uuid;

use crate::dto::{Idempotent, VerifyBody};
use crate::engine_pool::PoolError;
use crate::error::AppError;
use crate::repo::verifications::{self, NewVerification, VerificationRow};
use crate::services::decision::decide;
use crate::services::hashing::{is_jpeg_or_png, sha256_hex};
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

/// Turns a stored verification into the reply the client would have got.
pub fn replay(
    row: &VerificationRow,
    kind: &str,
    image1_sha256: &str,
    image2_sha256: Option<&str>,
) -> Result<Idempotent<VerifyBody>, AppError> {
    idempotency::ensure_same_request(row, kind, image1_sha256, image2_sha256)?;
    if row.status != "success" {
        return Err(idempotency::replay_error(row));
    }
    let body = idempotency::replay_body(row)
        .ok_or_else(|| AppError::internal("stored verification is incomplete"))?;
    Ok(Idempotent {
        body,
        replayed: true,
    })
}

struct Attempt {
    client_id: Uuid,
    key: Option<String>,
    sha1: String,
    sha2: String,
    started: Instant,
}

impl Attempt {
    fn record(&self, status: &str) -> NewVerification {
        NewVerification {
            id: Uuid::new_v4(),
            client_id: self.client_id,
            subject_id: None,
            kind: "pair",
            status: status.to_owned(),
            decision: None,
            is_match: None,
            score: None,
            threshold: None,
            model_name: None,
            model_version: None,
            image1_sha256: Some(self.sha1.clone()),
            image2_sha256: Some(self.sha2.clone()),
            image1_key: None,
            image2_key: None,
            idempotency_key: self.key.clone(),
            duration_ms: elapsed_ms(self.started),
            error_code: None,
        }
    }
}

/// What happened when storing an attempt.
enum Stored {
    Done,
    /// A concurrent request with the same idempotency key was stored first: answer like it.
    Replay(Result<Idempotent<VerifyBody>, AppError>),
}

async fn store(
    state: &AppState,
    attempt: &Attempt,
    record: NewVerification,
) -> Result<Stored, AppError> {
    if verifications::insert(&state.pool, &record).await? {
        return Ok(Stored::Done);
    }
    let Some(key) = &attempt.key else {
        return Err(AppError::internal("verification was not stored"));
    };
    let winner = idempotency::find(&state.pool, attempt.client_id, key)
        .await?
        .ok_or_else(|| AppError::internal("idempotency winner disappeared"))?;
    Ok(Stored::Replay(replay(
        &winner,
        "pair",
        &attempt.sha1,
        Some(&attempt.sha2),
    )))
}

async fn fail(
    state: &AppState,
    attempt: &Attempt,
    error: AppError,
) -> Result<Idempotent<VerifyBody>, AppError> {
    let mut record = attempt.record(status_for_error(error.code));
    record.error_code = Some(error.code.to_owned());
    match store(state, attempt, record).await? {
        Stored::Done => Err(error),
        Stored::Replay(result) => result,
    }
}

/// Compares two images. Every attempt that got past request validation is recorded.
pub async fn verify_pair(
    state: &AppState,
    client_id: Uuid,
    key: Option<String>,
    image1: Bytes,
    image2: Bytes,
) -> Result<Idempotent<VerifyBody>, AppError> {
    let started = Instant::now();
    let (sha1, sha2) = tokio::join!(sha256_hex(&image1), sha256_hex(&image2));
    if let Some(key) = &key
        && let Some(row) = idempotency::find(&state.pool, client_id, key).await?
    {
        return replay(&row, "pair", &sha1, Some(&sha2));
    }
    let attempt = Attempt {
        client_id,
        key,
        sha1,
        sha2,
        started,
    };

    for (index, image) in [(1u8, &image1), (2u8, &image2)] {
        if !is_jpeg_or_png(image) {
            let error = AppError::invalid_image(INVALID_FORMAT_MESSAGE).with_detail("image", index);
            return fail(state, &attempt, error).await;
        }
    }

    let (first, second) = match state.engine.embed_pair(image1, image2).await {
        Ok(pair) => pair,
        // A busy server did no work, so nothing is recorded and the client may retry.
        Err(PoolError::Busy) => return Err(AppError::from_pool(PoolError::Busy)),
        Err(other) => return fail(state, &attempt, AppError::from_pool(other)).await,
    };

    let score = f64::from(first.embedding.similarity(&second.embedding));
    let threshold = threshold(state);
    let decision = decide(score, threshold, state.config.review_margin);
    let model = state.engine.model();
    let mut record = attempt.record("success");
    record.decision = Some(decision.as_str());
    record.is_match = Some(decision.is_match());
    record.score = Some(score);
    record.threshold = Some(threshold);
    record.model_name = Some(model.name.clone());
    record.model_version = Some(model.version.clone());
    let body = VerifyBody {
        id: record.id,
        is_match: decision.is_match(),
        score,
        threshold,
        decision: decision.as_str().to_owned(),
        model_name: model.name.clone(),
        model_version: model.version.clone(),
        duration_ms: record.duration_ms,
    };
    match store(state, &attempt, record).await? {
        Stored::Done => Ok(Idempotent {
            body,
            replayed: false,
        }),
        Stored::Replay(result) => result,
    }
}
