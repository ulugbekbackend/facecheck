//! History of verifications: `GET /v1/verifications` and `GET /v1/verifications/{id}`.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::auth::AuthClient;
use crate::dto::{VerificationList, VerificationOut};
use crate::error::AppError;
use crate::repo::verifications::{self, HistoryFilter, VerificationRow};
use crate::state::AppState;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;
const STATUSES: [&str; 5] = [
    "success",
    "no_face",
    "multiple_faces",
    "low_quality",
    "error",
];
const KINDS: [&str; 2] = ["pair", "subject"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/verifications", get(list))
        .route("/v1/verifications/{id}", get(get_one))
}

/// Query string as received; checked field by field so all problems are reported at once.
#[derive(Debug, Deserialize)]
pub struct ListParams {
    subject: Option<String>,
    status: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    created_from: Option<String>,
    created_to: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
}

pub fn encode_cursor(created_at: DateTime<Utc>, id: Uuid) -> String {
    let payload = json!({
        "t": created_at.to_rfc3339_opts(SecondsFormat::Micros, true),
        "i": id,
    });
    URL_SAFE_NO_PAD.encode(payload.to_string())
}

pub fn decode_cursor(cursor: &str) -> Option<(DateTime<Utc>, Uuid)> {
    let bytes = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let created_at = DateTime::parse_from_rfc3339(value.get("t")?.as_str()?).ok()?;
    let id = Uuid::parse_str(value.get("i")?.as_str()?).ok()?;
    Some((created_at.with_timezone(&Utc), id))
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// Validates the query. Returns the filter and the page size.
fn parse_params(params: ListParams) -> Result<(HistoryFilter, i64), AppError> {
    let mut errors: Vec<(&str, &str)> = Vec::new();
    let mut filter = HistoryFilter::default();

    if let Some(subject) = params.subject {
        if (1..=255).contains(&subject.chars().count()) {
            filter.subject_external_id = Some(subject);
        } else {
            errors.push(("subject", "Must be 1 to 255 characters"));
        }
    }
    if let Some(status) = params.status {
        if STATUSES.contains(&status.as_str()) {
            filter.status = Some(status);
        } else {
            errors.push(("status", "Unknown status"));
        }
    }
    if let Some(kind) = params.kind {
        if KINDS.contains(&kind.as_str()) {
            filter.kind = Some(kind);
        } else {
            errors.push(("type", "Must be pair or subject"));
        }
    }
    if let Some(value) = params.created_from {
        match parse_time(&value) {
            Some(t) => filter.created_from = Some(t),
            None => errors.push(("created_from", "Must be an ISO 8601 date and time")),
        }
    }
    if let Some(value) = params.created_to {
        match parse_time(&value) {
            Some(t) => filter.created_to = Some(t),
            None => errors.push(("created_to", "Must be an ISO 8601 date and time")),
        }
    }
    let mut limit = DEFAULT_LIMIT;
    if let Some(value) = params.limit {
        match value.parse::<i64>() {
            Ok(n) if (1..=MAX_LIMIT).contains(&n) => limit = n,
            _ => errors.push(("limit", "Must be between 1 and 200")),
        }
    }
    if let Some(cursor) = params.cursor {
        match decode_cursor(&cursor) {
            Some(position) => filter.before = Some(position),
            None => errors.push(("cursor", "Invalid cursor")),
        }
    }
    if errors.is_empty() {
        Ok((filter, limit))
    } else {
        Err(AppError::validation(&errors))
    }
}

async fn list(
    client: AuthClient,
    State(state): State<AppState>,
    params: Result<Query<ListParams>, QueryRejection>,
) -> Result<Json<VerificationList>, AppError> {
    let Query(params) =
        params.map_err(|_| AppError::validation(&[("query", "Invalid query string")]))?;
    let (filter, limit) = parse_params(params)?;
    // One extra row tells whether another page exists.
    let mut rows: Vec<VerificationRow> =
        verifications::list(&state.pool, client.id, &filter, limit + 1).await?;
    let has_more = i64::try_from(rows.len()).is_ok_and(|n| n > limit);
    if has_more {
        rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    }
    let next_cursor = if has_more {
        rows.last().map(|r| encode_cursor(r.created_at, r.id))
    } else {
        None
    };
    Ok(Json(VerificationList {
        items: rows.into_iter().map(VerificationOut::from).collect(),
        next_cursor,
    }))
}

async fn get_one(
    client: AuthClient,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<VerificationOut>, AppError> {
    let not_found = || AppError::not_found("Verification not found");
    let id = Uuid::parse_str(&id).map_err(|_| not_found())?;
    let row = verifications::get(&state.pool, client.id, id)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(row.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips_with_microseconds() {
        let created_at = DateTime::parse_from_rfc3339("2026-12-03T05:00:13.730902Z")
            .unwrap()
            .with_timezone(&Utc);
        let id = Uuid::new_v4();
        assert_eq!(
            decode_cursor(&encode_cursor(created_at, id)),
            Some((created_at, id))
        );
    }

    #[test]
    fn garbage_cursors_are_refused() {
        for bad in ["", "%%%", "e30", &URL_SAFE_NO_PAD.encode("not json")] {
            assert_eq!(decode_cursor(bad), None, "{bad}");
        }
    }
}
