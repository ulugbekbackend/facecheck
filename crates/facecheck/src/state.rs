//! Shared application state.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Identifies the model behind the engine.
#[derive(Debug, Clone)]
pub struct ModelInfo {
    pub name: String,
    pub version: String,
}

/// What the readiness probe needs from the engine.
pub trait EngineHealth: Send + Sync {
    /// Pings the engine, bypassing any request queue.
    fn ping(&self) -> BoxFuture<'_, Result<ModelInfo, String>>;
}

/// Always-healthy engine health, for tests.
pub struct StaticEngineHealth(pub ModelInfo);

impl EngineHealth for StaticEngineHealth {
    fn ping(&self) -> BoxFuture<'_, Result<ModelInfo, String>> {
        let info = self.0.clone();
        Box::pin(async move { Ok(info) })
    }
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub engine: Arc<dyn EngineHealth>,
}
