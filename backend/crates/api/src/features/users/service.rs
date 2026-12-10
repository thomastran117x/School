//! User use cases behind the HTTP handlers.
//!
//! Handlers depend on the [`UserService`] contract so router tests can stub it;
//! [`DefaultUserService`] implements it over the identity store and owns the
//! account-lifecycle policy for reading a user.

use std::sync::Arc;

use async_trait::async_trait;
use sea_orm::prelude::Uuid;
use thiserror::Error;

use crate::{
    error::AppError,
    features::auth::identity::{IdentityStore, IdentityStoreError, UserAccount},
};

/// Failures of a user use case.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum UserError {
    /// The account does not exist or may no longer sign in (disabled, pending
    /// deletion, deleted). Callers treat the caller as unauthenticated.
    #[error("account not found or closed")]
    NotFound,
    /// The identity store is unavailable; retry later.
    #[error("user store is unavailable")]
    Unavailable,
}

impl From<IdentityStoreError> for UserError {
    fn from(error: IdentityStoreError) -> Self {
        match error {
            IdentityStoreError::Unavailable => Self::Unavailable,
        }
    }
}

impl From<UserError> for AppError {
    fn from(error: UserError) -> Self {
        match error {
            // A valid token for a missing or closed account must not read it.
            UserError::NotFound => Self::Unauthorized,
            UserError::Unavailable => Self::DependencyUnavailable,
        }
    }
}

/// User use cases.
#[async_trait]
pub trait UserService: Send + Sync {
    /// Returns the current state of the signed-in user `user_id`.
    ///
    /// Fails with [`UserError::NotFound`] when the account is missing or may
    /// not sign in, so a still-valid access token cannot read a closed account.
    async fn current_user(&self, user_id: Uuid) -> Result<UserAccount, UserError>;
}

/// [`UserService`] over the identity store.
pub struct DefaultUserService {
    identities: Arc<dyn IdentityStore>,
}

impl DefaultUserService {
    /// Creates the service from its collaborator.
    pub fn new(identities: Arc<dyn IdentityStore>) -> Self {
        Self { identities }
    }
}

#[async_trait]
impl UserService for DefaultUserService {
    async fn current_user(&self, user_id: Uuid) -> Result<UserAccount, UserError> {
        self.identities
            .find_user(user_id)
            .await?
            .filter(UserAccount::can_sign_in)
            .ok_or(UserError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::auth::{
        identity::{AccountStatus, Role},
        service::tests::FakeIdentityStore,
    };

    fn service(identities: FakeIdentityStore) -> (Arc<FakeIdentityStore>, DefaultUserService) {
        let identities = Arc::new(identities);
        (identities.clone(), DefaultUserService::new(identities))
    }

    #[tokio::test]
    async fn returns_accounts_that_may_sign_in_with_their_stored_state() {
        let (identities, service) = service(FakeIdentityStore::default());
        let unverified = identities.insert(
            "u@example.com",
            AccountStatus::Unverified,
            Role::Student,
            None,
        );
        let admin = identities.insert("a@example.com", AccountStatus::Active, Role::Admin, None);

        let account = service.current_user(unverified).await.unwrap();
        assert_eq!(account.id, unverified);
        assert!(!account.email_verified);
        assert_eq!(service.current_user(admin).await.unwrap().role, Role::Admin);
    }

    #[tokio::test]
    async fn closed_and_missing_accounts_are_not_found() {
        let (identities, service) = service(FakeIdentityStore::default());
        let mut ids: Vec<Uuid> = [
            AccountStatus::Disabled,
            AccountStatus::PendingDeletion,
            AccountStatus::Deleted,
        ]
        .into_iter()
        .enumerate()
        .map(|(n, status)| {
            identities.insert(&format!("u{n}@example.com"), status, Role::Student, None)
        })
        .collect();
        ids.push(Uuid::now_v7());

        for id in ids {
            assert_eq!(service.current_user(id).await, Err(UserError::NotFound));
        }
    }

    #[tokio::test]
    async fn store_outage_is_unavailable() {
        let (_, service) = service(FakeIdentityStore {
            unavailable: true,
            ..FakeIdentityStore::default()
        });
        assert_eq!(
            service.current_user(Uuid::now_v7()).await,
            Err(UserError::Unavailable)
        );
    }

    #[test]
    fn errors_map_to_safe_http_responses() {
        assert!(matches!(
            AppError::from(UserError::NotFound),
            AppError::Unauthorized
        ));
        assert!(matches!(
            AppError::from(UserError::Unavailable),
            AppError::DependencyUnavailable
        ));
    }
}
