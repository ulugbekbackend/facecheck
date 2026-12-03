//! Pair verification (1:1).

use std::time::Instant;

use bytes::Bytes;
use uuid::Uuid;

use crate::dto::{Idempotent, VerifyBody};
use crate::engine_pool::PoolError;
use crate::error::AppError;
use crate::services::attempt::{
    Attempt, INVALID_FORMAT_MESSAGE, Replayed, Stored, fail, store, threshold,
};
use crate::services::decision::decide;
use crate::services::hashing::{is_jpeg_or_png, sha256_hex};
use crate::state::AppState;

fn replied(replayed: Replayed) -> Idempotent<VerifyBody> {
    Idempotent {
        body: replayed.body,
        replayed: true,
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
    let attempt = Attempt {
        client_id,
        key,
        kind: "pair",
        subject_id: None,
        sha1,
        sha2: Some(sha2),
        images: vec![image1.clone(), image2.clone()],
        started,
    };
    if let Some(replayed) = attempt.find_replay(state).await? {
        return Ok(replied(replayed));
    }

    for (index, image) in [(1u8, &image1), (2u8, &image2)] {
        if !is_jpeg_or_png(image) {
            let error = AppError::invalid_image(INVALID_FORMAT_MESSAGE).with_detail("image", index);
            return fail(state, &attempt, error).await.map(replied);
        }
    }

    let (first, second) = match state.engine.embed_pair(image1, image2).await {
        Ok(pair) => pair,
        // A busy server did no work, so nothing is recorded and the client may retry.
        Err(PoolError::Busy) => return Err(AppError::from_pool(PoolError::Busy)),
        Err(other) => {
            return fail(state, &attempt, AppError::from_pool(other))
                .await
                .map(replied);
        }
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
        Stored::Replay(result) => result.map(replied),
    }
}
