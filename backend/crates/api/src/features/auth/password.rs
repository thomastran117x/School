//! Password policy and Argon2id hashing.
//!
//! # Policy
//!
//! A password must be [`MIN_PASSWORD_CHARS`]–[`MAX_PASSWORD_CHARS`] characters and
//! must not be only whitespace. Length is the only composition rule (NIST SP
//! 800-63B); the upper bound caps hashing cost per request.
//!
//! # Hashing
//!
//! [`PasswordHashing`] produces Argon2id PHC strings with the OWASP-recommended
//! parameters `m=19456 KiB, t=2, p=1` and a fresh random salt. Hashing is
//! CPU- and memory-bound, so it runs on Tokio's blocking pool behind a semaphore
//! sized to the machine's parallelism: a burst of signups or logins queues
//! instead of exhausting memory.
//!
//! [`PasswordHashing::verify_dummy`] performs one verification against a fixed
//! hash with the same parameters, so a login for an unknown account costs the
//! same time as a real one and response timing does not reveal which accounts
//! exist.

use std::{borrow::Cow, sync::Arc, thread};

use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{
        self, PasswordHash as PhcHash, PasswordHasher as _, PasswordVerifier as _, SaltString,
    },
};
use rand::rngs::OsRng;
use thiserror::Error;
use tokio::sync::Semaphore;
use validator::ValidationError;

use super::identity::PasswordHash;

/// Minimum password length, in characters.
pub const MIN_PASSWORD_CHARS: usize = 12;
/// Maximum password length, in characters.
pub const MAX_PASSWORD_CHARS: usize = 128;

/// Argon2id memory cost in KiB (OWASP: 19 MiB).
const MEMORY_KIB: u32 = 19_456;
/// Argon2id iterations.
const ITERATIONS: u32 = 2;
/// Argon2id lanes.
const PARALLELISM: u32 = 1;

/// A hash with production parameters whose password is unknown, used only to
/// spend equal time on logins for accounts without a local credential.
#[allow(dead_code)] // Consumed by login (AUTH-02).
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNo";

/// Validates a password against the policy.
///
/// Use with `#[validate(custom(function = "password::validate_policy"))]`. Error
/// codes are `blank`, `too_short` and `too_long`; messages never echo input.
pub fn validate_policy(password: &str) -> Result<(), ValidationError> {
    let length = password.chars().count();
    let (code, message) = if password.trim().is_empty() {
        ("blank", "password must not be empty or only whitespace")
    } else if length < MIN_PASSWORD_CHARS {
        ("too_short", "password must be at least 12 characters")
    } else if length > MAX_PASSWORD_CHARS {
        ("too_long", "password must be at most 128 characters")
    } else {
        return Ok(());
    };
    Err(ValidationError::new(code).with_message(Cow::Borrowed(message)))
}

/// Hashing or verification could not run. Carries no password or hash data.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum PasswordError {
    /// The blocking task failed or the hasher rejected its own parameters.
    #[error("password hashing failed")]
    Hashing,
    /// A stored hash could not be parsed.
    #[error("stored password hash is malformed")]
    MalformedHash,
}

/// Argon2id hasher shared by signup and login.
#[derive(Clone)]
pub struct PasswordHashing {
    /// Bounds concurrent hash computations.
    permits: Arc<Semaphore>,
}

impl Default for PasswordHashing {
    fn default() -> Self {
        Self::new()
    }
}

impl PasswordHashing {
    /// Creates a hasher allowing up to twice the available parallelism at once.
    pub fn new() -> Self {
        let parallelism = thread::available_parallelism().map_or(2, usize::from);
        Self {
            permits: Arc::new(Semaphore::new(parallelism.saturating_mul(2).max(1))),
        }
    }

    /// Hashes `password` with a fresh salt.
    ///
    /// # Errors
    ///
    /// Returns [`PasswordError::Hashing`] if the blocking task cannot complete.
    pub async fn hash(&self, password: String) -> Result<PasswordHash, PasswordError> {
        let phc = self
            .blocking(move || {
                let salt = SaltString::generate(&mut OsRng);
                argon2()
                    .hash_password(password.as_bytes(), &salt)
                    .map(|hash| hash.to_string())
                    .map_err(|_| PasswordError::Hashing)
            })
            .await??;
        PasswordHash::new(phc).map_err(|_| PasswordError::Hashing)
    }

