use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

/// A verification as stored.
#[derive(Debug, Clone, FromRow)]
pub struct VerificationRow {
    pub id: Uuid,
    pub subject_id: Option<Uuid>,
    #[sqlx(rename = "type")]
    pub kind: String,
    pub status: String,
    pub decision: Option<String>,
    pub is_match: Option<bool>,
    pub score: Option<f64>,
    pub threshold: Option<f64>,
    pub model_name: Option<String>,
    pub model_version: Option<String>,
    pub image1_sha256: Option<String>,
    pub image2_sha256: Option<String>,
    pub error_code: Option<String>,
    pub duration_ms: i32,
    pub created_at: OffsetDateTime,
}

const COLUMNS: &str = "id, subject_id, type, status, decision, is_match, score, threshold, \
    model_name, model_version, image1_sha256, image2_sha256, error_code, duration_ms, created_at";

/// A verification to be stored.
#[derive(Debug, Clone)]
pub struct NewVerification {
    pub id: Uuid,
    pub client_id: Uuid,
    pub subject_id: Option<Uuid>,
    pub kind: &'static str,
    pub status: String,
    pub decision: Option<&'static str>,
    pub is_match: Option<bool>,
    pub score: Option<f64>,
    pub threshold: Option<f64>,
    pub model_name: Option<String>,
    pub model_version: Option<String>,
    pub image1_sha256: Option<String>,
    pub image2_sha256: Option<String>,
    pub image1_key: Option<String>,
    pub image2_key: Option<String>,
    pub idempotency_key: Option<String>,
    pub duration_ms: i32,
    pub error_code: Option<String>,
}

/// Stores a verification. Returns `false` when the idempotency key was already taken by a
/// concurrent request (nothing is written then).
pub async fn insert(pool: &PgPool, v: &NewVerification) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "INSERT INTO verifications (id, client_id, subject_id, type, status, decision, is_match, \
         score, threshold, model_name, model_version, image1_sha256, image2_sha256, image1_key, \
         image2_key, idempotency_key, duration_ms, error_code) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18) \
         ON CONFLICT ON CONSTRAINT uq_verifications_client_idem DO NOTHING",
    )
    .bind(v.id)
    .bind(v.client_id)
    .bind(v.subject_id)
    .bind(v.kind)
    .bind(&v.status)
    .bind(v.decision)
    .bind(v.is_match)
    .bind(v.score)
    .bind(v.threshold)
    .bind(&v.model_name)
    .bind(&v.model_version)
    .bind(&v.image1_sha256)
    .bind(&v.image2_sha256)
    .bind(&v.image1_key)
    .bind(&v.image2_key)
    .bind(&v.idempotency_key)
    .bind(v.duration_ms)
    .bind(&v.error_code)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn find_by_idempotency(
    pool: &PgPool,
    client_id: Uuid,
    key: &str,
) -> Result<Option<VerificationRow>, sqlx::Error> {
    sqlx::query_as::<_, VerificationRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM verifications WHERE client_id = $1 AND idempotency_key = $2"
    )))
    .bind(client_id)
    .bind(key)
    .fetch_optional(pool)
    .await
}

pub async fn get(
    pool: &PgPool,
    client_id: Uuid,
    id: Uuid,
) -> Result<Option<VerificationRow>, sqlx::Error> {
    sqlx::query_as::<_, VerificationRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM verifications WHERE client_id = $1 AND id = $2"
    )))
    .bind(client_id)
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Filters of the history listing. Every field is optional.
#[derive(Debug, Default)]
pub struct HistoryFilter {
    pub subject_external_id: Option<String>,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub created_from: Option<OffsetDateTime>,
    pub created_to: Option<OffsetDateTime>,
    /// Only rows strictly older than this `(created_at, id)` position.
    pub before: Option<(OffsetDateTime, Uuid)>,
}

/// Newest first; ties on `created_at` are ordered by `id`.
pub async fn list(
    pool: &PgPool,
    client_id: Uuid,
    filter: &HistoryFilter,
    limit: i64,
) -> Result<Vec<VerificationRow>, sqlx::Error> {
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new(format!(
        "SELECT {COLUMNS} FROM verifications WHERE client_id = "
    ));
    query.push_bind(client_id);
    if let Some(external_id) = &filter.subject_external_id {
        query.push(" AND subject_id IN (SELECT id FROM subjects WHERE client_id = ");
        query.push_bind(client_id);
        query.push(" AND external_id = ");
        query.push_bind(external_id);
        query.push(")");
    }
    if let Some(status) = &filter.status {
        query.push(" AND status = ");
        query.push_bind(status);
    }
    if let Some(kind) = &filter.kind {
        query.push(" AND type = ");
        query.push_bind(kind);
    }
    if let Some(from) = filter.created_from {
        query.push(" AND created_at >= ");
        query.push_bind(from);
    }
    if let Some(to) = filter.created_to {
        query.push(" AND created_at <= ");
        query.push_bind(to);
    }
    if let Some((created_at, id)) = filter.before {
        query.push(" AND (created_at, id) < (");
        query.push_bind(created_at);
        query.push(", ");
        query.push_bind(id);
        query.push(")");
    }
    query.push(" ORDER BY created_at DESC, id DESC LIMIT ");
    query.push_bind(limit);
    query
        .build_query_as::<VerificationRow>()
        .fetch_all(pool)
        .await
}
