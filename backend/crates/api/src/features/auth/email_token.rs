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
    features::auth::token::{generate_token, hash_token, is_well_formed, sha256_hex},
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

/// Reads a token's record if it was issued for the given purpose.
///
/// KEYS: token. ARGV: purpose. Returns `{user, email fingerprint}` or nil.
const PEEK: &str = r"
local record = redis.call('HMGET', KEYS[1], 'purpose', 'user', 'email')
if record[1] ~= ARGV[1] then
  return false
end
return {record[2], record[3]}
";

/// Spends a token: deletes it and, when it is still current, the user pointer.
///
/// KEYS: token. ARGV: purpose, pointer key prefix, token hash. Returns
/// `{user, email fingerprint}`, or nil when the token is unknown, expired, already
/// spent or issued for another purpose. Concurrent calls have exactly one winner.
const CONSUME: &str = r"
local record = redis.call('HMGET', KEYS[1], 'purpose', 'user', 'email')
if record[1] ~= ARGV[1] then
  return false
end
redis.call('DEL', KEYS[1])
local pointer = ARGV[2] .. ARGV[1] .. '.' .. string.gsub(record[2], '-', '')
if redis.call('GET', pointer) == ARGV[3] then
  redis.call('DEL', pointer)
end
return {record[2], record[3]}
";

#[derive(Clone, Debug, PartialEq, Eq)]
/// The record behind a valid token.
pub(crate) struct RedeemedToken {
    /// Account the token was issued to.
    pub user_id: Uuid,
    /// SHA-256 of the normalized address the link was sent to.
    pub email_fingerprint: String,
}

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

    /// Returns the record of a valid token for `purpose` without spending it.
    async fn peek(
        &self,
        purpose: EmailTokenPurpose,
        token: &str,
    ) -> Result<Option<RedeemedToken>, EmailTokenError>;

    /// Spends a valid token for `purpose` and returns its record. A token can be
    /// consumed once; every later or concurrent call returns `None`.
    async fn consume(
        &self,
        purpose: EmailTokenPurpose,
        token: &str,
    ) -> Result<Option<RedeemedToken>, EmailTokenError>;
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

    async fn peek(
        &self,
        purpose: EmailTokenPurpose,
        token: &str,
    ) -> Result<Option<RedeemedToken>, EmailTokenError> {
        let Some(key) = token_key(token) else {
            return Ok(None);
        };
        let record = self
            .cache
            .eval::<Option<(String, String)>>(PEEK, &[&key], &[purpose.as_str().to_owned()])
            .await
            .map_err(unavailable)?;
        Ok(record.and_then(redeemed))
    }

    async fn consume(
        &self,
        purpose: EmailTokenPurpose,
        token: &str,
    ) -> Result<Option<RedeemedToken>, EmailTokenError> {
        let Some(key) = token_key(token) else {
            return Ok(None);
        };
        let record = self
            .cache
            .eval::<Option<(String, String)>>(
                CONSUME,
                &[&key],
                &[
                    purpose.as_str().to_owned(),
                    Key::namespace_prefix(KeyNamespace::EmailTokenUser),
                    hash_token(token),
                ],
            )
            .await
            .map_err(unavailable)?;
        Ok(record.and_then(redeemed))
    }
}

/// Builds the key of a presented token, or `None` when it cannot be one of ours.
fn token_key(token: &str) -> Option<Key> {
    is_well_formed(token).then(|| {
        Key::new(KeyNamespace::EmailToken, &hash_token(token))
            .expect("a hex digest is a valid key id")
    })
}

