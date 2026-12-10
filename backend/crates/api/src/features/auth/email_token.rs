//! One-time tokens sent by email for address verification and password reset.
//!
//! Only the SHA-256 digest of a token is stored, under
//! [`KeyNamespace::EmailToken`]. The record holds the purpose, the user id and a
//! SHA-256 fingerprint of the address the link was sent to, never the address itself.
//! A per-user pointer under [`KeyNamespace::EmailTokenUser`] lets a new token replace
//! the previous one for the same purpose, so only the most recent link works.
//!
//! Tokens are minted by the mail worker when it sends a message, not when the request
//! is accepted, so raw tokens never sit in the outbox.

use std::time::Duration;

use async_trait::async_trait;
use sea_orm::prelude::Uuid;
use thiserror::Error;

use crate::{
    config::EmailTokenSettings,
    features::auth::token::{generate_token, hash_token, sha256_hex},
    infrastructure::{Cache, Key, KeyNamespace, RedisClient, RedisError},
};

/// Replaces the user's previous token for a purpose and stores the new one.
///
/// KEYS: token, user pointer. ARGV: purpose, user id, email fingerprint, TTL ms,
/// token hash, token key prefix.
const ISSUE: &str = r"
local previous = redis.call('GET', KEYS[2])
if previous then
  redis.call('DEL', ARGV[6] .. previous)
end
redis.call('DEL', KEYS[1])
redis.call('HSET', KEYS[1], 'purpose', ARGV[1], 'user', ARGV[2], 'email', ARGV[3])
redis.call('PEXPIRE', KEYS[1], ARGV[4])
redis.call('SET', KEYS[2], ARGV[5], 'PX', ARGV[4])
return 1
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// What an email token authorizes.
pub(crate) enum EmailTokenPurpose {
    /// Confirms that the account holder controls the address.
    VerifyEmail,
    /// Sets a new password for a local credential.
    PasswordReset,
}

impl EmailTokenPurpose {
    /// Returns the stable identifier stored with the token.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::VerifyEmail => "verify_email",
            Self::PasswordReset => "password_reset",
        }
    }
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
/// Failures of the email token store. Callers fail closed.
pub(crate) enum EmailTokenError {
    /// Redis could not complete the operation.
    #[error("email token store is unavailable")]
    Unavailable,
}

#[async_trait]
/// Storage contract for email tokens.
pub(crate) trait EmailTokenStore: Send + Sync {
    /// Issues a token for `purpose`, invalidating the user's previous one, and
    /// returns the raw token to embed in the link.
    ///
    /// `normalized_email` is fingerprinted so redemption can confirm the link was
    /// sent to the account's current address.
    async fn issue(
        &self,
        purpose: EmailTokenPurpose,
        user_id: Uuid,
        normalized_email: &str,
    ) -> Result<String, EmailTokenError>;
}

/// Redis implementation of [`EmailTokenStore`].
pub(crate) struct RedisEmailTokenStore {
    cache: Cache,
    settings: EmailTokenSettings,
}

impl RedisEmailTokenStore {
    /// Creates a store that uses `redis` and the configured token lifetimes.
    pub(crate) fn new(redis: RedisClient, settings: EmailTokenSettings) -> Self {
        Self {
            cache: Cache::new(redis),
            settings,
        }
    }

    /// Returns the configured lifetime for `purpose`.
    fn ttl(&self, purpose: EmailTokenPurpose) -> Duration {
        match purpose {
            EmailTokenPurpose::VerifyEmail => self.settings.verification_ttl,
            EmailTokenPurpose::PasswordReset => self.settings.password_reset_ttl,
        }
    }
}

#[async_trait]
impl EmailTokenStore for RedisEmailTokenStore {
    async fn issue(
        &self,
        purpose: EmailTokenPurpose,
        user_id: Uuid,
        normalized_email: &str,
    ) -> Result<String, EmailTokenError> {
        let token = generate_token();
        let digest = hash_token(&token);
        let token_key =
            Key::new(KeyNamespace::EmailToken, &digest).expect("a hex digest is a valid key id");
        let pointer_key = pointer_key(purpose, user_id);
        let ttl_ms = u64::try_from(self.ttl(purpose).as_millis()).unwrap_or(u64::MAX);
        self.cache
            .eval::<i64>(
                ISSUE,
                &[&token_key, &pointer_key],
                &[
                    purpose.as_str().to_owned(),
                    user_id.to_string(),
                    email_fingerprint(normalized_email),
                    ttl_ms.to_string(),
                    digest,
                    Key::namespace_prefix(KeyNamespace::EmailToken),
                ],
            )
            .await
            .map_err(unavailable)?;
        Ok(token)
    }
}

