use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

/// The active subject of a client, locked until the transaction ends.
pub async fn lock_active(
    conn: &mut PgConnection,
    client_id: Uuid,
    external_id: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM subjects \
         WHERE client_id = $1 AND external_id = $2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(client_id)
    .bind(external_id)
    .fetch_optional(conn)
    .await
}

/// Creates the subject unless a concurrent request created it first.
pub async fn insert_if_absent(
    conn: &mut PgConnection,
    client_id: Uuid,
    external_id: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO subjects (id, client_id, external_id) VALUES ($1, $2, $3) \
         ON CONFLICT (client_id, external_id) WHERE deleted_at IS NULL DO NOTHING RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(client_id)
    .bind(external_id)
    .fetch_optional(conn)
    .await
}

pub async fn find_active(
    pool: &PgPool,
    client_id: Uuid,
    external_id: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM subjects \
         WHERE client_id = $1 AND external_id = $2 AND deleted_at IS NULL",
    )
    .bind(client_id)
    .bind(external_id)
    .fetch_optional(pool)
    .await
}

pub async fn template_image_keys(
    conn: &mut PgConnection,
    subject_id: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT image_key FROM face_templates WHERE subject_id = $1 AND image_key IS NOT NULL",
    )
    .bind(subject_id)
    .fetch_all(conn)
    .await
}

pub async fn delete_templates(
    conn: &mut PgConnection,
    subject_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM face_templates WHERE subject_id = $1")
        .bind(subject_id)
        .execute(conn)
        .await?;
    Ok(())
}

pub struct NewTemplate<'a> {
    pub id: Uuid,
    pub subject_id: Uuid,
    pub embedding: &'a [u8],
    pub model_name: &'a str,
    pub model_version: &'a str,
    pub quality_score: f64,
    pub image_key: Option<&'a str>,
}

pub async fn insert_template(
    conn: &mut PgConnection,
    t: &NewTemplate<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO face_templates \
         (id, subject_id, embedding, model_name, model_version, quality_score, image_key) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(t.id)
    .bind(t.subject_id)
    .bind(t.embedding)
    .bind(t.model_name)
    .bind(t.model_version)
    .bind(t.quality_score)
    .bind(t.image_key)
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Debug, FromRow)]
pub struct TemplateRow {
    pub embedding: Vec<u8>,
    pub model_name: String,
    pub model_version: String,
}

pub async fn templates(pool: &PgPool, subject_id: Uuid) -> Result<Vec<TemplateRow>, sqlx::Error> {
    sqlx::query_as::<_, TemplateRow>(
        "SELECT embedding, model_name, model_version FROM face_templates \
         WHERE subject_id = $1 ORDER BY created_at, id",
    )
    .bind(subject_id)
    .fetch_all(pool)
    .await
}

/// Files of the checks made against a subject.
pub async fn verification_image_keys(
    conn: &mut PgConnection,
    subject_id: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT k FROM verifications, LATERAL (VALUES (image1_key), (image2_key)) AS keys(k) \
         WHERE subject_id = $1 AND k IS NOT NULL",
    )
    .bind(subject_id)
    .fetch_all(conn)
    .await
}

pub async fn clear_verification_image_keys(
    conn: &mut PgConnection,
    subject_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE verifications SET image1_key = NULL, image2_key = NULL WHERE subject_id = $1",
    )
    .bind(subject_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn soft_delete(conn: &mut PgConnection, subject_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE subjects SET deleted_at = now() WHERE id = $1")
        .bind(subject_id)
        .execute(conn)
        .await?;
    Ok(())
}
