//! Authentication use cases behind the HTTP handlers.
//!
//! Handlers depend on the [`AuthService`] contract so router tests can stub it;
//! [`DefaultAuthService`] implements it over the identity store, the password
//! hasher, the refresh-session store and the access-token service.

use std::sync::Arc;

use async_trait::async_trait;
use sea_orm::prelude::Uuid;
use thiserror::Error;

use super::{
    access_token::{AccessTokenService, IssuedAccessToken},
    identity::{
        EmailAddress, IdentityStore, IdentityStoreError, LocalLogin, NewStudentAccount,
        SignupOutcome, UserAccount,
    },
    password::{PasswordError, PasswordHashing},
    refresh_store::{IssuedSession, RefreshSessionStore, RefreshStoreError, RotationOutcome},
};
use crate::{
    error::AppError,
    features::mail::outbox::{Enqueued, MailJob, MailKind, MailOutbox},
};

/// A validated public signup.
pub struct Signup {
    /// Validated and normalized email address.
    pub email: EmailAddress,
    /// Plaintext password that already satisfies the policy. Never logged.
    pub password: String,
    /// Trimmed display name.
    pub display_name: String,
}

/// A password sign-in attempt.
pub struct Login {
    /// Validated and normalized email address.
    pub email: EmailAddress,
    /// Plaintext password as entered. Never logged.
    pub password: String,
}

/// Credentials issued by a successful sign-in.
#[derive(Debug)]
pub struct Session {
    /// Short-lived bearer token returned in the response body.
    pub access_token: IssuedAccessToken,
    /// Opaque refresh token returned only in the HttpOnly cookie.
    pub refresh_token: IssuedSession,
    /// The signed-in account, for the response's `user` object.
    pub account: UserAccount,
}

/// Failures of an authentication use case.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum AuthError {
    /// The email, password or account state does not permit sign-in. Every
    /// cause maps to this one variant so responses cannot reveal which.
    #[error("invalid credentials")]
    InvalidCredentials,
    /// A datastore needed for the operation is unavailable; retry later.
    #[error("a required datastore is unavailable")]
    Unavailable,
    /// An unexpected internal failure such as a hashing or signing error.
    #[error("internal authentication failure")]
    Internal,
}

/// Failures of [`AuthService::refresh`].
///
/// Refresh needs more outcomes than [`AuthError`]: the handler must know
/// whether to clear the cookie, keep it, or replace it.
#[derive(Debug)]
pub enum RefreshError {
    /// The token is unknown, expired, revoked or replayed, or the account may
    /// no longer sign in. The client must sign in again; clear the cookie.
    Rejected,
    /// Redis could not be asked before anything changed; keep the cookie.
    Unavailable,
    /// The token was rotated, but MySQL could not confirm the account. The
    /// successor must still reach the client, or the session would be lost:
    /// set it as the cookie and answer 503 so the client retries.
    AccountUnavailable(IssuedSession),
    /// An unexpected internal failure.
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

impl From<RefreshStoreError> for AuthError {
    fn from(error: RefreshStoreError) -> Self {
        match error {
            RefreshStoreError::Unavailable => Self::Unavailable,
            RefreshStoreError::InvalidIdentifier => {
                tracing::error!("refresh session store rejected a user id");
                Self::Internal
            }
        }
    }
}

impl From<AuthError> for AppError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::InvalidCredentials => Self::InvalidCredentials,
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

    /// Verifies a password and opens a refresh session.
    ///
    /// Unknown emails, OAuth-only accounts, wrong passwords and accounts that
    /// may not sign in all fail with [`AuthError::InvalidCredentials`], after
    /// the same amount of hashing work.
    async fn login(&self, login: Login) -> Result<Session, AuthError>;

    /// Revokes the session family of `refresh_token`. Unknown, malformed and
    /// already revoked tokens succeed, so logout is idempotent.
    async fn logout(&self, refresh_token: &str) -> Result<(), AuthError>;

    /// Rotates `refresh_token` and issues a new access token for the account's
    /// current role.
    ///
    /// Rotation is a single atomic Redis script, so concurrent use of one token
    /// yields at most one successor. Presenting an already rotated token revokes
    /// its whole family. An account that may no longer sign in loses every
    /// session. A session opened before the password was last replaced is refused
    /// and revoked.
    async fn refresh(&self, refresh_token: &str) -> Result<Session, RefreshError>;

    /// Revokes every refresh session of `user_id`.
    async fn logout_all(&self, user_id: Uuid) -> Result<(), AuthError>;
}

/// [`AuthService`] over MySQL identities, Argon2id, Redis sessions, JWTs and the
/// mail outbox.
pub struct DefaultAuthService {
    identities: Arc<dyn IdentityStore>,
    passwords: PasswordHashing,
    sessions: Arc<dyn RefreshSessionStore>,
    tokens: Arc<AccessTokenService>,
    outbox: Arc<dyn MailOutbox>,
}

impl DefaultAuthService {
    /// Creates the service from its collaborators.
    pub(crate) fn new(
        identities: Arc<dyn IdentityStore>,
        passwords: PasswordHashing,
        sessions: Arc<dyn RefreshSessionStore>,
        tokens: Arc<AccessTokenService>,
        outbox: Arc<dyn MailOutbox>,
    ) -> Self {
        Self {
            identities,
            passwords,
            sessions,
            tokens,
            outbox,
        }
    }
}

