//! Authentication use cases behind the HTTP handlers.
//!
//! Handlers depend on the [`AuthService`] contract so router tests can stub it;
//! [`DefaultAuthService`] implements it over the identity store and the
//! password hasher.

use std::sync::Arc;

use async_trait::async_trait;
use thiserror::Error;

use super::{
    identity::{EmailAddress, IdentityStore, IdentityStoreError, NewStudentAccount, SignupOutcome},
    password::{PasswordError, PasswordHashing},
};
use crate::error::AppError;

/// A validated public signup.
pub struct Signup {
    /// Validated and normalized email address.
    pub email: EmailAddress,
    /// Plaintext password that already satisfies the policy. Never logged.
    pub password: String,
    /// Trimmed display name.
    pub display_name: String,
}

/// Failures of an authentication use case that are not a client mistake.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum AuthError {
    /// A datastore needed for the operation is unavailable; retry later.
    #[error("a required datastore is unavailable")]
    Unavailable,
    /// An unexpected internal failure such as a hashing task error.
    #[error("internal authentication failure")]
    Internal,
}

impl From<IdentityStoreError> for AuthError {
    fn from(error: IdentityStoreError) -> Self {
        match error {
            IdentityStoreError::Unavailable => Self::Unavailable,
        }
    }
}

impl From<PasswordError> for AuthError {
    fn from(error: PasswordError) -> Self {
        tracing::error!(error = %error, "password hashing failed");
        Self::Internal
    }
}

impl From<AuthError> for AppError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Unavailable => Self::DependencyUnavailable,
            AuthError::Internal => Self::internal("authentication operation failed"),
        }
    }
}

/// Authentication use cases.
#[async_trait]
pub trait AuthService: Send + Sync {
    /// Registers an unverified student account.
    ///
    /// Succeeds identically whether or not the email is already registered, so
    /// callers cannot use signup to discover accounts. No session is created.
    async fn signup(&self, signup: Signup) -> Result<(), AuthError>;
}

/// [`AuthService`] over the identity store and Argon2id hashing.
pub struct DefaultAuthService {
    identities: Arc<dyn IdentityStore>,
    passwords: PasswordHashing,
}

impl DefaultAuthService {
    /// Creates the service from its collaborators.
    pub fn new(identities: Arc<dyn IdentityStore>, passwords: PasswordHashing) -> Self {
        Self {
            identities,
            passwords,
        }
    }
}

#[async_trait]
impl AuthService for DefaultAuthService {
    async fn signup(&self, signup: Signup) -> Result<(), AuthError> {
        // Hash before touching the database so a duplicate email costs the same
        // time as a new account.
        let hash = self.passwords.hash(signup.password).await?;
        let account = NewStudentAccount::new(&signup.email, signup.display_name);
        match self.identities.create_local_student(account, hash).await? {
            SignupOutcome::Created(user_id) => {
                // Email verification delivery is added by AUTH-13 (#39).
                tracing::info!(%user_id, "student account created");
            }
            SignupOutcome::EmailTaken => {
                tracing::info!("signup for an already registered email accepted without changes");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use sea_orm::prelude::Uuid;

    use super::*;
    use crate::features::auth::identity::PasswordHash;

    /// In-memory identity store recording what was written.
    #[derive(Default)]
    pub(crate) struct FakeIdentityStore {
        /// Canonical emails already registered.
        pub taken: Mutex<Vec<String>>,
        /// Hashes passed to the last create call.
        pub hashes: Mutex<Vec<PasswordHash>>,
        /// When set, every call fails as unavailable.
        pub unavailable: bool,
    }

    #[async_trait]
    impl IdentityStore for FakeIdentityStore {
        async fn create_local_student(
            &self,
            account: NewStudentAccount,
            password_hash: PasswordHash,
        ) -> Result<SignupOutcome, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            self.hashes.lock().unwrap().push(password_hash);
            let normalized = account
                .into_active_model()
                .normalized_email
                .unwrap()
                .unwrap();
            let mut taken = self.taken.lock().unwrap();
            if taken.contains(&normalized) {
                return Ok(SignupOutcome::EmailTaken);
            }
            taken.push(normalized);
            Ok(SignupOutcome::Created(Uuid::now_v7()))
        }
    }

    fn signup(email: &str) -> Signup {
        Signup {
            email: EmailAddress::parse(email).unwrap(),
            password: "correct horse battery".to_owned(),
            display_name: "Ada".to_owned(),
        }
    }

    #[tokio::test]
    async fn new_and_duplicate_signups_have_the_same_outcome() {
        let store = Arc::new(FakeIdentityStore::default());
        let service = DefaultAuthService::new(store.clone(), PasswordHashing::new());

        assert_eq!(service.signup(signup("ada@example.com")).await, Ok(()));
        assert_eq!(service.signup(signup("ADA@example.com")).await, Ok(()));

        assert_eq!(store.taken.lock().unwrap().len(), 1);
        let hashes = store.hashes.lock().unwrap();
        assert_eq!(
            hashes.len(),
            2,
            "the duplicate is hashed too, equalizing timing"
        );
        assert!(
            hashes
                .iter()
                .all(|hash| hash.expose().starts_with("$argon2id$"))
        );
    }

    #[tokio::test]
    async fn store_outage_is_reported_as_unavailable() {
        let store = Arc::new(FakeIdentityStore {
            unavailable: true,
            ..FakeIdentityStore::default()
        });
        let service = DefaultAuthService::new(store, PasswordHashing::new());
        assert_eq!(
            service.signup(signup("ada@example.com")).await,
            Err(AuthError::Unavailable)
        );
    }
}
