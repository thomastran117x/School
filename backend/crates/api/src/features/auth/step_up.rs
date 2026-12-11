//! Step-up reauthentication for sensitive operations (AUTH-12).
//!
//! A valid access token alone does not authorize account deletion or a change of
//! sign-in methods: the caller must have proved their identity again within the
//! last five minutes. Proof is a single-use marker in Redis under
//! [`KeyNamespace::StepUp`], granted by either
//!
//! - `POST /api/auth/reauthenticate` with the account's password, or
//! - a fresh provider sign-in with the `reauthenticate` intent, for accounts
//!   that sign in with Google or Microsoft (see the OpenID Connect module).
//!
//! The operation that needs it consumes the marker, so one proof authorizes one
//! sensitive operation.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use sea_orm::prelude::Uuid;
use thiserror::Error;

use super::{
    identity::{EmailAddress, IdentityStore, LocalLogin},
    password::PasswordHashing,
    service::AuthError,
};
use crate::infrastructure::{Cache, Key, KeyNamespace, RedisClient};

/// How long a reauthentication stays usable.
pub(crate) const STEP_UP_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("step-up store is unavailable")]
/// Redis could not record or check a reauthentication. Callers fail closed.
pub(crate) struct StepUpUnavailable;

#[async_trait]
/// Storage for recent-reauthentication markers.
pub(crate) trait StepUpStore: Send + Sync {
    /// Records that `user_id` reauthenticated just now.
    async fn grant(&self, user_id: Uuid) -> Result<(), StepUpUnavailable>;

    /// Spends the marker of `user_id`; returns whether one was present.
    async fn consume(&self, user_id: Uuid) -> Result<bool, StepUpUnavailable>;
}

/// Redis implementation of [`StepUpStore`].
pub(crate) struct RedisStepUpStore {
    cache: Cache,
}

impl RedisStepUpStore {
    /// Creates a store on the shared Redis connection.
    pub(crate) fn new(redis: RedisClient) -> Self {
        Self {
            cache: Cache::new(redis),
        }
    }
}

/// The marker key of `user_id`.
fn marker(user_id: Uuid) -> Key {
    Key::new(KeyNamespace::StepUp, &user_id.simple().to_string()).expect("a uuid is a valid key id")
}

#[async_trait]
impl StepUpStore for RedisStepUpStore {
    async fn grant(&self, user_id: Uuid) -> Result<(), StepUpUnavailable> {
        self.cache
            .set(&marker(user_id), "1", STEP_UP_TTL)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "could not record a reauthentication");
                StepUpUnavailable
            })
    }

    async fn consume(&self, user_id: Uuid) -> Result<bool, StepUpUnavailable> {
        self.cache
            .get_del(&marker(user_id))
            .await
            .map(|value| value.is_some())
            .map_err(|error| {
                tracing::warn!(%error, "could not check a reauthentication");
                StepUpUnavailable
            })
    }
}

#[async_trait]
/// Password reauthentication.
pub(crate) trait StepUpService: Send + Sync {
    /// Checks `password` against the signed-in account `user_id` and, when it
    /// matches, records a reauthentication.
    ///
    /// Every failure (wrong password, no password, closed account) is
    /// [`AuthError::InvalidCredentials`] after the same hashing work.
    async fn reauthenticate(&self, user_id: Uuid, password: String) -> Result<(), AuthError>;
}

/// [`StepUpService`] over the identity store and the step-up store.
pub(crate) struct DefaultStepUpService {
    identities: Arc<dyn IdentityStore>,
    passwords: PasswordHashing,
    markers: Arc<dyn StepUpStore>,
}

impl DefaultStepUpService {
    /// Creates the service from its collaborators.
    pub(crate) fn new(
        identities: Arc<dyn IdentityStore>,
        passwords: PasswordHashing,
        markers: Arc<dyn StepUpStore>,
    ) -> Self {
        Self {
            identities,
            passwords,
            markers,
        }
    }
}

