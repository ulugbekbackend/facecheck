//! Database pool and migrations.

use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

use crate::config::Config;

/// Pool size: twice the engine workers, at least 10.
pub fn pool_size(workers: usize) -> u32 {
    u32::try_from((workers * 2).max(10)).unwrap_or(10)
}

pub async fn connect(config: &Config) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(pool_size(config.workers))
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(config.db.connect_options())
        .await
}

/// Applies all pending migrations.
pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    sqlx::migrate!("../../migrations").run(pool).await
}
