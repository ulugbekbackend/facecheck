//! Removing old stored images (`facecheck purge-images`).

use sqlx::PgPool;
use sqlx::Row;
use uuid::Uuid;

use crate::storage::LocalStorage;

/// Rows handled per round.
pub const BATCH_SIZE: i64 = 500;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PurgeReport {
    /// Verifications whose images were removed.
    pub verifications: usize,
    pub batches: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum PurgeError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("cannot remove image file {key}: {source}")]
    File { key: String, source: std::io::Error },
}

/// Deletes the image files of verifications older than `retention_days`, 500 at a time.
///
/// For every batch the files go first and the database keys are cleared afterwards, so a
/// crash in between only leaves keys pointing at files that are already gone (which a later
/// run handles, as a missing file is not an error).
pub async fn purge_images(
    pool: &PgPool,
    storage: &LocalStorage,
    retention_days: u32,
) -> Result<PurgeReport, PurgeError> {
    let mut report = PurgeReport::default();
    loop {
        let rows = sqlx::query(
            "SELECT id, image1_key, image2_key FROM verifications \
             WHERE created_at < now() - make_interval(days => $1) \
               AND (image1_key IS NOT NULL OR image2_key IS NOT NULL) \
             ORDER BY created_at, id LIMIT $2",
        )
        .bind(i32::try_from(retention_days).unwrap_or(i32::MAX))
        .bind(BATCH_SIZE)
        .fetch_all(pool)
        .await?;
        if rows.is_empty() {
            return Ok(report);
        }

        let mut ids: Vec<Uuid> = Vec::with_capacity(rows.len());
        for row in &rows {
            ids.push(row.get("id"));
            for column in ["image1_key", "image2_key"] {
                let key: Option<String> = row.get(column);
                if let Some(key) = key {
                    storage
                        .delete(&key)
                        .await
                        .map_err(|source| PurgeError::File { key, source })?;
                }
            }
        }
        sqlx::query(
            "UPDATE verifications SET image1_key = NULL, image2_key = NULL WHERE id = ANY($1)",
        )
        .bind(&ids)
        .execute(pool)
        .await?;
        report.verifications += ids.len();
        report.batches += 1;
    }
}