/// Builds the pointer key from a user and purpose to the current token hash.
fn pointer_key(purpose: EmailTokenPurpose, user_id: Uuid) -> Key {
    Key::new(
        KeyNamespace::EmailTokenUser,
        &format!("{}.{}", purpose.as_str(), user_id.simple()),
    )
    .expect("purpose and uuid form a valid key id")
}

/// Returns the fingerprint stored in place of the address.
pub(crate) fn email_fingerprint(normalized_email: &str) -> String {
    sha256_hex(normalized_email.as_bytes())
}

/// Logs a sanitized Redis failure and converts it into the fail-closed error.
fn unavailable(error: RedisError) -> EmailTokenError {
    tracing::warn!(%error, "email token store operation failed");
    EmailTokenError::Unavailable
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;

    /// In-memory store that records issued tokens.
    #[derive(Default)]
    pub(crate) struct FakeEmailTokens {
        /// Issued `(purpose, user, token)` triples, oldest first.
        pub issued: Mutex<Vec<(EmailTokenPurpose, Uuid, String)>>,
        /// When set, every call fails as unavailable.
        pub unavailable: bool,
    }

    #[async_trait]
    impl EmailTokenStore for FakeEmailTokens {
        async fn issue(
            &self,
            purpose: EmailTokenPurpose,
            user_id: Uuid,
            _normalized_email: &str,
        ) -> Result<String, EmailTokenError> {
            if self.unavailable {
                return Err(EmailTokenError::Unavailable);
            }
            let token = generate_token();
            self.issued
                .lock()
                .unwrap()
                .push((purpose, user_id, token.clone()));
            Ok(token)
        }
    }

    #[test]
    fn pointer_keys_separate_purposes_and_users() {
        let user = Uuid::now_v7();
        let verify = pointer_key(EmailTokenPurpose::VerifyEmail, user);
        let reset = pointer_key(EmailTokenPurpose::PasswordReset, user);
        assert_ne!(verify, reset);
        assert!(
            verify
                .as_str()
                .starts_with("app:v1:email_token_user:verify_email.")
        );
        assert_ne!(email_fingerprint("ada@example.com"), "ada@example.com");
    }

    /// Tests that need the Redis service started by `scripts/integration-test.sh`.
    mod integration {
        use std::env;

        use super::*;
        use crate::config::{RedisSettings, RedisTlsMode};

        async fn live_store() -> (RedisEmailTokenStore, Cache) {
            let url = env::var("REDIS_URL").expect("REDIS_URL is set by the integration script");
            let redis = RedisClient::initialize(&RedisSettings {
                url,
                connect_timeout: Duration::from_millis(500),
                command_timeout: Duration::from_millis(1000),
                tls_mode: RedisTlsMode::Disabled,
                tls_ca_path: None,
            })
            .await
            .expect("redis client initializes lazily");
            let settings = EmailTokenSettings {
                verification_ttl: Duration::from_secs(3600),
                password_reset_ttl: Duration::from_secs(600),
            };
            (
                RedisEmailTokenStore::new(redis.clone(), settings),
                Cache::new(redis),
            )
        }

        fn stored(token: &str) -> Key {
            Key::new(KeyNamespace::EmailToken, &hash_token(token)).unwrap()
        }

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service"]
        async fn issuing_replaces_the_previous_token_for_the_same_purpose() {
            let (store, cache) = live_store().await;
            let user = Uuid::now_v7();
            let first = store
                .issue(EmailTokenPurpose::VerifyEmail, user, "ada@example.com")
                .await
                .unwrap();
            let reset = store
                .issue(EmailTokenPurpose::PasswordReset, user, "ada@example.com")
                .await
                .unwrap();
            let second = store
                .issue(EmailTokenPurpose::VerifyEmail, user, "ada@example.com")
                .await
                .unwrap();

            assert!(!cache.exists(&stored(&first)).await.unwrap());
            assert!(cache.exists(&stored(&second)).await.unwrap());
            assert!(cache.exists(&stored(&reset)).await.unwrap());
            let ttl = cache.ttl(&stored(&reset)).await.unwrap();
            assert!(ttl.is_some_and(|ttl| ttl <= Duration::from_secs(600)));
        }
    }
}
