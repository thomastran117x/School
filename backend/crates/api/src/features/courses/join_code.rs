//! Join codes: generation, normalization and storage protection.
//!
//! A code is twelve characters of Crockford's base32 alphabet, 60 bits from the
//! operating system's random source, shown as `XXXX-XXXX-XXXX`. The alphabet has
//! no `I`, `L`, `O` or `U`; [`JoinCode::parse`] accepts any letter case, ignores
//! spaces and hyphens, and reads the look-alikes `O` as `0` and `I`/`L` as `1`.
//!
//! A code grants entry to a course, so it is treated like a credential. MySQL holds
//! only what [`JoinCodeCipher::seal`] produces:
//!
//! - an HMAC-SHA-256 digest, to find the course of a submitted code;
//! - the code under AES-256-GCM with the course id as associated data, so
//!   instructors can read it again and a ciphertext copied to another course does
//!   not open.
//!
//! Both keys are derived from `COURSE_JOIN_CODE_KEY`. A copy of the database
//! without that key reveals no code and allows no offline guessing. Changing the
//! key makes every existing code stop working; instructors then create new ones.

use std::fmt;

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use hmac::{Hmac, Mac};
use rand::{RngCore, rngs::OsRng};
use sea_orm::prelude::Uuid;
use sha2::Sha256;
use thiserror::Error;

use crate::config::JoinCodeSettings;

/// Crockford's base32 alphabet.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Characters in a code, five bits each.
const CODE_CHARS: usize = 12;
/// Characters between hyphens when a code is shown.
const GROUP_CHARS: usize = 4;
/// AES-GCM nonce size.
const NONCE_BYTES: usize = 12;
/// HMAC-SHA-256 block size.
const HMAC_BLOCK_BYTES: usize = 64;

/// A join code in canonical form. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct JoinCode(String);

impl JoinCode {
    /// Generates a fresh random code.
    pub fn generate() -> Self {
        let mut bytes = [0_u8; CODE_CHARS];
        OsRng.fill_bytes(&mut bytes);
        // 256 is a multiple of 32, so the low five bits are unbiased.
        Self(
            bytes
                .iter()
                .map(|byte| char::from(ALPHABET[usize::from(byte & 31)]))
                .collect(),
        )
    }

    /// Normalizes a typed code, or returns `None` when it cannot be one.
    pub fn parse(raw: &str) -> Option<Self> {
        let mut code = String::with_capacity(CODE_CHARS);
        for character in raw.chars() {
            let canonical = match character.to_ascii_uppercase() {
                ' ' | '-' => continue,
                'O' => '0',
                'I' | 'L' => '1',
                other => other,
            };
            let known = u8::try_from(canonical).is_ok_and(|byte| ALPHABET.contains(&byte));
            if !known || code.len() == CODE_CHARS {
                return None;
            }
            code.push(canonical);
        }
        (code.len() == CODE_CHARS).then_some(Self(code))
    }

    /// The code as shown to people: `XXXX-XXXX-XXXX`. Never log it.
    pub fn display(&self) -> String {
        let mut shown = String::with_capacity(CODE_CHARS + CODE_CHARS / GROUP_CHARS);
        for (index, character) in self.0.chars().enumerate() {
            if index > 0 && index % GROUP_CHARS == 0 {
                shown.push('-');
            }
            shown.push(character);
        }
        shown
    }
}

impl fmt::Debug for JoinCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JoinCode([REDACTED])")
    }
}

/// What MySQL stores for a code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedCode {
    /// HMAC-SHA-256 lookup digest.
    pub digest: Vec<u8>,
    /// AES-GCM nonce.
    pub nonce: Vec<u8>,
    /// Encrypted code with its authentication tag.
    pub ciphertext: Vec<u8>,
}

/// A code could not be encrypted. Carries no detail.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("join code could not be sealed")]
pub struct SealError;

/// Protects join codes with keys derived from `COURSE_JOIN_CODE_KEY`.
#[derive(Clone)]
pub struct JoinCodeCipher {
    lookup_key: [u8; 32],
    cipher: Aes256Gcm,
}

impl JoinCodeCipher {
    /// Derives the lookup and encryption keys from the validated setting.
    pub fn new(settings: &JoinCodeSettings) -> Self {
        let lookup_key = hmac_sha256(settings.key(), b"school/join-code/lookup/v1");
        let encryption_key = hmac_sha256(settings.key(), b"school/join-code/encrypt/v1");
        Self {
            lookup_key,
            cipher: Aes256Gcm::new(&encryption_key.into()),
        }
    }

    /// The digest under which `code` is stored.
    pub fn digest(&self, code: &JoinCode) -> Vec<u8> {
        hmac_sha256(&self.lookup_key, code.0.as_bytes()).to_vec()
    }

