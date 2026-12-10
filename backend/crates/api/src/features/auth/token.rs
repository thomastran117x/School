//! Opaque one-time token primitives shared by refresh sessions and email tokens.
//!
//! A token is 256 bits from the operating system's random source, encoded as
//! unpadded base64url. Only its SHA-256 digest is ever stored, so a Redis dump
//! cannot be replayed.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use sha2::{Digest, Sha256};

/// Number of random bytes in a token (256 bits).
const TOKEN_BYTES: usize = 32;
/// Length of a base64url-encoded token without padding.
const TOKEN_LENGTH: usize = 43;

/// Generates a 256-bit opaque token from the operating system's random source.
pub(crate) fn generate_token() -> String {
    let mut bytes = [0_u8; TOKEN_BYTES];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Returns whether `token` has the shape produced by [`generate_token`].
pub(crate) fn is_well_formed(token: &str) -> bool {
    token.len() == TOKEN_LENGTH
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Returns the lowercase hex SHA-256 digest used as a stored identifier.
pub(crate) fn hash_token(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

/// Returns the lowercase hex SHA-256 digest of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_well_formed_unique_and_hashed() {
        let first = generate_token();
        let second = generate_token();
        assert!(is_well_formed(&first));
        assert_ne!(first, second);
        assert_eq!(hash_token(&first).len(), 64);
        assert_ne!(hash_token(&first), first);
        assert!(!is_well_formed("short"));
        assert!(!is_well_formed(&format!("{}=", &first[..42])));
    }
}
