//! Client management (requires `X-Admin-Key`).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{patch, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::AdminAuth;
use crate::error::AppError;
use crate::extract::ApiJson;
use crate::repo::clients::{self, ClientRow};
use crate::services::client::{self, CreateClientError};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/admin/clients", post(create).get(list))
        .route("/v1/admin/clients/{id}", patch(update))
        .route("/v1/admin/clients/{id}/rotate-key", post(rotate_key))
}

/// An API client.
#[derive(Debug, Serialize, ToSchema)]
pub struct ClientOut {
    pub id: Uuid,
    pub name: String,
    pub is_active: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl From<ClientRow> for ClientOut {
    fn from(row: ClientRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            is_active: row.is_active,
            created_at: row.created_at,
        }
    }
}

/// A client together with its API key. The key is shown only in this response.
#[derive(Debug, Serialize, ToSchema)]
pub struct ClientWithKey {
    #[serde(flatten)]
    pub client: ClientOut,
    pub api_key: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateClient {
    pub name: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateClient {
    pub is_active: bool,
}

fn parse_id(raw: &str) -> Result<Uuid, AppError> {
    Uuid::parse_str(raw).map_err(|_| AppError::validation(&[("id", "Invalid client id")]))
}

fn create_error(err: CreateClientError) -> AppError {
    match err {
        CreateClientError::InvalidName => {
            AppError::validation(&[("name", "Name must be 1 to 120 characters")])
        }
        other => AppError::internal(other),
    }
}

async fn create(
    _: AdminAuth,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<CreateClient>,
) -> Result<(StatusCode, Json<ClientWithKey>), AppError> {
    let (row, api_key) = client::create_client(&state.pool, &body.name)
        .await
        .map_err(create_error)?;
    Ok((
        StatusCode::CREATED,
        Json(ClientWithKey {
            client: row.into(),
            api_key,
        }),
    ))
}

async fn list(
    _: AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<Vec<ClientOut>>, AppError> {
    let rows = clients::list(&state.pool).await?;
    Ok(Json(rows.into_iter().map(ClientOut::from).collect()))
}

async fn update(
    _: AdminAuth,
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<UpdateClient>,
) -> Result<Json<ClientOut>, AppError> {
    let id = parse_id(&id)?;
    let row = clients::set_active(&state.pool, id, body.is_active)
        .await?
        .ok_or_else(|| AppError::not_found("Client not found"))?;
    Ok(Json(row.into()))
}

async fn rotate_key(
    _: AdminAuth,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ClientWithKey>, AppError> {
    let id = parse_id(&id)?;
    let (row, api_key) = client::rotate_key(&state.pool, id)
        .await
        .map_err(create_error)?
        .ok_or_else(|| AppError::not_found("Client not found"))?;
    Ok(Json(ClientWithKey {
        client: row.into(),
        api_key,
    }))
}
