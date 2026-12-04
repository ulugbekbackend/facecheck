//! Liveness and readiness probes (no authentication).

use std::time::Duration;

use crate::dto::{ReadyOut, StatusOut};
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::error::AppError;
use crate::state::AppState;

const READY_TIMEOUT: Duration = Duration::from_secs(10);

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
}

async fn live() -> Json<StatusOut> {
    Json(StatusOut {
        status: "ok".into(),
    })
}

async fn ready(State(state): State<AppState>) -> Result<Json<ReadyOut>, AppError> {
    let probe = async {
        sqlx::query("SELECT 1")
            .execute(&state.pool)
            .await
            .map_err(|e| format!("database: {e}"))?;
        state.engine.ping().map_err(|e| format!("engine: {e}"))
    };
    let outcome = tokio::time::timeout(READY_TIMEOUT, probe).await;
    match outcome {
        Ok(Ok(model)) => Ok(Json(ReadyOut {
            status: "ok".into(),
            model_name: model.name,
            model_version: model.version,
        })),
        Ok(Err(reason)) => {
            tracing::warn!(reason = %reason, "readiness check failed");
            Err(AppError::server_busy("Service is not ready"))
        }
        Err(_) => {
            tracing::warn!("readiness check timed out");
            Err(AppError::server_busy("Service is not ready"))
        }
    }
}
