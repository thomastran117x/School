//! Pending sign-ins, stored in Redis until the provider calls back.

use std::time::Duration;

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sea_orm::prelude::Uuid;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    features::auth::token::{hash_token, is_well_formed},
    infrastructure::{Cache, Key, KeyNamespace, RedisClient},
};

/// How long a user has to finish signing in at the provider.
pub(crate) const TRANSACTION_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// What a completed provider sign-in is for.
pub(crate) enum Intent {
    /// Sign in, creating a student account for a new identity.
    #[serde(rename = "signin")]
    SignIn,
    /// Prove again, at the provider, that the signed-in user controls an
    /// identity linked to their account (step-up for sensitive operations).
    #[serde(rename = "reauthenticate")]
    Reauthenticate,
    /// Link the provider identity to the signed-in account. Needs a recent
    /// reauthentication, which starting the flow spends.
    #[serde(rename = "link")]
    Link,
}

impl Intent {
    /// Whether the intent acts on an already signed-in account.
    pub(crate) const fn requires_session(self) -> bool {
        !matches!(self, Self::SignIn)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A pending sign-in. `Debug` shows only the provider and intent.
pub(crate) struct OAuthTransaction {
    /// Route slug of the provider the flow was started for.
    pub provider: String,
    /// What the sign-in is for.
    pub intent: Intent,
    /// PKCE code verifier, sent to the token endpoint.
    pub pkce_verifier: String,
    /// Nonce the ID token must echo.
    pub nonce: String,
    /// SHA-256 of the binding cookie value.
    pub binding_hash: String,
    /// The signed-in user, for intents that act on an existing account.
    pub user_id: Option<Uuid>,
}

impl std::fmt::Debug for OAuthTransaction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthTransaction")
            .field("provider", &self.provider)
            .field("intent", &self.intent)
            .finish_non_exhaustive()
    }
}

/// Returns the PKCE S256 challenge for `verifier`.
pub(crate) fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("sign-in transaction store is unavailable")]
/// Redis could not store or return a transaction. Callers fail closed.
pub(crate) struct TransactionStoreUnavailable;

#[async_trait]
/// Storage for pending sign-ins.
pub(crate) trait TransactionStore: Send + Sync {
    /// Stores `transaction` under `state` for [`TRANSACTION_TTL`].
    async fn save(
        &self,
        state: &str,
        transaction: &OAuthTransaction,
    ) -> Result<(), TransactionStoreUnavailable>;

    /// Removes and returns the transaction for `state`. A second call returns
    /// `None`, so each callback can be completed once.
    async fn take(
        &self,
        state: &str,
    ) -> Result<Option<OAuthTransaction>, TransactionStoreUnavailable>;
}

/// Redis implementation of [`TransactionStore`]; keys hold only the hash of `state`.
pub(crate) struct RedisTransactionStore {
    cache: Cache,
}

impl RedisTransactionStore {
    /// Creates a store on the shared Redis connection.
    pub(crate) fn new(redis: RedisClient) -> Self {
        Self {
            cache: Cache::new(redis),
        }
    }
}

/// The key for `state`, or `None` when it cannot be one of ours.
fn state_key(state: &str) -> Option<Key> {
    is_well_formed(state).then(|| {
        Key::new(KeyNamespace::OAuthTransaction, &hash_token(state))
            .expect("a hex digest is a valid key id")
    })
}

#[async_trait]
impl TransactionStore for RedisTransactionStore {
    async fn save(
        &self,
        state: &str,
        transaction: &OAuthTransaction,
    ) -> Result<(), TransactionStoreUnavailable> {
        let key = state_key(state).ok_or(TransactionStoreUnavailable)?;
        self.cache
            .set_json(&key, transaction, TRANSACTION_TTL)
            .await
            .map(|_| ())
            .map_err(|error| {
                tracing::warn!(%error, "could not store a sign-in transaction");
                TransactionStoreUnavailable
            })
    }

    async fn take(
        &self,
        state: &str,
    ) -> Result<Option<OAuthTransaction>, TransactionStoreUnavailable> {
        let Some(key) = state_key(state) else {
            return Ok(None);
        };
        let raw = self.cache.get_del(&key).await.map_err(|error| {
            tracing::warn!(%error, "could not read a sign-in transaction");
            TransactionStoreUnavailable
        })?;
        Ok(raw.and_then(|raw| serde_json::from_str(&raw).ok()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use super::*;

    /// In-memory transaction store.
    #[derive(Default)]
    pub(crate) struct FakeTransactions {
        /// Pending transactions by state.
        pub pending: Mutex<HashMap<String, OAuthTransaction>>,
        /// When set, every call fails.
        pub unavailable: bool,
    }

    #[async_trait]
    impl TransactionStore for FakeTransactions {
        async fn save(
            &self,
            state: &str,
            transaction: &OAuthTransaction,
        ) -> Result<(), TransactionStoreUnavailable> {
            if self.unavailable {
                return Err(TransactionStoreUnavailable);
            }
            self.pending
                .lock()
                .unwrap()
                .insert(state.to_owned(), transaction.clone());
            Ok(())
        }

        async fn take(
            &self,
            state: &str,
        ) -> Result<Option<OAuthTransaction>, TransactionStoreUnavailable> {
            if self.unavailable {
                return Err(TransactionStoreUnavailable);
            }
            Ok(self.pending.lock().unwrap().remove(state))
        }
    }

    #[test]
    fn pkce_challenge_is_unpadded_base64url_sha256() {
        // Expected value computed independently with Python's hashlib and base64.
        let challenge = pkce_challenge("dBjftJeZ4CVP-mJ0kHYHJkCgCnkRlv3kzUUTAD7gpVw");
        assert_eq!(challenge, "KK2yO0V-pegk0Fhu-bQlMMNiIh8mqpk4jo02U9_u-L4");
        assert!(!challenge.contains('='));
    }

    #[test]
    fn debug_hides_secrets() {
        let transaction = OAuthTransaction {
            provider: "google".to_owned(),
            intent: Intent::SignIn,
            pkce_verifier: "verifier-secret".to_owned(),
            nonce: "nonce-secret".to_owned(),
            binding_hash: "hash".to_owned(),
            user_id: None,
        };
        let debug = format!("{transaction:?}");
        assert!(!debug.contains("secret"), "{debug}");
    }
}