#[async_trait]
impl StepUpService for DefaultStepUpService {
    async fn reauthenticate(&self, user_id: Uuid, password: String) -> Result<(), AuthError> {
        let account = self.identities.find_user(user_id).await?;
        let email = account
            .filter(|account| account.can_sign_in())
            .and_then(|account| account.email)
            .and_then(|email| EmailAddress::parse(&email).ok());
        let login = match email {
            Some(email) => self.identities.find_local_login(&email).await?,
            None => None,
        };
        let Some(LocalLogin {
            account,
            password_hash: Some(hash),
        }) = login.filter(|login| login.account.id == user_id)
        else {
            self.passwords.verify_dummy(password).await;
            tracing::debug!(reason = "no_local_credential", "reauthentication rejected");
            return Err(AuthError::InvalidCredentials);
        };
        if !self.passwords.verify(password, hash).await? {
            tracing::debug!(reason = "wrong_password", "reauthentication rejected");
            return Err(AuthError::InvalidCredentials);
        }
        self.markers
            .grant(account.id)
            .await
            .map_err(|_| AuthError::Unavailable)?;
        tracing::info!(%user_id, "reauthenticated with a password");
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{collections::HashSet, sync::Mutex};

    use super::*;
    use crate::features::auth::{
        identity::{AccountStatus, PasswordHash, Role},
        service::tests::FakeIdentityStore,
    };

    /// In-memory step-up store.
    #[derive(Default)]
    pub(crate) struct FakeStepUps {
        /// Users with a live marker.
        pub granted: Mutex<HashSet<Uuid>>,
        /// When set, every call fails.
        pub unavailable: bool,
    }

    #[async_trait]
    impl StepUpStore for FakeStepUps {
        async fn grant(&self, user_id: Uuid) -> Result<(), StepUpUnavailable> {
            if self.unavailable {
                return Err(StepUpUnavailable);
            }
            self.granted.lock().unwrap().insert(user_id);
            Ok(())
        }

        async fn consume(&self, user_id: Uuid) -> Result<bool, StepUpUnavailable> {
            if self.unavailable {
                return Err(StepUpUnavailable);
            }
            Ok(self.granted.lock().unwrap().remove(&user_id))
        }
    }

    const PASSWORD: &str = "correct horse battery";

    async fn hash() -> PasswordHash {
        PasswordHashing::new()
            .hash(PASSWORD.to_owned())
            .await
            .unwrap()
    }

    fn service(
        identities: Arc<FakeIdentityStore>,
        markers: Arc<FakeStepUps>,
    ) -> DefaultStepUpService {
        DefaultStepUpService::new(identities, PasswordHashing::new(), markers)
    }

    #[tokio::test]
    async fn the_right_password_grants_one_step_up() {
        let identities = Arc::new(FakeIdentityStore::default());
        let markers = Arc::new(FakeStepUps::default());
        let id = identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            Some(hash().await),
        );
        let service = service(identities, markers.clone());

        assert_eq!(
            service.reauthenticate(id, PASSWORD.to_owned()).await,
            Ok(())
        );
        assert!(markers.consume(id).await.unwrap());
        assert!(
            !markers.consume(id).await.unwrap(),
            "a marker is single use"
        );
    }

    #[tokio::test]
    async fn every_refusal_is_the_same_error_and_grants_nothing() {
        let identities = Arc::new(FakeIdentityStore::default());
        let markers = Arc::new(FakeStepUps::default());
        let with_password = identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            Some(hash().await),
        );
        let federated = identities.insert(
            "fed@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        let disabled = identities.insert(
            "off@example.com",
            AccountStatus::Disabled,
            Role::Student,
            Some(hash().await),
        );
        let service = service(identities, markers.clone());

        for (user, password) in [
            (with_password, "wrong password here"),
            (federated, PASSWORD),
            (disabled, PASSWORD),
            (Uuid::now_v7(), PASSWORD),
        ] {
            assert_eq!(
                service.reauthenticate(user, password.to_owned()).await,
                Err(AuthError::InvalidCredentials)
            );
        }
        assert!(markers.granted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_redis_outage_fails_closed() {
        let identities = Arc::new(FakeIdentityStore::default());
        let id = identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            Some(hash().await),
        );
        let service = service(
            identities,
            Arc::new(FakeStepUps {
                unavailable: true,
                ..FakeStepUps::default()
            }),
        );
        assert_eq!(
            service.reauthenticate(id, PASSWORD.to_owned()).await,
            Err(AuthError::Unavailable)
        );
    }

    /// Tests that need the Redis service started by `scripts/integration-test.sh`.
    mod integration {
        use std::env;

        use super::*;
        use crate::config::{RedisSettings, RedisTlsMode};

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service"]
        async fn markers_are_single_use_and_expire() {
            let url = env::var("REDIS_URL").expect("REDIS_URL is set by the integration script");
            let redis = RedisClient::initialize(&RedisSettings {
                url,
                connect_timeout: Duration::from_millis(500),
                command_timeout: Duration::from_millis(1000),
                tls_mode: RedisTlsMode::Disabled,
                tls_ca_path: None,
            })
            .await
            .unwrap();
            let store = RedisStepUpStore::new(redis.clone());
            let user = Uuid::now_v7();
            assert!(!store.consume(user).await.unwrap());
            store.grant(user).await.unwrap();
            let ttl = Cache::new(redis).ttl(&marker(user)).await.unwrap();
            assert!(ttl.is_some_and(|ttl| ttl <= STEP_UP_TTL));
            assert!(store.consume(user).await.unwrap());
            assert!(!store.consume(user).await.unwrap());
        }
    }
}
