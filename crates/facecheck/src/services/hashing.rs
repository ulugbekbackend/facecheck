//! sha256 of uploaded images.

use bytes::Bytes;
use sha2::{Digest, Sha256};

/// Images below this size are hashed inline; larger ones move to a blocking thread.
const INLINE_LIMIT: usize = 256 * 1024;

fn hex_sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub async fn sha256_hex(data: &Bytes) -> String {
    if data.len() < INLINE_LIMIT {
        return hex_sha256(data);
    }
    let data = data.clone();
    tokio::task::spawn_blocking(move || hex_sha256(&data))
        .await
        .unwrap_or_default()
}

/// JPEG (`FF D8 FF`) or PNG signature.
pub fn is_jpeg_or_png(data: &[u8]) -> bool {
    data.starts_with(&[0xFF, 0xD8, 0xFF])
        || data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn small_and_large_inputs_hash_the_same_way() {
        let small = Bytes::from_static(b"abc");
        assert_eq!(
            sha256_hex(&small).await,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let large = Bytes::from(vec![7u8; INLINE_LIMIT + 1]);
        assert_eq!(sha256_hex(&large).await, hex_sha256(&large));
    }

    #[test]
    fn signatures() {
        assert!(is_jpeg_or_png(&[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(is_jpeg_or_png(&[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0
        ]));
        assert!(!is_jpeg_or_png(b"GIF89a"));
        assert!(!is_jpeg_or_png(&[0xFF, 0xD8]));
        assert!(!is_jpeg_or_png(&[]));
    }
}