/// Converts a stored record into a [`RedeemedToken`].
fn redeemed((user, email_fingerprint): (String, String)) -> Option<RedeemedToken> {
    Uuid::parse_str(&user).ok().map(|user_id| RedeemedToken {
        user_id,
        email_fingerprint,
    })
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

    /// Live fake tokens: token, purpose and record.
    type LiveTokens = std::collections::HashMap<String, (EmailTokenPurpose, RedeemedToken)>;

    /// In-memory store that records issued tokens.
    #[derive(Default)]
    pub(crate) struct FakeEmailTokens {
        /// Issued `(purpose, user, token)` triples, oldest first.
        pub issued: Mutex<Vec<(EmailTokenPurpose, Uuid, String)>>,
        /// Tokens that can still be redeemed.
        pub live: Mutex<LiveTokens>,
        /// When set, every call fails as unavailable.
        pub unavailable: bool,
    }

    impl FakeEmailTokens {
        /// Stores a live token for `user_id` sent to `normalized_email`.
        pub(crate) fn grant(
            &self,
            purpose: EmailTokenPurpose,
            user_id: Uuid,
            normalized_email: &str,
        ) -> String {
            let token = generate_token();
            self.live.lock().unwrap().insert(
                token.clone(),
                (
                    purpose,
                    RedeemedToken {
                        user_id,
                        email_fingerprint: email_fingerprint(normalized_email),
                    },
                ),
            );
            token
        }

        fn lookup(
            &self,
            purpose: EmailTokenPurpose,
            token: &str,
            spend: bool,
        ) -> Result<Option<RedeemedToken>, EmailTokenError> {
            if self.unavailable {
                return Err(EmailTokenError::Unavailable);
            }
            let mut live = self.live.lock().unwrap();
            let found = live
                .get(token)
                .filter(|(stored, _)| *stored == purpose)
                .map(|(_, record)| record.clone());
            if spend && found.is_some() {
                live.remove(token);
            }
            Ok(found)
        }
    }

    #[async_trait]
    impl EmailTokenStore for FakeEmailTokens {
        async fn issue(
            &self,
            purpose: EmailTokenPurpose,
            user_id: Uuid,
            normalized_email: &str,
        ) -> Result<String, EmailTokenError> {
            if self.unavailable {
                return Err(EmailTokenError::Unavailable);
            }
            let token = self.grant(purpose, user_id, normalized_email);
            self.issued
                .lock()
                .unwrap()
                .push((purpose, user_id, token.clone()));
            Ok(token)
        }

        async fn peek(
            &self,
            purpose: EmailTokenPurpose,
            token: &str,
        ) -> Result<Option<RedeemedToken>, EmailTokenError> {
            self.lookup(purpose, token, false)
        }

        async fn consume(
            &self,
            purpose: EmailTokenPurpose,
            token: &str,
        ) -> Result<Option<RedeemedToken>, EmailTokenError> {
            self.lookup(purpose, token, true)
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

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service"]
        async fn tokens_are_single_use_purpose_bound_and_race_safe() {
            let (store, cache) = live_store().await;
            let store = std::sync::Arc::new(store);
            let user = Uuid::now_v7();
            let token = store
                .issue(EmailTokenPurpose::PasswordReset, user, "ada@example.com")
                .await
                .unwrap();
            let expected = RedeemedToken {
                user_id: user,
                email_fingerprint: email_fingerprint("ada@example.com"),
            };

            assert_eq!(
                store
                    .peek(EmailTokenPurpose::VerifyEmail, &token)
                    .await
                    .unwrap(),
                None,
                "a reset token cannot verify an address"
            );
            assert_eq!(
                store
                    .peek(EmailTokenPurpose::PasswordReset, &token)
                    .await
                    .unwrap(),
                Some(expected.clone())
            );

            let racers: Vec<_> = (0..8)
                .map(|_| {
                    let store = store.clone();
                    let token = token.clone();
                    tokio::spawn(async move {
                        store
                            .consume(EmailTokenPurpose::PasswordReset, &token)
                            .await
                            .unwrap()
                    })
                })
                .collect();
            let mut winners = Vec::new();
            for racer in racers {
                if let Some(record) = racer.await.unwrap() {
                    winners.push(record);
                }
            }
            assert_eq!(winners, vec![expected]);
            assert!(!cache.exists(&stored(&token)).await.unwrap());
            assert!(
                !cache
                    .exists(&pointer_key(EmailTokenPurpose::PasswordReset, user))
                    .await
                    .unwrap()
            );
            assert_eq!(
                store
                    .consume(EmailTokenPurpose::PasswordReset, "not-a-token")
                    .await
                    .unwrap(),
                None
            );
        }
    }
}
