//! API key and admin key authentication.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::error::AppError;
use crate::repo::clients;
use crate::services::client::hash_api_key;
use crate::state::AppState;

pub const API_KEY_HEADER: &str = "x-api-key";
pub const ADMIN_KEY_HEADER: &str = "x-admin-key";

/// The authenticated client of a request. Taking it as an argument also applies the
/// client's rate limit, after authentication.
#[derive(Debug, Clone)]
pub struct AuthClient {
    pub id: Uuid,
    pub name: String,
}

impl FromRequestParts<AppState> for AuthClient {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let key = parts
            .headers
            .get(API_KEY_HEADER)
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty())
            .ok_or_else(AppError::unauthorized)?;
        let client = clients::find_active_by_hash(&state.pool, &hash_api_key(key))
            .await?
            .ok_or_else(AppError::unauthorized)?;
        state
            .rate_limiter
            .check(client.id)
            .map_err(AppError::rate_limited)?;
        Ok(Self {
            id: client.id,
            name: client.name,
        })
    }
}

/// Proof that the request carried the right `X-Admin-Key`.
#[derive(Debug, Clone, Copy)]
pub struct AdminAuth;

fn digest(value: &[u8]) -> [u8; 32] {
    Sha256::digest(value).into()
}

impl FromRequestParts<AppState> for AdminAuth {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        // No configured key means the admin API does not exist.
        let Some(expected) = &state.config.admin_api_key else {
            return Err(AppError::not_found("Not found"));
        };
        let given = parts
            .headers
            .get(ADMIN_KEY_HEADER)
            .map_or(&b""[..], |v| v.as_bytes());
        // Hashing first makes the comparison independent of the key length.
        let same = digest(given).ct_eq(&digest(expected.expose().as_bytes()));
        if same.into() {
            Ok(Self)
        } else {
            Err(AppError::unauthorized())
        }
    }
}
