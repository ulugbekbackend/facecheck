//! Shared application state.

use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;
use crate::engine_pool::EnginePool;
use crate::rate_limit::{RateLimiter, system_clock};

/// Identifies the model behind the engine.
#[derive(Debug, Clone)]
pub struct ModelInfo {
    pub name: String,
    pub version: String,
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub engine: Arc<EnginePool>,
    pub rate_limiter: Arc<RateLimiter>,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config, engine: Arc<EnginePool>) -> Self {
        let rate_limiter = Arc::new(RateLimiter::new(
            config.rate_limit_per_minute,
            system_clock(),
        ));
        Self {
            pool,
            config: Arc::new(config),
            engine,
            rate_limiter,
        }
    }
}