    /// Returns whether `password` matches `hash`, in constant time.
    #[allow(dead_code)] // Consumed by login (AUTH-02).
    ///
    /// # Errors
    ///
    /// Returns [`PasswordError::MalformedHash`] when the stored hash cannot be
    /// parsed, and [`PasswordError::Hashing`] if the blocking task fails.
    pub async fn verify(
        &self,
        password: String,
        hash: PasswordHash,
    ) -> Result<bool, PasswordError> {
        self.blocking(move || verify_phc(&password, hash.expose()))
            .await?
    }

    /// Spends one verification's worth of time without a real credential.
    #[allow(dead_code)] // Consumed by login (AUTH-02).
    ///
    /// The outcome is always "no match"; it exists only to equalize timing.
    pub async fn verify_dummy(&self, password: String) {
        let _ = self
            .blocking(move || verify_phc(&password, DUMMY_HASH))
            .await;
    }

    /// Runs `work` on the blocking pool once a permit is available.
    async fn blocking<T, F>(&self, work: F) -> Result<T, PasswordError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| PasswordError::Hashing)?;
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|_| PasswordError::Hashing)
    }
}

/// Verifies against a PHC string, using the parameters recorded in the hash.
#[allow(dead_code)] // Consumed by login (AUTH-02).
fn verify_phc(password: &str, phc: &str) -> Result<bool, PasswordError> {
    let parsed = PhcHash::new(phc).map_err(|_| PasswordError::MalformedHash)?;
    match argon2().verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(password_hash::Error::Password) => Ok(false),
        Err(_) => Err(PasswordError::MalformedHash),
    }
}

/// The configured Argon2id instance.
fn argon2() -> Argon2<'static> {
    // The constants are valid Argon2 parameters, so construction cannot fail;
    // fall back to the library defaults (also Argon2id v0x13) rather than panic.
    let params = Params::new(MEMORY_KIB, ITERATIONS, PARALLELISM, None).unwrap_or_default();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_enforces_length_and_rejects_whitespace_only() {
        let code = |password: &str| validate_policy(password).err().map(|e| e.code.to_string());
        assert_eq!(code(""), Some("blank".to_owned()));
        assert_eq!(code(&" ".repeat(20)), Some("blank".to_owned()));
        assert_eq!(code("short pass"), Some("too_short".to_owned()));
        assert_eq!(code(&"a".repeat(129)), Some("too_long".to_owned()));
        assert_eq!(code("correct horse battery"), None);
        assert_eq!(
            code(&"é".repeat(12)),
            None,
            "length counts characters, not bytes"
        );
        assert_eq!(code(&"a".repeat(128)), None);
    }

    #[test]
    fn policy_messages_never_echo_the_password() {
        let error = validate_policy("hunter2").unwrap_err();
        let message = error.message.unwrap_or_default();
        assert!(!message.contains("hunter2"));
    }

    #[tokio::test]
    async fn hashes_with_argon2id_production_parameters_and_verifies() {
        let hashing = PasswordHashing::new();
        let hash = hashing
            .hash("correct horse battery".to_owned())
            .await
            .unwrap();
        assert!(hash.expose().starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));

        assert!(
            hashing
                .verify("correct horse battery".to_owned(), hash.clone())
                .await
                .unwrap()
        );
        assert!(
            !hashing
                .verify("wrong horse battery".to_owned(), hash)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn every_hash_uses_a_fresh_salt() {
        let hashing = PasswordHashing::new();
        let a = hashing.hash("same password!".to_owned()).await.unwrap();
        let b = hashing.hash("same password!".to_owned()).await.unwrap();
        assert_ne!(a.expose(), b.expose());
    }

    #[tokio::test]
    async fn dummy_hash_is_parsable_and_matches_nothing() {
        assert_eq!(verify_phc("anything at all", DUMMY_HASH), Ok(false));
        PasswordHashing::new()
            .verify_dummy("anything".to_owned())
            .await;
    }
}
