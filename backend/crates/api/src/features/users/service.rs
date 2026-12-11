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
    features::auth::{
        identity::{
            AccountStatus, DeletionOutcome, EmailAddress, IdentityProvider, IdentityStore,
            IdentityStoreError, InstructorOutcome, SignInMethods, UnlinkOutcome, UserAccount,
        },
        refresh_store::RefreshSessionStore,
        step_up::StepUpStore,
    },
    telemetry::AUDIT_TARGET,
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
    /// The operation needs a recent reauthentication, which is missing or spent.
    #[error("reauthentication required")]
    ReauthenticationRequired,
    /// The account has no identity for the requested provider.
    #[error("sign-in method not linked")]
    NotLinked,
    /// Removing the method would leave the account with no way to sign in.
    #[error("last sign-in method")]
    LastSignInMethod,
    /// An administrator addressed an account that does not exist or is closed.
    /// Unlike [`UserError::NotFound`], this is not about the caller.
    #[error("target account not found or closed")]
    UnknownTarget,
    /// The target's email address is unverified, so it cannot be an instructor.
    #[error("target account is unverified")]
    TargetUnverified,
    /// The target is an administrator, whose role is never changed over HTTP.
    #[error("target account is an administrator")]
    TargetIsAdministrator,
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
            UserError::ReauthenticationRequired => Self::ReauthenticationRequired,
            UserError::NotLinked => Self::NotFound,
            UserError::LastSignInMethod => Self::LastSignInMethod,
            UserError::UnknownTarget => Self::NotFound,
            UserError::TargetUnverified => Self::ConflictWith {
                code: "email_unverified",
                message: "the account must verify its email address first",
            },
            UserError::TargetIsAdministrator => Self::ConflictWith {
                code: "administrator_role",
                message: "an administrator's role cannot be changed here",
            },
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

    /// Applies `update` to the signed-in user's own profile and returns the
    /// updated account.
    ///
    /// Only allow-listed fields exist on [`ProfileUpdate`]; role, status, email,
    /// credentials and linked identities cannot be changed here. Fails with
    /// [`UserError::NotFound`] when the account is missing or closed.
    async fn update_profile(
        &self,
        user_id: Uuid,
        update: ProfileUpdate,
    ) -> Result<UserAccount, UserError>;

    /// Deletes the signed-in user's own account after a recent reauthentication.
    ///
    /// Spends the step-up marker, turns the account into an anonymized tombstone
    /// and ends every session. Repeating the call after a successful deletion
    /// succeeds without needing another reauthentication.
    async fn delete_account(&self, user_id: Uuid) -> Result<(), UserError>;

    /// Lists how the signed-in user can sign in.
    async fn sign_in_methods(&self, user_id: Uuid) -> Result<SignInMethods, UserError>;

    /// Removes the signed-in user's identity for `provider` after a recent
    /// reauthentication. Refused when it is the account's last sign-in method.
    async fn unlink(&self, user_id: Uuid, provider: IdentityProvider) -> Result<(), UserError>;

    /// Finds the live account with exactly this address, for an administrator.
    async fn find_by_email(&self, email: &EmailAddress) -> Result<UserAccount, UserError>;

    /// Grants or revokes the global instructor role of `user_id` on behalf of the
    /// administrator `actor`. Requesting the current state succeeds without a
    /// change.
    ///
    /// Callers must have checked the actor's **current** role. Revoking only stops
    /// the account from creating courses; its course memberships stay as they are.
    async fn set_instructor(
        &self,
        actor: Uuid,
        user_id: Uuid,
        granted: bool,
    ) -> Result<(), UserError>;
}

/// The editable profile fields. `None` leaves a field unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileUpdate {
    /// New display name, already trimmed and validated.
    pub display_name: Option<String>,
}

