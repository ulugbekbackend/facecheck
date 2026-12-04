//! Enrolled people: enroll, check a photo against them, delete.

use std::time::Instant;

use bytes::Bytes;
use facecheck_core::Embedding;
use futures_util::future::join_all;
use serde_json::json;
use uuid::Uuid;

use crate::dto::{Idempotent, SubjectVerifyBody, VerifyBody};
use crate::engine_pool::PoolError;
use crate::error::AppError;
use crate::repo::subjects::{self, NewTemplate};
use crate::services::attempt::{
    Attempt, INVALID_FORMAT_MESSAGE, Replayed, Stored, fail, store, threshold,
};
use crate::services::decision::decide;
use crate::services::hashing::{is_jpeg_or_png, sha256_hex};
use crate::state::AppState;

#[derive(Debug)]
pub struct EnrolledTemplate {
    pub id: Uuid,
    pub quality_score: f64,
    pub model_name: String,
    pub model_version: String,
}

#[derive(Debug)]
pub struct Enrolled {
    pub subject_id: Uuid,
    pub external_id: String,
    pub created: bool,
    pub templates: Vec<EnrolledTemplate>,
}

pub const MAX_ENROLL_IMAGES: usize = 5;

pub fn validate_external_id(external_id: &str) -> Result<(), AppError> {
    if (1..=255).contains(&external_id.chars().count()) {
        Ok(())
    } else {
        Err(AppError::validation(&[(
            "external_id",
            "Must be 1 to 255 characters",
        )]))
    }
}

/// Registers (or re-registers) a person with 1 to 5 photos. All photos must be usable.
pub async fn enroll(
    state: &AppState,
    client_id: Uuid,
    external_id: &str,
    images: Vec<Bytes>,
) -> Result<Enrolled, AppError> {
    for (index, image) in images.iter().enumerate() {
        if !is_jpeg_or_png(image) {
            return Err(
                AppError::invalid_image(INVALID_FORMAT_MESSAGE).with_detail("image", index + 1)
            );
        }
    }

    let results = join_all(
        images
            .iter()
            .cloned()
            .map(|image| state.engine.embed(image)),
    )
    .await;
    let mut embedded = Vec::with_capacity(results.len());
    let mut busy = false;
    let mut crashed = None;
    for (index, result) in results.into_iter().enumerate() {
        match result {
            Ok(ok) => embedded.push(ok),
            Err(PoolError::Face { error, .. }) => {
                return Err(AppError::from_face(&error, u8::try_from(index + 1).ok()));
            }
            Err(PoolError::Busy) => busy = true,
            Err(PoolError::Internal(cause)) => crashed = Some(cause),
        }
    }
    if busy {
        return Err(AppError::from_pool(PoolError::Busy));
    }
    if let Some(cause) = crashed {
        return Err(AppError::internal(cause));
    }

    let mut new_keys: Vec<String> = Vec::new();
    if let Some(storage) = &state.storage {
        for image in &images {
            match storage.save(image).await {
                Ok(key) => new_keys.push(key),
                Err(error) => {
                    storage.delete_quietly(&new_keys).await;
                    return Err(AppError::internal(error));
                }
            }
        }
    }

    match write_templates(state, client_id, external_id, &embedded, &new_keys).await {
        Ok((enrolled, old_keys)) => {
            if let Some(storage) = &state.storage {
                storage.delete_quietly(&old_keys).await;
            }
            Ok(enrolled)
        }
        Err(error) => {
            if let Some(storage) = &state.storage {
                storage.delete_quietly(&new_keys).await;
            }
            Err(error)
        }
    }
}

async fn write_templates(
    state: &AppState,
    client_id: Uuid,
    external_id: &str,
    embedded: &[facecheck_core::EmbedResult],
    keys: &[String],
) -> Result<(Enrolled, Vec<String>), AppError> {
    let model = state.engine.model();
    let mut tx = state.pool.begin().await?;

    // Concurrent enrollments of one person queue up on the subject row.
    let (subject_id, created) = match subjects::lock_active(&mut tx, client_id, external_id).await?
    {
        Some(id) => (id, false),
        None => match subjects::insert_if_absent(&mut tx, client_id, external_id).await? {
            Some(id) => (id, true),
            // Someone else created it between our two statements.
            None => {
                let id = subjects::lock_active(&mut tx, client_id, external_id)
                    .await?
                    .ok_or_else(|| AppError::internal("subject vanished during enroll"))?;
                (id, false)
            }
        },
    };

    let old_keys = subjects::template_image_keys(&mut tx, subject_id).await?;
    subjects::delete_templates(&mut tx, subject_id).await?;
    let mut templates = Vec::with_capacity(embedded.len());
    for (index, result) in embedded.iter().enumerate() {
        let id = Uuid::new_v4();
        let quality_score = result.quality_score;
        subjects::insert_template(
            &mut tx,
            &NewTemplate {
                id,
                subject_id,
                embedding: &result.embedding.to_bytes(),
                model_name: &model.name,
                model_version: &model.version,
                quality_score,
                image_key: keys.get(index).map(String::as_str),
            },
        )
        .await?;
        templates.push(EnrolledTemplate {
            id,
            quality_score,
            model_name: model.name.clone(),
            model_version: model.version.clone(),
        });
    }
    tx.commit().await?;
    Ok((
        Enrolled {
            subject_id,
            external_id: external_id.to_owned(),
            created,
            templates,
        },
        old_keys,
    ))
}

