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