/// Queues a message without failing the request that triggered it.
///
/// The response must not depend on whether a message was queued: that would
/// reveal whether an account exists, and the user can always ask again.
pub(crate) async fn enqueue_quietly(outbox: &dyn MailOutbox, kind: MailKind, user_id: Uuid) {
    match outbox.enqueue(MailJob { kind, user_id }).await {
        Ok(Enqueued::Queued) => {}
        Ok(Enqueued::CoolingDown) => {
            tracing::info!(kind = kind.as_str(), %user_id, "mail suppressed by cooldown");
        }
        Err(_) => tracing::warn!(kind = kind.as_str(), %user_id, "mail could not be queued"),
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
                tracing::info!(%user_id, "student account created");
                enqueue_quietly(self.outbox.as_ref(), MailKind::VerifyEmail, user_id).await;
            }
            SignupOutcome::EmailTaken => {
                tracing::info!("signup for an already registered email accepted without changes");
                // Tell the real owner instead of the caller; the response is unchanged.
                if let Some(existing) = self.identities.find_local_login(&signup.email).await? {
                    enqueue_quietly(
                        self.outbox.as_ref(),
                        MailKind::AccountExists,
                        existing.account.id,
                    )
                    .await;
                }
            }
        }
        Ok(())
    }

    async fn login(&self, login: Login) -> Result<Session, AuthError> {
        let found = self.identities.find_local_login(&login.email).await?;
        let Some(LocalLogin {
            account,
            password_hash: Some(hash),
        }) = found
        else {
            // Unknown email or OAuth-only account: spend the same time as a
            // real verification before refusing.
            self.passwords.verify_dummy(login.password).await;
            tracing::debug!(reason = "no_local_credential", "login rejected");
            return Err(AuthError::InvalidCredentials);
        };
        if !self.passwords.verify(login.password, hash).await? {
            tracing::debug!(reason = "wrong_password", "login rejected");
            return Err(AuthError::InvalidCredentials);
        }
        if !account.can_sign_in() {
            tracing::debug!(reason = "account_status", status = ?account.status, "login rejected");
            return Err(AuthError::InvalidCredentials);
        }

        // Sign first: it cannot touch a datastore, so a failure leaves no session.
        let access_token = self.tokens.issue(account.id, account.role).map_err(|_| {
            tracing::error!("access token signing failed");
            AuthError::Internal
        })?;
        // `account` was read together with the hash just verified. If the password
        // was replaced meanwhile, this version is outdated and the session can
        // never be refreshed.
        let refresh_token = self
            .sessions
            .issue(&account.id.to_string(), account.session_version)
            .await?;
        tracing::info!(user_id = %account.id, "user signed in");
        Ok(Session {
            access_token,
            refresh_token,
            account,
        })
    }

    async fn logout(&self, refresh_token: &str) -> Result<(), AuthError> {
        self.sessions.revoke_session(refresh_token).await?;
        Ok(())
    }

    async fn refresh(&self, refresh_token: &str) -> Result<Session, RefreshError> {
        let outcome = self
            .sessions
            .rotate(refresh_token)
            .await
            .map_err(|error| match error {
                RefreshStoreError::Unavailable => RefreshError::Unavailable,
                RefreshStoreError::InvalidIdentifier => RefreshError::Internal,
            })?;
        let successor = match outcome {
            RotationOutcome::Rotated(successor) => successor,
            RotationOutcome::ReplayDetected => {
                // The store has already revoked the family and logged a warning.
                return Err(RefreshError::Rejected);
            }
            RotationOutcome::Revoked | RotationOutcome::Invalid => {
                tracing::debug!(reason = "unusable_token", "refresh rejected");
                return Err(RefreshError::Rejected);
            }
        };

        let Ok(user_id) = Uuid::parse_str(&successor.user_id) else {
            tracing::error!("refresh session holds a user id that is not a UUID");
            let _ = self.sessions.revoke_session(&successor.token).await;
            return Err(RefreshError::Rejected);
        };
        let account = match self.identities.find_user(user_id).await {
            Ok(account) => account,
            Err(IdentityStoreError::Unavailable) => {
                return Err(RefreshError::AccountUnavailable(successor));
            }
        };
        let Some(account) = account.filter(UserAccount::can_sign_in) else {
            // Disabled, deleted or gone since the session began: end every
            // session, not just this one.
            if self.sessions.revoke_all(&successor.user_id).await.is_err() {
                tracing::warn!(%user_id, "could not revoke the sessions of a closed account");
            }
            tracing::info!(%user_id, "refresh refused for an account that may not sign in");
            return Err(RefreshError::Rejected);
        };
        if successor.session_version != account.session_version {
            // Opened with a password that has since been replaced. Sessions opened
            // with the new password are unaffected. A failed revocation is
            // harmless: the versions can never match again.
            if self
                .sessions
                .revoke_session(&successor.token)
                .await
                .is_err()
            {
                tracing::warn!(%user_id, "could not revoke an outdated session");
            }
            tracing::info!(%user_id, "refresh refused for a session older than the password");
            return Err(RefreshError::Rejected);
        }

        let access_token = self.tokens.issue(account.id, account.role).map_err(|_| {
            tracing::error!("access token signing failed");
            RefreshError::Internal
        })?;
        Ok(Session {
            access_token,
            refresh_token: successor,
            account,
        })
    }

    async fn logout_all(&self, user_id: Uuid) -> Result<(), AuthError> {
        self.sessions.revoke_all(&user_id.to_string()).await?;
        tracing::info!(%user_id, "all sessions revoked");
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use sea_orm::prelude::{DateTime, Uuid};

    use super::*;
    use crate::{
        config::Settings,
        features::{
            auth::{
                identity::{
                    AccountStatus, DELETED_DISPLAY_NAME, DeletionOutcome, FederatedIdentity,
                    FederatedSignup, IdentityProvider, InstructorOutcome, LinkOutcome,
                    LinkedIdentity, PasswordHash, Role, SignInMethods, UnlinkOutcome,
                },
                refresh_store::RotationOutcome,
            },
            mail::outbox::tests::FakeOutbox,
        },
    };

    /// In-memory identity store.
    #[derive(Default)]
    pub(crate) struct FakeIdentityStore {
        /// Accounts by canonical email, with optional password hash.
        pub accounts: Mutex<HashMap<String, (UserAccount, Option<PasswordHash>)>>,
        /// When set, every call fails as unavailable.
        pub unavailable: bool,
        /// Linked provider identities: `(provider, subject)` to user id.
        pub identities: Mutex<HashMap<(IdentityProvider, String), Uuid>>,
        /// Tenant stored with each identity created by a federated signup.
        pub tenants: Mutex<HashMap<(IdentityProvider, String), Option<String>>>,
    }

    impl FakeIdentityStore {
        /// Links `(provider, subject)` to the existing account `user_id`.
        pub(crate) fn link(&self, provider: IdentityProvider, subject: &str, user_id: Uuid) {
            self.identities
                .lock()
                .unwrap()
                .insert((provider, subject.to_owned()), user_id);
        }

        /// Adds an account; returns its id.
        pub(crate) fn insert(
            &self,
            email: &str,
            status: AccountStatus,
            role: Role,
            hash: Option<PasswordHash>,
        ) -> Uuid {
            let account = account(status, role);
            let id = account.id;
            let email = EmailAddress::parse(email).unwrap();
            self.accounts
                .lock()
                .unwrap()
                .insert(email.normalized().to_owned(), (account, hash));
            id
        }
    }

    /// A deterministic account in `status` with `role`.
    pub(crate) fn account(status: AccountStatus, role: Role) -> UserAccount {
        UserAccount {
            id: Uuid::now_v7(),
            email: Some("Ada@Example.com".to_owned()),
            display_name: "Ada".to_owned(),
            role,
            status,
            email_verified: status == AccountStatus::Active,
            created_at: DateTime::default(),
            session_version: 0,
        }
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
            let active = account.into_active_model();
            let normalized = active.normalized_email.unwrap().unwrap();
            let mut accounts = self.accounts.lock().unwrap();
            if accounts.contains_key(&normalized) {
                return Ok(SignupOutcome::EmailTaken);
            }
            let account = super::tests::account(AccountStatus::Unverified, Role::Student);
            let id = account.id;
            accounts.insert(normalized, (account, Some(password_hash)));
            Ok(SignupOutcome::Created(id))
        }

        async fn find_local_login(
            &self,
            email: &EmailAddress,
        ) -> Result<Option<LocalLogin>, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            Ok(self
                .accounts
                .lock()
                .unwrap()
                .get(email.normalized())
                .map(|(account, hash)| LocalLogin {
                    account: account.clone(),
                    password_hash: hash.clone(),
                }))
        }

        async fn find_user(&self, id: Uuid) -> Result<Option<UserAccount>, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            Ok(self
                .accounts
                .lock()
                .unwrap()
                .values()
                .find(|(account, _)| account.id == id)
                .map(|(account, _)| account.clone()))
        }

        async fn find_by_external_identity(
            &self,
            provider: IdentityProvider,
            subject: &str,
        ) -> Result<Option<UserAccount>, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            let Some(user_id) = self
                .identities
                .lock()
                .unwrap()
                .get(&(provider, subject.to_owned()))
                .copied()
            else {
                return Ok(None);
            };
            self.find_user(user_id).await
        }

        async fn create_federated_student(
            &self,
            account: NewStudentAccount,
            identity: FederatedIdentity,
        ) -> Result<FederatedSignup, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            let active = account.into_active_model();
            let normalized = active.normalized_email.unwrap().unwrap();
            let mut accounts = self.accounts.lock().unwrap();
            if accounts.contains_key(&normalized) {
                return Ok(FederatedSignup::EmailTaken);
            }
            let mut identities = self.identities.lock().unwrap();
            let link = (identity.provider, identity.subject);
            if identities.contains_key(&link) {
                return Ok(FederatedSignup::IdentityTaken);
            }
            self.tenants
                .lock()
                .unwrap()
                .insert(link.clone(), identity.tenant_id);
            let status = if identity.email_verified {
                AccountStatus::Active
            } else {
                AccountStatus::Unverified
            };
            let mut created = super::tests::account(status, Role::Student);
            created.email = active.email.unwrap();
            let id = created.id;
            identities.insert(link, id);
            accounts.insert(normalized, (created, None));
            Ok(FederatedSignup::Created(id))
        }

        async fn update_display_name(
            &self,
            id: Uuid,
            display_name: String,
        ) -> Result<Option<UserAccount>, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            let mut accounts = self.accounts.lock().unwrap();
            let Some((account, _)) = accounts
                .values_mut()
                .find(|(account, _)| account.id == id && account.can_sign_in())
            else {
                return Ok(None);
            };
            account.display_name = display_name;
            Ok(Some(account.clone()))
        }

        async fn sign_in_methods(
            &self,
            id: Uuid,
        ) -> Result<Option<SignInMethods>, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            let has_password = match self
                .accounts
                .lock()
                .unwrap()
                .values()
                .find(|(account, _)| account.id == id && account.can_sign_in())
            {
                Some((_, hash)) => hash.is_some(),
                None => return Ok(None),
            };
            let identities = self
                .identities
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, user)| **user == id)
                .map(|((provider, _), _)| LinkedIdentity {
                    provider: *provider,
                    linked_at: DateTime::default(),
                })
                .collect();
            Ok(Some(SignInMethods {
                has_password,
                identities,
            }))
        }

        async fn link_identity(
            &self,
            id: Uuid,
            identity: FederatedIdentity,
        ) -> Result<LinkOutcome, IdentityStoreError> {
            let Some(_) = self.sign_in_methods(id).await? else {
                return Ok(LinkOutcome::AccountUnavailable);
            };
            let mut identities = self.identities.lock().unwrap();
            let key = (identity.provider, identity.subject);
            if let Some(owner) = identities.get(&key) {
                return Ok(if *owner == id {
                    LinkOutcome::AlreadyLinked
                } else {
                    LinkOutcome::IdentityTaken
                });
            }
            if identities
                .iter()
                .any(|((provider, _), user)| *user == id && *provider == key.0)
            {
                return Ok(LinkOutcome::ProviderTaken);
            }
            identities.insert(key, id);
            Ok(LinkOutcome::Linked)
        }

        async fn unlink_identity(
            &self,
            id: Uuid,
            provider: IdentityProvider,
        ) -> Result<UnlinkOutcome, IdentityStoreError> {
            let Some(methods) = self.sign_in_methods(id).await? else {
                return Ok(UnlinkOutcome::AccountUnavailable);
            };
            if !methods
                .identities
                .iter()
                .any(|identity| identity.provider == provider)
            {
                return Ok(UnlinkOutcome::NotLinked);
            }
            if !methods.has_password && methods.identities.len() == 1 {
                return Ok(UnlinkOutcome::LastMethod);
            }
            self.identities
                .lock()
                .unwrap()
                .retain(|(linked, _), user| !(*user == id && *linked == provider));
            Ok(UnlinkOutcome::Unlinked)
        }

        async fn delete_account(&self, id: Uuid) -> Result<DeletionOutcome, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            let mut accounts = self.accounts.lock().unwrap();
            let Some(key) = accounts
                .iter()
                .find(|(_, (account, _))| account.id == id)
                .map(|(key, _)| key.clone())
            else {
                return Ok(DeletionOutcome::NotFound);
            };
            let (mut account, _) = accounts.remove(&key).unwrap();
            if account.status == AccountStatus::Deleted {
                accounts.insert(key, (account, None));
                return Ok(DeletionOutcome::AlreadyDeleted);
            }
            account.status = AccountStatus::Deleted;
            account.email = None;
            account.display_name = DELETED_DISPLAY_NAME.to_owned();
            // Tombstones no longer own an address; keep them under their id.
            accounts.insert(format!("deleted:{id}"), (account, None));
            self.identities
                .lock()
                .unwrap()
                .retain(|_, user| *user != id);
            Ok(DeletionOutcome::Deleted)
        }

        async fn mark_email_verified(&self, id: Uuid) -> Result<bool, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            let mut accounts = self.accounts.lock().unwrap();
            let Some((account, _)) = accounts.values_mut().find(|(account, _)| account.id == id)
            else {
                return Ok(false);
            };
            if account.status != AccountStatus::Unverified {
                return Ok(false);
            }
            account.status = AccountStatus::Active;
            account.email_verified = true;
            Ok(true)
        }

        async fn replace_password(
            &self,
            id: Uuid,
            password_hash: PasswordHash,
        ) -> Result<bool, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            let mut accounts = self.accounts.lock().unwrap();
            let Some((account, hash)) = accounts.values_mut().find(|(account, _)| account.id == id)
            else {
                return Ok(false);
            };
            if !account.can_sign_in() || hash.is_none() {
                return Ok(false);
            }
            *hash = Some(password_hash);
            account.session_version += 1;
            if account.status == AccountStatus::Unverified {
                account.status = AccountStatus::Active;
                account.email_verified = true;
            }
            Ok(true)
        }

        async fn set_instructor(
            &self,
            _actor: Uuid,
            id: Uuid,
            granted: bool,
        ) -> Result<InstructorOutcome, IdentityStoreError> {
            if self.unavailable {
                return Err(IdentityStoreError::Unavailable);
            }
            let mut accounts = self.accounts.lock().unwrap();
            let Some((account, _)) = accounts
                .values_mut()
                .find(|(account, _)| account.id == id && account.can_sign_in())
            else {
                return Ok(InstructorOutcome::AccountUnavailable);
            };
            let requested = if granted {
                Role::Instructor
            } else {
                Role::Student
            };
            Ok(if account.role == Role::Admin {
                InstructorOutcome::Administrator
            } else if account.role == requested {
                InstructorOutcome::Unchanged
            } else if granted && !account.email_verified {
                InstructorOutcome::Unverified
            } else {
                account.role = requested;
                InstructorOutcome::Changed
            })
        }
    }

    /// In-memory refresh store recording calls.
    #[derive(Default)]
    pub(crate) struct FakeSessions {
        /// User ids sessions were issued for.
        pub issued: Mutex<Vec<String>>,
        /// Tokens passed to `revoke_session`.
        pub revoked: Mutex<Vec<String>>,
        /// User ids passed to `revoke_all`.
        pub revoked_users: Mutex<Vec<String>>,
        /// What `rotate` returns; `Invalid` when unset.
        pub rotation: Mutex<Option<RotationOutcome>>,
        /// When set, every call fails as unavailable.
        pub unavailable: bool,
    }

    #[async_trait]
    impl RefreshSessionStore for FakeSessions {
        async fn issue(
            &self,
            user_id: &str,
            session_version: u32,
        ) -> Result<IssuedSession, RefreshStoreError> {
            if self.unavailable {
                return Err(RefreshStoreError::Unavailable);
            }
            self.issued.lock().unwrap().push(user_id.to_owned());
            Ok(IssuedSession {
                token: format!("refresh-{}", Uuid::new_v4().simple()),
                family_id: "family".to_owned(),
                user_id: user_id.to_owned(),
                session_version,
                expires_in: Duration::from_secs(604_800),
            })
        }

        async fn rotate(&self, _token: &str) -> Result<RotationOutcome, RefreshStoreError> {
            if self.unavailable {
                return Err(RefreshStoreError::Unavailable);
            }
            Ok(self
                .rotation
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(RotationOutcome::Invalid))
        }

        async fn revoke_session(&self, token: &str) -> Result<(), RefreshStoreError> {
            if self.unavailable {
                return Err(RefreshStoreError::Unavailable);
            }
            self.revoked.lock().unwrap().push(token.to_owned());
            Ok(())
        }

        async fn revoke_all(&self, user_id: &str) -> Result<(), RefreshStoreError> {
            if self.unavailable {
                return Err(RefreshStoreError::Unavailable);
            }
            self.revoked_users.lock().unwrap().push(user_id.to_owned());
            Ok(())
        }
    }

    const PASSWORD: &str = "correct horse battery";

    struct Fixture {
        identities: Arc<FakeIdentityStore>,
        sessions: Arc<FakeSessions>,
        outbox: Arc<FakeOutbox>,
        service: DefaultAuthService,
    }

    fn fixture(identities: FakeIdentityStore, sessions: FakeSessions) -> Fixture {
        let identities = Arc::new(identities);
        let sessions = Arc::new(sessions);
        let outbox = Arc::new(FakeOutbox::default());
        let tokens = Arc::new(AccessTokenService::new(&Settings::for_tests().jwt));
        let service = DefaultAuthService::new(
            identities.clone(),
            PasswordHashing::new(),
            sessions.clone(),
            tokens,
            outbox.clone(),
        );
        Fixture {
            identities,
            sessions,
            outbox,
            service,
        }
    }

    async fn hash(password: &str) -> PasswordHash {
        PasswordHashing::new()
            .hash(password.to_owned())
            .await
            .unwrap()
    }

    fn login(email: &str, password: &str) -> Login {
        Login {
            email: EmailAddress::parse(email).unwrap(),
            password: password.to_owned(),
        }
    }

    fn signup(email: &str) -> Signup {
        Signup {
            email: EmailAddress::parse(email).unwrap(),
            password: PASSWORD.to_owned(),
            display_name: "Ada".to_owned(),
        }
    }

    #[tokio::test]
    async fn new_and_duplicate_signups_have_the_same_outcome() {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());

        assert_eq!(f.service.signup(signup("ada@example.com")).await, Ok(()));
        assert_eq!(f.service.signup(signup("ADA@example.com")).await, Ok(()));

        let accounts = f.identities.accounts.lock().unwrap();
        assert_eq!(accounts.len(), 1);
        let (account, stored) = &accounts["ada@example.com"];
        assert!(stored.as_ref().unwrap().expose().starts_with("$argon2id$"));

        // The new account is sent a verification link; the duplicate attempt
        // notifies the existing owner instead of the caller.
        let jobs = f.outbox.jobs.lock().unwrap();
        assert_eq!(
            *jobs,
            vec![
                MailJob {
                    kind: MailKind::VerifyEmail,
                    user_id: account.id
                },
                MailJob {
                    kind: MailKind::AccountExists,
                    user_id: account.id
                },
            ]
        );
    }

    #[tokio::test]
    async fn signup_succeeds_when_mail_cannot_be_queued() {
        let mut f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        f.service.outbox = Arc::new(FakeOutbox {
            unavailable: true,
            ..FakeOutbox::default()
        });
        assert_eq!(f.service.signup(signup("ada@example.com")).await, Ok(()));
        assert_eq!(f.identities.accounts.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn store_outage_is_reported_as_unavailable() {
        let f = fixture(
            FakeIdentityStore {
                unavailable: true,
                ..FakeIdentityStore::default()
            },
            FakeSessions::default(),
        );
        assert_eq!(
            f.service.signup(signup("ada@example.com")).await,
            Err(AuthError::Unavailable)
        );
        assert_eq!(
            f.service
                .login(login("ada@example.com", PASSWORD))
                .await
                .err(),
            Some(AuthError::Unavailable)
        );
    }

    #[tokio::test]
    async fn valid_login_issues_a_token_for_the_stored_role_and_a_session() {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        let id = f.identities.insert(
            "ada@example.com",
            AccountStatus::Unverified,
            Role::Admin,
            Some(hash(PASSWORD).await),
        );

        let session = f
            .service
            .login(login("  ADA@example.com ", PASSWORD))
            .await
            .unwrap();

        assert_eq!(session.account.id, id);
        assert!(
            !session.account.email_verified,
            "unverified accounts may sign in"
        );
        let tokens = AccessTokenService::new(&Settings::for_tests().jwt);
        let principal = tokens.verify(&session.access_token.token).unwrap();
        assert_eq!(principal.user_id(), id);
        assert_eq!(principal.role(), Role::Admin);
        assert_eq!(*f.sessions.issued.lock().unwrap(), [id.to_string()]);
    }

    #[tokio::test]
    async fn every_rejected_login_fails_the_same_way_without_a_session() {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        let password = Some(hash(PASSWORD).await);
        f.identities.insert(
            "active@example.com",
            AccountStatus::Active,
            Role::Student,
            password.clone(),
        );
        f.identities.insert(
            "oauth@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        for (status, email) in [
            (AccountStatus::Disabled, "disabled@example.com"),
            (AccountStatus::PendingDeletion, "pending@example.com"),
            (AccountStatus::Deleted, "deleted@example.com"),
        ] {
            f.identities
                .insert(email, status, Role::Student, password.clone());
        }

        for (email, password) in [
            ("unknown@example.com", PASSWORD),
            ("active@example.com", "wrong horse battery"),
            ("oauth@example.com", PASSWORD),
            ("disabled@example.com", PASSWORD),
            ("pending@example.com", PASSWORD),
            ("deleted@example.com", PASSWORD),
        ] {
            assert_eq!(
                f.service.login(login(email, password)).await.err(),
                Some(AuthError::InvalidCredentials),
                "{email}"
            );
        }
        assert!(f.sessions.issued.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn session_store_outage_fails_login_closed() {
        let f = fixture(
            FakeIdentityStore::default(),
            FakeSessions {
                unavailable: true,
                ..FakeSessions::default()
            },
        );
        f.identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            Some(hash(PASSWORD).await),
        );
        assert_eq!(
            f.service
                .login(login("ada@example.com", PASSWORD))
                .await
                .err(),
            Some(AuthError::Unavailable)
        );
        assert_eq!(f.service.logout("token").await, Err(AuthError::Unavailable));
    }

    fn successor(user_id: &str) -> IssuedSession {
        IssuedSession {
            token: "successor-token".to_owned(),
            family_id: "family".to_owned(),
            user_id: user_id.to_owned(),
            session_version: 0,
            expires_in: Duration::from_secs(600),
        }
    }

    /// A fixture whose next rotation succeeds for an account in `status`.
    fn rotating(status: AccountStatus, role: Role) -> (Fixture, Uuid) {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        let id = f.identities.insert("ada@example.com", status, role, None);
        *f.sessions.rotation.lock().unwrap() =
            Some(RotationOutcome::Rotated(successor(&id.to_string())));
        (f, id)
    }

    #[tokio::test]
    async fn refresh_returns_the_successor_and_a_token_for_the_current_role() {
        // The account was promoted after its session began.
        let (f, id) = rotating(AccountStatus::Active, Role::Admin);

        let session = f.service.refresh("old-token").await.unwrap();

        assert_eq!(session.refresh_token.token, "successor-token");
        assert_eq!(session.account.id, id);
        let tokens = AccessTokenService::new(&Settings::for_tests().jwt);
        let principal = tokens.verify(&session.access_token.token).unwrap();
        assert_eq!(principal.user_id(), id);
        assert_eq!(principal.role(), Role::Admin);
    }

    #[tokio::test]
    async fn closed_accounts_lose_every_session_on_refresh() {
        for status in [
            AccountStatus::Disabled,
            AccountStatus::PendingDeletion,
            AccountStatus::Deleted,
        ] {
            let (f, id) = rotating(status, Role::Student);
            assert!(
                matches!(f.service.refresh("old").await, Err(RefreshError::Rejected)),
                "{status:?}"
            );
            assert_eq!(*f.sessions.revoked_users.lock().unwrap(), [id.to_string()]);
        }
    }

    #[tokio::test]
    async fn a_login_that_raced_a_password_reset_cannot_be_refreshed() {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        let id = f.identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            Some(hash(PASSWORD).await),
        );
        // The login read the old credential; its session is created only after the
        // reset has replaced the password and revoked every session it could see.
        let raced = f
            .service
            .login(login("ada@example.com", PASSWORD))
            .await
            .unwrap();
        assert!(
            f.identities
                .replace_password(id, hash("a brand new passphrase").await)
                .await
                .unwrap()
        );
        *f.sessions.rotation.lock().unwrap() =
            Some(RotationOutcome::Rotated(raced.refresh_token.clone()));
        assert!(matches!(
            f.service.refresh("old").await,
            Err(RefreshError::Rejected)
        ));
        assert_eq!(
            *f.sessions.revoked.lock().unwrap(),
            [raced.refresh_token.token]
        );
        assert!(
            f.sessions.revoked_users.lock().unwrap().is_empty(),
            "sessions opened with the new password stay"
        );

        // A sign-in with the new password is bound to the new version and works.
        let current = f
            .service
            .login(login("ada@example.com", "a brand new passphrase"))
            .await
            .unwrap();
        assert_eq!(current.refresh_token.session_version, 1);
        *f.sessions.rotation.lock().unwrap() =
            Some(RotationOutcome::Rotated(current.refresh_token));
        assert!(f.service.refresh("old").await.is_ok());
    }

    #[tokio::test]
    async fn a_session_for_a_vanished_user_is_rejected() {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        let ghost = Uuid::now_v7().to_string();
        *f.sessions.rotation.lock().unwrap() = Some(RotationOutcome::Rotated(successor(&ghost)));
        assert!(matches!(
            f.service.refresh("old").await,
            Err(RefreshError::Rejected)
        ));
        assert_eq!(*f.sessions.revoked_users.lock().unwrap(), [ghost]);
    }

    #[tokio::test]
    async fn unusable_tokens_are_rejected_without_touching_mysql() {
        for outcome in [
            RotationOutcome::ReplayDetected,
            RotationOutcome::Revoked,
            RotationOutcome::Invalid,
        ] {
            let f = fixture(
                FakeIdentityStore {
                    unavailable: true,
                    ..FakeIdentityStore::default()
                },
                FakeSessions::default(),
            );
            *f.sessions.rotation.lock().unwrap() = Some(outcome.clone());
            assert!(
                matches!(f.service.refresh("old").await, Err(RefreshError::Rejected)),
                "{outcome:?}"
            );
        }
    }

    #[tokio::test]
    async fn redis_outage_fails_refresh_closed_before_rotation() {
        let f = fixture(
            FakeIdentityStore::default(),
            FakeSessions {
                unavailable: true,
                ..FakeSessions::default()
            },
        );
        assert!(matches!(
            f.service.refresh("old").await,
            Err(RefreshError::Unavailable)
        ));
    }

    #[tokio::test]
    async fn mysql_outage_after_rotation_hands_back_the_successor() {
        let f = fixture(
            FakeIdentityStore {
                unavailable: true,
                ..FakeIdentityStore::default()
            },
            FakeSessions::default(),
        );
        let id = Uuid::now_v7().to_string();
        *f.sessions.rotation.lock().unwrap() = Some(RotationOutcome::Rotated(successor(&id)));
        match f.service.refresh("old").await {
            Err(RefreshError::AccountUnavailable(next)) => {
                assert_eq!(next.token, "successor-token")
            }
            other => panic!("expected the successor to be returned, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn logout_all_revokes_every_session_of_the_user() {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        let id = Uuid::now_v7();
        assert_eq!(f.service.logout_all(id).await, Ok(()));
        assert_eq!(*f.sessions.revoked_users.lock().unwrap(), [id.to_string()]);

        let down = fixture(
            FakeIdentityStore::default(),
            FakeSessions {
                unavailable: true,
                ..FakeSessions::default()
            },
        );
        assert_eq!(
            down.service.logout_all(id).await,
            Err(AuthError::Unavailable)
        );
    }

    #[derive(Clone, Default)]
    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
        type Writer = LogBuffer;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    /// Runs a successful and a failed login with DEBUG logs captured.
    async fn login_logs() -> (String, Session) {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        f.identities.insert(
            "secret.person@example.com",
            AccountStatus::Active,
            Role::Student,
            Some(hash(PASSWORD).await),
        );
        let buffer = LogBuffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(buffer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        // Parallel tests without a subscriber may have cached "never" for these callsites.
        tracing::callsite::rebuild_interest_cache();
        let session = f
            .service
            .login(login("secret.person@example.com", PASSWORD))
            .await
            .unwrap();
        let _ = f
            .service
            .login(login("secret.person@example.com", "wrong horse battery"))
            .await;
        let logs = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        (logs, session)
    }

    #[tokio::test]
    async fn login_never_logs_passwords_tokens_or_email_addresses() {
        let mut attempt = login_logs().await;
        // Tracing caches callsite interest process-wide; retry until captured.
        for _ in 0..50 {
            if attempt.0.contains("user signed in") && attempt.0.contains("wrong_password") {
                break;
            }
            attempt = login_logs().await;
        }
        let (logs, session) = attempt;
        assert!(
            logs.contains("user signed in"),
            "logs were not captured: {logs}"
        );
        for secret in [
            PASSWORD,
            "wrong horse battery",
            session.access_token.token.as_str(),
            session.refresh_token.token.as_str(),
            "secret.person",
        ] {
            assert!(!logs.contains(secret), "leaked {secret:?} in {logs}");
        }
        assert!(!format!("{session:?}").contains(&session.refresh_token.token));
        assert!(!format!("{session:?}").contains(&session.access_token.token));
    }

    #[tokio::test]
    async fn logout_revokes_the_presented_session() {
        let f = fixture(FakeIdentityStore::default(), FakeSessions::default());
        assert_eq!(f.service.logout("refresh-token").await, Ok(()));
        assert_eq!(*f.sessions.revoked.lock().unwrap(), ["refresh-token"]);
    }

    mod integration {
        use std::env;

        use super::*;
        use crate::{
            config::{AuthSettings, RedisSettings, RedisTlsMode},
            features::auth::refresh_store::RedisRefreshSessionStore,
            infrastructure::RedisClient,
        };

        /// A service over live Redis and an in-memory identity store holding
        /// `ada@example.com` with [`PASSWORD`].
        async fn live_service() -> (DefaultAuthService, Arc<RedisRefreshSessionStore>) {
            let redis = RedisClient::initialize(&RedisSettings {
                url: env::var("REDIS_URL").expect("REDIS_URL is set by the integration script"),
                connect_timeout: Duration::from_secs(2),
                command_timeout: Duration::from_secs(2),
                tls_mode: RedisTlsMode::Disabled,
                tls_ca_path: None,
            })
            .await
            .unwrap();
            let sessions = Arc::new(RedisRefreshSessionStore::new(
                redis,
                AuthSettings {
                    refresh_token_ttl: Duration::from_secs(60),
                    refresh_family_max_lifetime: Duration::from_secs(120),
                    refresh_cookie_secure: true,
                },
            ));
            let identities = Arc::new(FakeIdentityStore::default());
            identities.insert(
                "ada@example.com",
                AccountStatus::Active,
                Role::Student,
                Some(hash(PASSWORD).await),
            );
            let service = DefaultAuthService::new(
                identities,
                PasswordHashing::new(),
                sessions.clone(),
                Arc::new(AccessTokenService::new(&Settings::for_tests().jwt)),
                Arc::new(FakeOutbox::default()),
            );
            (service, sessions)
        }

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service (REDIS_URL)"]
        async fn logout_revokes_the_login_session_in_redis() {
            let (service, sessions) = live_service().await;

            let first = service
                .login(login("ada@example.com", PASSWORD))
                .await
                .unwrap();
            let second = service
                .login(login("ada@example.com", PASSWORD))
                .await
                .unwrap();
            service.logout(&first.refresh_token.token).await.unwrap();
            service.logout(&first.refresh_token.token).await.unwrap();

            assert_eq!(
                sessions.rotate(&first.refresh_token.token).await.unwrap(),
                RotationOutcome::Revoked,
                "a logged-out token must never refresh"
            );
            assert!(
                matches!(
                    sessions.rotate(&second.refresh_token.token).await.unwrap(),
                    RotationOutcome::Rotated(_)
                ),
                "logout only ends the presented session"
            );
        }

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service (REDIS_URL)"]
        async fn refresh_rotates_detects_replay_and_logout_all_ends_everything() {
            let (service, _) = live_service().await;

            let first = service
                .login(login("ada@example.com", PASSWORD))
                .await
                .unwrap();
            let refreshed = service.refresh(&first.refresh_token.token).await.unwrap();
            assert_ne!(refreshed.refresh_token.token, first.refresh_token.token);
            assert_eq!(
                refreshed.refresh_token.family_id,
                first.refresh_token.family_id
            );

            // Replaying the spent token revokes the family, including the successor.
            assert!(matches!(
                service.refresh(&first.refresh_token.token).await,
                Err(RefreshError::Rejected)
            ));
            assert!(matches!(
                service.refresh(&refreshed.refresh_token.token).await,
                Err(RefreshError::Rejected)
            ));

            // Logout-all ends every remaining session.
            let phone = service
                .login(login("ada@example.com", PASSWORD))
                .await
                .unwrap();
            let laptop = service
                .login(login("ada@example.com", PASSWORD))
                .await
                .unwrap();
            service.logout_all(phone.account.id).await.unwrap();
            for token in [&phone.refresh_token.token, &laptop.refresh_token.token] {
                assert!(matches!(
                    service.refresh(token).await,
                    Err(RefreshError::Rejected)
                ));
            }
        }

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service (REDIS_URL)"]
        async fn concurrent_refreshes_of_one_token_have_a_single_winner() {
            let (service, _) = live_service().await;
            let service = Arc::new(service);
            let first = service
                .login(login("ada@example.com", PASSWORD))
                .await
                .unwrap();

            let attempts: Vec<_> = (0..8)
                .map(|_| {
                    let service = Arc::clone(&service);
                    let token = first.refresh_token.token.clone();
                    tokio::spawn(async move { service.refresh(&token).await })
                })
                .collect();
            let mut winners = 0;
            for attempt in attempts {
                match attempt.await.unwrap() {
                    Ok(_) => winners += 1,
                    Err(RefreshError::Rejected) => {}
                    Err(other) => panic!("unexpected refresh failure {other:?}"),
                }
            }
            assert_eq!(winners, 1, "exactly one concurrent refresh may succeed");
        }
    }
}