/// [`UserService`] over the identity store, step-up markers and refresh sessions.
pub struct DefaultUserService {
    identities: Arc<dyn IdentityStore>,
    step_ups: Arc<dyn StepUpStore>,
    sessions: Arc<dyn RefreshSessionStore>,
}

impl DefaultUserService {
    /// Creates the service from its collaborators.
    pub(crate) fn new(
        identities: Arc<dyn IdentityStore>,
        step_ups: Arc<dyn StepUpStore>,
        sessions: Arc<dyn RefreshSessionStore>,
    ) -> Self {
        Self {
            identities,
            step_ups,
            sessions,
        }
    }

    /// Ends every session of `user_id`. A failure is logged and tolerated: the
    /// account is already deleted in MySQL, and refresh re-reads the account,
    /// refuses it and revokes its sessions then.
    async fn end_sessions(&self, user_id: Uuid) {
        if self
            .sessions
            .revoke_all(&user_id.to_string())
            .await
            .is_err()
        {
            tracing::warn!(%user_id, "could not revoke the sessions of a deleted account; refresh will refuse them");
        }
    }
}

impl DefaultUserService {
    /// See [`UserService::delete_account`].
    async fn delete_own_account(&self, user_id: Uuid) -> Result<(), UserError> {
        let account = self
            .identities
            .find_user(user_id)
            .await?
            .ok_or(UserError::NotFound)?;
        if account.status == AccountStatus::Deleted {
            // A retry after a lost response: finish the cleanup and succeed.
            self.end_sessions(user_id).await;
            return Ok(());
        }
        let recently_reauthenticated = self
            .step_ups
            .consume(user_id)
            .await
            .map_err(|_| UserError::Unavailable)?;
        if !recently_reauthenticated {
            return Err(UserError::ReauthenticationRequired);
        }
        match self.identities.delete_account(user_id).await? {
            DeletionOutcome::Deleted => tracing::info!(%user_id, "account deleted"),
            DeletionOutcome::AlreadyDeleted => {}
            DeletionOutcome::NotFound => return Err(UserError::NotFound),
        }
        self.end_sessions(user_id).await;
        Ok(())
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

    async fn update_profile(
        &self,
        user_id: Uuid,
        update: ProfileUpdate,
    ) -> Result<UserAccount, UserError> {
        let Some(display_name) = update.display_name else {
            return self.current_user(user_id).await;
        };
        let account = self
            .identities
            .update_display_name(user_id, display_name)
            .await?
            .ok_or(UserError::NotFound)?;
        tracing::info!(%user_id, "profile updated");
        Ok(account)
    }

    async fn delete_account(&self, user_id: Uuid) -> Result<(), UserError> {
        self.delete_own_account(user_id).await
    }

    async fn sign_in_methods(&self, user_id: Uuid) -> Result<SignInMethods, UserError> {
        self.identities
            .sign_in_methods(user_id)
            .await?
            .ok_or(UserError::NotFound)
    }

    async fn unlink(&self, user_id: Uuid, provider: IdentityProvider) -> Result<(), UserError> {
        let recently_reauthenticated = self
            .step_ups
            .consume(user_id)
            .await
            .map_err(|_| UserError::Unavailable)?;
        if !recently_reauthenticated {
            return Err(UserError::ReauthenticationRequired);
        }
        match self.identities.unlink_identity(user_id, provider).await? {
            UnlinkOutcome::Unlinked => {
                tracing::info!(%user_id, ?provider, "provider identity unlinked");
                Ok(())
            }
            UnlinkOutcome::NotLinked => Err(UserError::NotLinked),
            UnlinkOutcome::LastMethod => Err(UserError::LastSignInMethod),
            UnlinkOutcome::AccountUnavailable => Err(UserError::NotFound),
        }
    }

    async fn find_by_email(&self, email: &EmailAddress) -> Result<UserAccount, UserError> {
        self.identities
            .find_local_login(email)
            .await?
            .map(|login| login.account)
            .filter(UserAccount::can_sign_in)
            .ok_or(UserError::UnknownTarget)
    }

    async fn set_instructor(
        &self,
        actor: Uuid,
        user_id: Uuid,
        granted: bool,
    ) -> Result<(), UserError> {
        match self
            .identities
            .set_instructor(actor, user_id, granted)
            .await?
        {
            InstructorOutcome::Changed => {
                tracing::info!(
                    target: AUDIT_TARGET,
                    event = if granted { "instructor_granted" } else { "instructor_revoked" },
                    actor_id = %actor,
                    user_id = %user_id,
                );
                Ok(())
            }
            InstructorOutcome::Unchanged => Ok(()),
            InstructorOutcome::AccountUnavailable => Err(UserError::UnknownTarget),
            InstructorOutcome::Unverified => Err(UserError::TargetUnverified),
            InstructorOutcome::Administrator => Err(UserError::TargetIsAdministrator),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::auth::{
        identity::{AccountStatus, Role},
        service::tests::{FakeIdentityStore, FakeSessions},
        step_up::{StepUpStore, tests::FakeStepUps},
    };

    fn service(identities: FakeIdentityStore) -> (Arc<FakeIdentityStore>, DefaultUserService) {
        let identities = Arc::new(identities);
        (
            identities.clone(),
            DefaultUserService::new(
                identities,
                Arc::new(FakeStepUps::default()),
                Arc::new(FakeSessions::default()),
            ),
        )
    }

    struct Deletion {
        identities: Arc<FakeIdentityStore>,
        step_ups: Arc<FakeStepUps>,
        sessions: Arc<FakeSessions>,
        service: DefaultUserService,
    }

    fn deletion(step_ups: FakeStepUps, sessions: FakeSessions) -> Deletion {
        let identities = Arc::new(FakeIdentityStore::default());
        let step_ups = Arc::new(step_ups);
        let sessions = Arc::new(sessions);
        Deletion {
            service: DefaultUserService::new(
                identities.clone(),
                step_ups.clone(),
                sessions.clone(),
            ),
            identities,
            step_ups,
            sessions,
        }
    }

    #[tokio::test]
    async fn deletion_needs_a_fresh_reauthentication_and_tombstones_the_account() {
        let d = deletion(FakeStepUps::default(), FakeSessions::default());
        let id = d.identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );

        assert_eq!(
            d.service.delete_account(id).await,
            Err(UserError::ReauthenticationRequired)
        );
        assert_eq!(
            d.service.current_user(id).await.unwrap().status,
            AccountStatus::Active
        );

        d.step_ups.grant(id).await.unwrap();
        assert_eq!(d.service.delete_account(id).await, Ok(()));
        let tombstone = d.identities.find_user(id).await.unwrap().unwrap();
        assert_eq!(tombstone.status, AccountStatus::Deleted);
        assert_eq!(tombstone.email, None);
        assert_eq!(tombstone.display_name, "Deleted user");
        assert_eq!(d.service.current_user(id).await, Err(UserError::NotFound));
        assert_eq!(*d.sessions.revoked_users.lock().unwrap(), [id.to_string()]);
        assert!(
            d.step_ups.granted.lock().unwrap().is_empty(),
            "the proof is spent"
        );

        // A retry (the first response was lost) succeeds without a new proof.
        assert_eq!(d.service.delete_account(id).await, Ok(()));
    }

    #[tokio::test]
    async fn deletion_fails_closed_before_any_change_when_redis_is_down() {
        let d = deletion(
            FakeStepUps {
                unavailable: true,
                ..FakeStepUps::default()
            },
            FakeSessions::default(),
        );
        let id = d.identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        assert_eq!(
            d.service.delete_account(id).await,
            Err(UserError::Unavailable)
        );
        assert_eq!(
            d.service.current_user(id).await.unwrap().status,
            AccountStatus::Active
        );
    }

    #[tokio::test]
    async fn a_session_store_outage_after_the_change_still_deletes() {
        let d = deletion(
            FakeStepUps::default(),
            FakeSessions {
                unavailable: true,
                ..FakeSessions::default()
            },
        );
        let id = d.identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        d.step_ups.grant(id).await.unwrap();
        assert_eq!(d.service.delete_account(id).await, Ok(()));
        assert_eq!(d.service.current_user(id).await, Err(UserError::NotFound));
    }

    #[tokio::test]
    async fn unknown_accounts_cannot_be_deleted() {
        let d = deletion(FakeStepUps::default(), FakeSessions::default());
        assert_eq!(
            d.service.delete_account(Uuid::now_v7()).await,
            Err(UserError::NotFound)
        );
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

    #[tokio::test]
    async fn profile_updates_change_only_the_callers_display_name() {
        let (identities, service) = service(FakeIdentityStore::default());
        let caller = identities.insert(
            "a@example.com",
            AccountStatus::Unverified,
            Role::Student,
            None,
        );
        let other = identities.insert("b@example.com", AccountStatus::Active, Role::Student, None);

        let updated = service
            .update_profile(
                caller,
                ProfileUpdate {
                    display_name: Some("Ada L.".to_owned()),
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.display_name, "Ada L.");
        assert_eq!(updated.role, Role::Student);
        assert_eq!(updated.status, AccountStatus::Unverified);
        assert_eq!(
            service.current_user(other).await.unwrap().display_name,
            "Ada"
        );

        let unchanged = service
            .update_profile(caller, ProfileUpdate::default())
            .await
            .unwrap();
        assert_eq!(unchanged.display_name, "Ada L.");
    }

    #[tokio::test]
    async fn closed_accounts_cannot_update_their_profile() {
        let (identities, service) = service(FakeIdentityStore::default());
        let disabled = identities.insert(
            "d@example.com",
            AccountStatus::Disabled,
            Role::Student,
            None,
        );
        let update = ProfileUpdate {
            display_name: Some("New".to_owned()),
        };
        assert_eq!(
            service.update_profile(disabled, update.clone()).await,
            Err(UserError::NotFound)
        );
        assert_eq!(
            service.update_profile(Uuid::now_v7(), update).await,
            Err(UserError::NotFound)
        );
    }

    #[tokio::test]
    async fn unlinking_needs_reauthentication_and_never_removes_the_last_method() {
        use crate::features::auth::identity::{IdentityProvider, PasswordHash};

        let d = deletion(FakeStepUps::default(), FakeSessions::default());
        let federated = d.identities.insert(
            "fed@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        d.identities
            .link(IdentityProvider::Google, "google-1", federated);

        assert_eq!(
            d.service.unlink(federated, IdentityProvider::Google).await,
            Err(UserError::ReauthenticationRequired)
        );
        d.step_ups.grant(federated).await.unwrap();
        assert_eq!(
            d.service.unlink(federated, IdentityProvider::Google).await,
            Err(UserError::LastSignInMethod)
        );
        assert_eq!(
            d.service
                .sign_in_methods(federated)
                .await
                .unwrap()
                .identities
                .len(),
            1
        );

        let hash = PasswordHash::new(
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNo".to_owned(),
        )
        .unwrap();
        let both = d.identities.insert(
            "both@example.com",
            AccountStatus::Active,
            Role::Student,
            Some(hash),
        );
        d.identities.link(IdentityProvider::Microsoft, "ms-1", both);
        d.step_ups.grant(both).await.unwrap();
        assert_eq!(
            d.service.unlink(both, IdentityProvider::Microsoft).await,
            Ok(())
        );
        let methods = d.service.sign_in_methods(both).await.unwrap();
        assert!(methods.has_password);
        assert!(methods.identities.is_empty());

        d.step_ups.grant(both).await.unwrap();
        assert_eq!(
            d.service.unlink(both, IdentityProvider::Google).await,
            Err(UserError::NotLinked)
        );
    }
}
