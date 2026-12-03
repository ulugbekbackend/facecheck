use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Debug, Clone, FromRow)]
pub struct ClientRow {
    pub id: Uuid,
    pub name: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

pub async fn insert(
    pool: &PgPool,
    id: Uuid,
    name: &str,
    api_key_hash: &str,
) -> Result<ClientRow, sqlx::Error> {
    sqlx::query_as::<_, ClientRow>(
        "INSERT INTO api_clients (id, name, api_key_hash) VALUES ($1, $2, $3) \
         RETURNING id, name, is_active, created_at",
    )
    .bind(id)
    .bind(name)
    .bind(api_key_hash)
    .fetch_one(pool)
    .await
}

pub async fn find_active_by_hash(
    pool: &PgPool,
    api_key_hash: &str,
) -> Result<Option<ClientRow>, sqlx::Error> {
    sqlx::query_as::<_, ClientRow>(
        "SELECT id, name, is_active, created_at FROM api_clients \
         WHERE api_key_hash = $1 AND is_active",
    )
    .bind(api_key_hash)
    .fetch_optional(pool)
    .await
}

pub async fn list(pool: &PgPool) -> Result<Vec<ClientRow>, sqlx::Error> {
    sqlx::query_as::<_, ClientRow>(
        "SELECT id, name, is_active, created_at FROM api_clients ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await
}

pub async fn set_active(
    pool: &PgPool,
    id: Uuid,
    is_active: bool,
) -> Result<Option<ClientRow>, sqlx::Error> {
    sqlx::query_as::<_, ClientRow>(
        "UPDATE api_clients SET is_active = $2 WHERE id = $1 \
         RETURNING id, name, is_active, created_at",
    )
    .bind(id)
    .bind(is_active)
    .fetch_optional(pool)
    .await
}

pub async fn set_key_hash(
    pool: &PgPool,
    id: Uuid,
    api_key_hash: &str,
) -> Result<Option<ClientRow>, sqlx::Error> {
    sqlx::query_as::<_, ClientRow>(
        "UPDATE api_clients SET api_key_hash = $2 WHERE id = $1 \
         RETURNING id, name, is_active, created_at",
    )
    .bind(id)
    .bind(api_key_hash)
    .fetch_optional(pool)
    .await
}