fn replied(replayed: Replayed) -> Result<Idempotent<SubjectVerifyBody>, AppError> {
    let subject_id = replayed
        .subject_id
        .ok_or_else(|| AppError::internal("stored check has no subject"))?;
    Ok(Idempotent {
        body: SubjectVerifyBody {
            base: replayed.body,
            subject_id,
            templates_compared: None,
        },
        replayed: true,
    })
}

/// Checks a photo against everything enrolled for a person; the best match counts.
pub async fn verify_subject(
    state: &AppState,
    client_id: Uuid,
    key: Option<String>,
    external_id: &str,
    image: Bytes,
) -> Result<Idempotent<SubjectVerifyBody>, AppError> {
    let started = Instant::now();
    let mut attempt = Attempt {
        client_id,
        key,
        kind: "subject",
        subject_id: None,
        sha1: sha256_hex(&image).await,
        sha2: None,
        images: vec![image.clone()],
        started,
    };
    if let Some(replayed) = attempt.find_replay(state).await? {
        return replied(replayed);
    }

    // No database connection is held from here on while the engine works.
    let Some(subject_id) = subjects::find_active(&state.pool, client_id, external_id).await? else {
        return match fail(state, &attempt, AppError::subject_not_found()).await {
            Ok(replayed) => replied(replayed),
            Err(error) => Err(error),
        };
    };
    attempt.subject_id = Some(subject_id);

    if !is_jpeg_or_png(&image) {
        let error = AppError::invalid_image(INVALID_FORMAT_MESSAGE);
        return fail(state, &attempt, error).await.and_then(replied);
    }
    let embedded = match state.engine.embed(image).await {
        Ok(result) => result,
        Err(PoolError::Busy) => return Err(AppError::from_pool(PoolError::Busy)),
        Err(other) => {
            return fail(state, &attempt, AppError::from_pool(other))
                .await
                .and_then(replied);
        }
    };

    let model = state.engine.model();
    let stored = subjects::templates(&state.pool, subject_id).await?;
    let mut best: Option<f32> = None;
    let mut compared = 0usize;
    for template in stored
        .iter()
        .filter(|t| t.model_name == model.name && t.model_version == model.version)
    {
        let Some(other) = Embedding::from_bytes(&template.embedding) else {
            continue;
        };
        compared += 1;
        let score = embedded.embedding.similarity(&other);
        best = Some(best.map_or(score, |b| b.max(score)));
    }
    let Some(best) = best else {
        let mut enrolled: Vec<String> = stored
            .iter()
            .map(|t| format!("{}:{}", t.model_name, t.model_version))
            .collect();
        enrolled.sort();
        enrolled.dedup();
        let error = AppError::model_mismatch(json!({
            "current_model": format!("{}:{}", model.name, model.version),
            "enrolled_models": enrolled,
        }));
        return fail(state, &attempt, error).await.and_then(replied);
    };

    let score = f64::from(best);
    let threshold = threshold(state);
    let decision = decide(score, threshold, state.config.review_margin);
    let mut record = attempt.record("success");
    record.decision = Some(decision.as_str());
    record.is_match = Some(decision.is_match());
    record.score = Some(score);
    record.threshold = Some(threshold);
    record.model_name = Some(model.name.clone());
    record.model_version = Some(model.version.clone());
    let body = SubjectVerifyBody {
        base: VerifyBody {
            id: record.id,
            is_match: decision.is_match(),
            score,
            threshold,
            decision: decision.as_str().to_owned(),
            model_name: model.name.clone(),
            model_version: model.version.clone(),
            duration_ms: record.duration_ms,
        },
        subject_id,
        templates_compared: Some(compared),
    };
    match store(state, &attempt, record).await? {
        Stored::Done => Ok(Idempotent {
            body,
            replayed: false,
        }),
        Stored::Replay(result) => result.and_then(replied),
    }
}

/// Forgets a person: their templates and the photos of all their checks go away, while the
/// check records themselves stay.
pub async fn delete_subject(
    state: &AppState,
    client_id: Uuid,
    external_id: &str,
) -> Result<(), AppError> {
    let mut tx = state.pool.begin().await?;
    let subject_id = subjects::lock_active(&mut tx, client_id, external_id)
        .await?
        .ok_or_else(AppError::subject_not_found)?;
    let mut keys = subjects::template_image_keys(&mut tx, subject_id).await?;
    keys.extend(subjects::verification_image_keys(&mut tx, subject_id).await?);
    subjects::delete_templates(&mut tx, subject_id).await?;
    subjects::clear_verification_image_keys(&mut tx, subject_id).await?;
    subjects::soft_delete(&mut tx, subject_id).await?;
    tx.commit().await?;
    if let Some(storage) = &state.storage {
        storage.delete_quietly(&keys).await;
    }
    Ok(())
}