    /// Prepares `code` for storage as the code of `course_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SealError`] when encryption fails, which no valid code causes.
    pub fn seal(&self, course_id: Uuid, code: &JoinCode) -> Result<SealedCode, SealError> {
        let mut nonce = [0_u8; NONCE_BYTES];
        OsRng.fill_bytes(&mut nonce);
        let payload = Payload {
            msg: code.0.as_bytes(),
            aad: course_id.as_bytes(),
        };
        let ciphertext = self
            .cipher
            .encrypt(&Nonce::from(nonce), payload)
            .map_err(|_| SealError)?;
        Ok(SealedCode {
            digest: self.digest(code),
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }

    /// Recovers the code of `course_id`, or `None` when it was sealed for another
    /// course, with another key, or has been altered.
    pub fn open(&self, course_id: Uuid, nonce: &[u8], ciphertext: &[u8]) -> Option<JoinCode> {
        let nonce: [u8; NONCE_BYTES] = nonce.try_into().ok()?;
        let payload = Payload {
            msg: ciphertext,
            aad: course_id.as_bytes(),
        };
        let plain = self.cipher.decrypt(&Nonce::from(nonce), payload).ok()?;
        JoinCode::parse(std::str::from_utf8(&plain).ok()?)
    }
}

/// HMAC-SHA-256 of `message` under a 32-byte key.
fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    // HMAC pads short keys with zeros to the block size; doing it here avoids the
    // fallible variable-length constructor.
    let mut block = [0_u8; HMAC_BLOCK_BYTES];
    block[..key.len()].copy_from_slice(key);
    let mut mac = <Hmac<Sha256> as hmac::digest::KeyInit>::new(&block.into());
    mac.update(message);
    mac.finalize().into_bytes().into()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn cipher(byte: u8) -> JoinCodeCipher {
        JoinCodeCipher::new(&JoinCodeSettings::from_key([byte; 32]))
    }

    #[test]
    fn generated_codes_are_distinct_grouped_and_parse_back() {
        let codes: HashSet<String> = (0..200).map(|_| JoinCode::generate().display()).collect();
        assert_eq!(codes.len(), 200);
        for shown in codes {
            assert_eq!(shown.len(), 14);
            assert_eq!(shown.split('-').map(str::len).collect::<Vec<_>>(), [4; 3]);
            assert_eq!(JoinCode::parse(&shown).unwrap().display(), shown);
        }
    }

    #[test]
    fn typed_codes_are_normalized() {
        let expected = JoinCode::parse("0123-1ABC-DEFG").unwrap();
        for typed in ["O123-IABC-DEFG", "0123labcdefg", " 0123 1abc  defg "] {
            assert_eq!(JoinCode::parse(typed), Some(expected.clone()), "{typed:?}");
        }
    }

    #[test]
    fn impossible_codes_are_rejected() {
        for typed in [
            "",
            "----",
            "0123-1ABC-DEF",
            "0123-1ABC-DEFGH",
            "0123-1ABC-DEFU",
            "0123-1ABC-DEF!",
            "0123-1ABC-DEFé",
        ] {
            assert_eq!(JoinCode::parse(typed), None, "{typed:?}");
        }
    }

    #[test]
    fn sealed_codes_open_only_for_their_course_and_key() {
        let cipher = cipher(1);
        let course = Uuid::now_v7();
        let code = JoinCode::generate();
        let sealed = cipher.seal(course, &code).unwrap();

        assert_eq!(
            cipher.open(course, &sealed.nonce, &sealed.ciphertext),
            Some(code.clone())
        );
        let other_course = Uuid::now_v7();
        assert_eq!(
            cipher.open(other_course, &sealed.nonce, &sealed.ciphertext),
            None
        );
        let other_key = self::cipher(2);
        assert_eq!(
            other_key.open(course, &sealed.nonce, &sealed.ciphertext),
            None
        );
        assert_ne!(other_key.digest(&code), sealed.digest);
        let mut altered = sealed.ciphertext.clone();
        altered[0] ^= 1;
        assert_eq!(cipher.open(course, &sealed.nonce, &altered), None);
        assert_eq!(cipher.open(course, &[], &sealed.ciphertext), None);
    }

    #[test]
    fn digests_are_stable_while_ciphertexts_are_not() {
        let cipher = cipher(1);
        let course = Uuid::now_v7();
        let code = JoinCode::generate();
        let first = cipher.seal(course, &code).unwrap();
        let second = cipher.seal(course, &code).unwrap();
        assert_eq!(first.digest, second.digest);
        assert_eq!(first.digest.len(), 32);
        assert_ne!(first.ciphertext, second.ciphertext);
        assert!(first.ciphertext.len() <= 64, "must fit the column");
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        // Test case 1 uses a 20-byte key, which zero padding extends to 32 bytes.
        let mut key = [0_u8; 32];
        key[..20].fill(0x0b);
        let digest: String = hmac_sha256(&key, b"Hi There")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(
            digest,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn codes_are_redacted_from_debug_output() {
        let code = JoinCode::generate();
        assert_eq!(format!("{code:?}"), "JoinCode([REDACTED])");
    }
}
