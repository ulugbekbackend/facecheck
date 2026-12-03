//! API clients and their keys.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::repo::clients::{self, ClientRow};

pub const KEY_PREFIX: &str = "fva_";

/// `fva_` + base64url of 32 random bytes (47 characters in total).
pub fn generate_api_key() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)?;
    Ok(format!("{KEY_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
}

/// Hex sha256 of a key. Only this is stored.
pub fn hash_api_key(key: &str) -> String {
    Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum CreateClientError {
    #[error("name must be 1 to 120 characters")]
    InvalidName,
    #[error("cannot generate a key: {0}")]
    Random(#[from] getrandom::Error),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Creates a client and returns it with its new key. The key cannot be read again later.
pub async fn create_client(
    pool: &PgPool,
    name: &str,
) -> Result<(ClientRow, String), CreateClientError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(CreateClientError::InvalidName);
    }
    let key = generate_api_key()?;
    let row = clients::insert(pool, Uuid::new_v4(), name, &hash_api_key(&key)).await?;
    Ok((row, key))
}

/// Gives a client a new key. The old one stops working immediately.
pub async fn rotate_key(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<(ClientRow, String)>, CreateClientError> {
    let key = generate_api_key()?;
    let row = clients::set_key_hash(pool, id, &hash_api_key(&key)).await?;
    Ok(row.map(|row| (row, key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_format() {
        let key = generate_api_key().unwrap();
        assert_eq!(key.len(), 47);
        assert!(key.starts_with(KEY_PREFIX));
        assert!(
            key[4..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_ne!(key, generate_api_key().unwrap());
    }

    #[test]
    fn hash_is_hex_sha256() {
        assert_eq!(
            hash_api_key("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
