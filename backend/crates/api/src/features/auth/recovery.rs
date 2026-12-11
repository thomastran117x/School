//! Email verification and password recovery use cases (AUTH-13).
//!
//! Requests that name an email address (resend, forgot) always succeed the same
//! way, so they cannot be used to discover accounts; a message is queued only when
//! the account needs it. Links are redeemed with one-time tokens minted by the mail
//! worker (see [`email_token`](crate::features::auth::email_token)).

use std::sync::Arc;

use async_trait::async_trait;
use thiserror::Error;

use super::{
    email_token::{EmailTokenError, EmailTokenPurpose, EmailTokenStore, email_fingerprint},
    identity::{AccountStatus, EmailAddress, IdentityStore, IdentityStoreError, UserAccount},
    password::{PasswordError, PasswordHashing},
    refresh_store::RefreshSessionStore,
    service::enqueue_quietly,
};
use crate::{
    error::AppError,
    features::mail::outbox::{MailKind, MailOutbox},
};

/// Failures of a recovery use case.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum RecoveryError {
    /// The link is unknown, expired, already used, issued for another purpose, or
    /// no longer matches the account. The causes are not distinguished.
    #[error("invalid or expired token")]
    InvalidToken,
    /// A datastore needed for the operation is unavailable; retry later.
    #[error("a required datastore is unavailable")]
    Unavailable,
    /// An unexpected internal failure, such as a hashing error.
    #[error("internal recovery failure")]
    Internal,
}

impl From<IdentityStoreError> for RecoveryError {
    fn from(error: IdentityStoreError) -> Self {
        match error {
            IdentityStoreError::Unavailable => Self::Unavailable,
        }
    }
}

impl From<EmailTokenError> for RecoveryError {
    fn from(error: EmailTokenError) -> Self {
        match error {
            EmailTokenError::Unavailable => Self::Unavailable,
        }
    }
}

impl From<PasswordError> for RecoveryError {
    fn from(error: PasswordError) -> Self {
        tracing::error!(error = %error, "password hashing failed");
        Self::Internal
    }
}

impl From<RecoveryError> for AppError {
    fn from(error: RecoveryError) -> Self {
        match error {
            RecoveryError::InvalidToken => Self::InvalidToken,
            RecoveryError::Unavailable => Self::DependencyUnavailable,
            RecoveryError::Internal => Self::internal("recovery operation failed"),
        }
    }
}

/// Email verification and password recovery use cases.
#[async_trait]
pub trait RecoveryService: Send + Sync {
    /// Redeems a verification link: an `UNVERIFIED` account becomes `ACTIVE`.
    ///
    /// Redeeming a link for an already verified account succeeds without change.
    async fn verify_email(&self, token: &str) -> Result<(), RecoveryError>;

    /// Queues a new verification link when `email` belongs to an unverified
    /// account. Succeeds identically for every address.
    async fn resend_verification(&self, email: &EmailAddress) -> Result<(), RecoveryError>;

    /// Queues a reset link (or, for an account without a password, a message
    /// explaining how it signs in). Succeeds identically for every address.
    async fn forgot_password(&self, email: &EmailAddress) -> Result<(), RecoveryError>;

    /// Redeems a reset link: sets `password` and ends every session.
    ///
    /// `password` must already satisfy the password policy.
    async fn reset_password(&self, token: &str, password: String) -> Result<(), RecoveryError>;
}

/// [`RecoveryService`] over the identity store, email tokens, the mail outbox and
/// the refresh-session store.
pub struct DefaultRecoveryService {
    identities: Arc<dyn IdentityStore>,
    tokens: Arc<dyn EmailTokenStore>,
    outbox: Arc<dyn MailOutbox>,
    passwords: PasswordHashing,
    sessions: Arc<dyn RefreshSessionStore>,
}

impl DefaultRecoveryService {
    /// Creates the service from its collaborators.
    pub(crate) fn new(
        identities: Arc<dyn IdentityStore>,
        tokens: Arc<dyn EmailTokenStore>,
        outbox: Arc<dyn MailOutbox>,
        passwords: PasswordHashing,
        sessions: Arc<dyn RefreshSessionStore>,
    ) -> Self {
        Self {
            identities,
            tokens,
            outbox,
            passwords,
            sessions,
        }
    }

    /// Loads the account a token was issued to and checks that the link still
    /// applies: the account may sign in and still has the address it was sent to.
    async fn token_account(
        &self,
        user_id: sea_orm::prelude::Uuid,
        fingerprint: &str,
    ) -> Result<UserAccount, RecoveryError> {
        let account = self
            .identities
            .find_user(user_id)
            .await?
            .filter(UserAccount::can_sign_in)
            .ok_or(RecoveryError::InvalidToken)?;
        let current = account
            .email
            .as_deref()
            .and_then(|email| EmailAddress::parse(email).ok())
            .map(|email| email_fingerprint(email.normalized()));
        if current.as_deref() != Some(fingerprint) {
            return Err(RecoveryError::InvalidToken);
        }
        Ok(account)
    }
}

#[async_trait]
impl RecoveryService for DefaultRecoveryService {
    async fn verify_email(&self, token: &str) -> Result<(), RecoveryError> {
        let redeemed = self
            .tokens
            .consume(EmailTokenPurpose::VerifyEmail, token)
            .await?
            .ok_or(RecoveryError::InvalidToken)?;
        let account = self
            .token_account(redeemed.user_id, &redeemed.email_fingerprint)
            .await?;
        if account.status == AccountStatus::Unverified
            && self.identities.mark_email_verified(account.id).await?
        {
            tracing::info!(user_id = %account.id, "email address verified");
        }
        Ok(())
    }

    async fn resend_verification(&self, email: &EmailAddress) -> Result<(), RecoveryError> {
        if let Some(found) = self.identities.find_local_login(email).await?
            && found.account.status == AccountStatus::Unverified
        {
            enqueue_quietly(
                self.outbox.as_ref(),
                MailKind::VerifyEmail,
                found.account.id,
            )
            .await;
        }
        Ok(())
    }

    async fn forgot_password(&self, email: &EmailAddress) -> Result<(), RecoveryError> {
        if let Some(found) = self.identities.find_local_login(email).await?
            && found.account.can_sign_in()
        {
            let kind = if found.password_hash.is_some() {
                MailKind::PasswordReset
            } else {
                MailKind::OAuthOnlyRecovery
            };
            enqueue_quietly(self.outbox.as_ref(), kind, found.account.id).await;
        }
        Ok(())
    }

    async fn reset_password(&self, token: &str, password: String) -> Result<(), RecoveryError> {
        let redeemed = self
            .tokens
            .peek(EmailTokenPurpose::PasswordReset, token)
            .await?
            .ok_or(RecoveryError::InvalidToken)?;
        let account = self
            .token_account(redeemed.user_id, &redeemed.email_fingerprint)
            .await?;
        let hash = self.passwords.hash(password).await?;
        let user_id = account.id.to_string();

        // End every session before the link is spent: if Redis is down the request
        // fails with the link still usable, rather than leaving old sessions alive.
        self.sessions
            .revoke_all(&user_id)
            .await
            .map_err(|_| RecoveryError::Unavailable)?;
        self.tokens
            .consume(EmailTokenPurpose::PasswordReset, token)
            .await?
            .ok_or(RecoveryError::InvalidToken)?;
        if !self.identities.replace_password(account.id, hash).await? {
            return Err(RecoveryError::InvalidToken);
        }
        // Ends sessions opened with the old password since the first revocation
        // right away. Any that this misses (Redis down, or a sign-in still in
        // progress) carry the previous session version, so refresh refuses them.
        if self.sessions.revoke_all(&user_id).await.is_err() {
            tracing::warn!(%user_id, "could not repeat session revocation after a password reset");
        }
        tracing::info!(%user_id, "password reset; all sessions revoked");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use sea_orm::prelude::Uuid;

    use super::*;
    use crate::features::{
        auth::{
            email_token::tests::FakeEmailTokens,
            identity::{PasswordHash, Role},
            password::PasswordHashing,
            service::tests::{FakeIdentityStore, FakeSessions},
        },
        mail::outbox::{MailJob, tests::FakeOutbox},
    };

    const NEW_PASSWORD: &str = "a brand new passphrase";

    struct Fixture {
        identities: Arc<FakeIdentityStore>,
        tokens: Arc<FakeEmailTokens>,
        outbox: Arc<FakeOutbox>,
        sessions: Arc<FakeSessions>,
        service: DefaultRecoveryService,
    }

    fn fixture() -> Fixture {
        let identities = Arc::new(FakeIdentityStore::default());
        let tokens = Arc::new(FakeEmailTokens::default());
        let outbox = Arc::new(FakeOutbox::default());
        let sessions = Arc::new(FakeSessions::default());
        let service = DefaultRecoveryService::new(
            identities.clone(),
            tokens.clone(),
            outbox.clone(),
            PasswordHashing::new(),
            sessions.clone(),
        );
        Fixture {
            identities,
            tokens,
            outbox,
            sessions,
            service,
        }
    }

    async fn hash(password: &str) -> PasswordHash {
        PasswordHashing::new()
            .hash(password.to_owned())
            .await
            .unwrap()
    }

    fn email(value: &str) -> EmailAddress {
        EmailAddress::parse(value).unwrap()
    }

    /// The fake store gives every account the address `Ada@Example.com`.
    const ACCOUNT_EMAIL: &str = "ada@example.com";

    fn status_of(f: &Fixture, id: Uuid) -> AccountStatus {
        f.identities
            .accounts
            .lock()
            .unwrap()
            .values()
            .find(|(account, _)| account.id == id)
            .unwrap()
            .0
            .status
    }

    fn jobs(f: &Fixture) -> Vec<MailJob> {
        f.outbox.jobs.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn verification_activates_the_account_once() {
        let f = fixture();
        let id = f.identities.insert(
            ACCOUNT_EMAIL,
            AccountStatus::Unverified,
            Role::Student,
            None,
        );
        let token = f
            .tokens
            .grant(EmailTokenPurpose::VerifyEmail, id, ACCOUNT_EMAIL);

        assert_eq!(f.service.verify_email(&token).await, Ok(()));
        assert_eq!(status_of(&f, id), AccountStatus::Active);
        assert_eq!(
            f.service.verify_email(&token).await,
            Err(RecoveryError::InvalidToken),
            "a link works once"
        );
    }

    #[tokio::test]
    async fn verification_rejects_wrong_purpose_changed_address_and_closed_accounts() {
        let f = fixture();
        let id = f.identities.insert(
            ACCOUNT_EMAIL,
            AccountStatus::Unverified,
            Role::Student,
            None,
        );
        let reset = f
            .tokens
            .grant(EmailTokenPurpose::PasswordReset, id, ACCOUNT_EMAIL);
        let elsewhere = f
            .tokens
            .grant(EmailTokenPurpose::VerifyEmail, id, "other@example.com");
        let disabled = f.identities.insert(
            "b@example.com",
            AccountStatus::Disabled,
            Role::Student,
            None,
        );
        let closed = f
            .tokens
            .grant(EmailTokenPurpose::VerifyEmail, disabled, ACCOUNT_EMAIL);

        for token in [reset.as_str(), elsewhere.as_str(), closed.as_str(), "junk"] {
            assert_eq!(
                f.service.verify_email(token).await,
                Err(RecoveryError::InvalidToken)
            );
        }
        assert_eq!(status_of(&f, id), AccountStatus::Unverified);
    }

    #[tokio::test]
    async fn resend_and_forgot_respond_alike_for_every_address() {
        let f = fixture();
        let unverified = f.identities.insert(
            "new@example.com",
            AccountStatus::Unverified,
            Role::Student,
            Some(hash("old password here").await),
        );
        let oauth_only = f.identities.insert(
            "fed@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        f.identities.insert(
            "closed@example.com",
            AccountStatus::Disabled,
            Role::Student,
            Some(hash("old password here").await),
        );

        for address in [
            "new@example.com",
            "fed@example.com",
            "closed@example.com",
            "nobody@example.com",
        ] {
            assert_eq!(f.service.resend_verification(&email(address)).await, Ok(()));
            assert_eq!(f.service.forgot_password(&email(address)).await, Ok(()));
        }
        assert_eq!(
            jobs(&f),
            vec![
                MailJob {
                    kind: MailKind::VerifyEmail,
                    user_id: unverified
                },
                MailJob {
                    kind: MailKind::PasswordReset,
                    user_id: unverified
                },
                MailJob {
                    kind: MailKind::OAuthOnlyRecovery,
                    user_id: oauth_only
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_mail_outage_does_not_change_the_response() {
        let mut f = fixture();
        f.service.outbox = Arc::new(FakeOutbox {
            unavailable: true,
            ..FakeOutbox::default()
        });
        f.identities.insert(
            ACCOUNT_EMAIL,
            AccountStatus::Unverified,
            Role::Student,
            Some(hash("old password here").await),
        );
        assert_eq!(
            f.service.resend_verification(&email(ACCOUNT_EMAIL)).await,
            Ok(())
        );
        assert_eq!(
            f.service.forgot_password(&email(ACCOUNT_EMAIL)).await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn reset_replaces_the_password_and_revokes_sessions() {
        let f = fixture();
        let id = f.identities.insert(
            ACCOUNT_EMAIL,
            AccountStatus::Unverified,
            Role::Student,
            Some(hash("old password here").await),
        );
        let token = f
            .tokens
            .grant(EmailTokenPurpose::PasswordReset, id, ACCOUNT_EMAIL);

        assert_eq!(
            f.service
                .reset_password(&token, NEW_PASSWORD.to_owned())
                .await,
            Ok(())
        );
        let (account, stored) = f.identities.accounts.lock().unwrap()[ACCOUNT_EMAIL].clone();
        assert!(
            PasswordHashing::new()
                .verify(NEW_PASSWORD.to_owned(), stored.unwrap())
                .await
                .unwrap()
        );
        assert_eq!(
            account.status,
            AccountStatus::Active,
            "the reset proved the address"
        );
        assert_eq!(
            *f.sessions.revoked_users.lock().unwrap(),
            vec![id.to_string(), id.to_string()]
        );
        assert_eq!(
            f.service
                .reset_password(&token, NEW_PASSWORD.to_owned())
                .await,
            Err(RecoveryError::InvalidToken),
            "a link works once"
        );
    }

    #[tokio::test]
    async fn reset_keeps_the_link_when_sessions_cannot_be_revoked() {
        let mut f = fixture();
        f.service.sessions = Arc::new(FakeSessions {
            unavailable: true,
            ..FakeSessions::default()
        });
        let id = f.identities.insert(
            ACCOUNT_EMAIL,
            AccountStatus::Active,
            Role::Student,
            Some(hash("old password here").await),
        );
        let token = f
            .tokens
            .grant(EmailTokenPurpose::PasswordReset, id, ACCOUNT_EMAIL);

        assert_eq!(
            f.service
                .reset_password(&token, NEW_PASSWORD.to_owned())
                .await,
            Err(RecoveryError::Unavailable)
        );
        assert!(
            f.tokens.live.lock().unwrap().contains_key(&token),
            "the user can retry with the same link"
        );
    }

    #[tokio::test]
    async fn reset_refuses_closed_accounts_and_verification_links() {
        let f = fixture();
        let disabled = f.identities.insert(
            ACCOUNT_EMAIL,
            AccountStatus::Disabled,
            Role::Student,
            Some(hash("old password here").await),
        );
        let closed = f
            .tokens
            .grant(EmailTokenPurpose::PasswordReset, disabled, ACCOUNT_EMAIL);
        let wrong_purpose = f
            .tokens
            .grant(EmailTokenPurpose::VerifyEmail, disabled, ACCOUNT_EMAIL);
        for token in [closed, wrong_purpose] {
            assert_eq!(
                f.service
                    .reset_password(&token, NEW_PASSWORD.to_owned())
                    .await,
                Err(RecoveryError::InvalidToken)
            );
        }
        assert!(f.sessions.revoked_users.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn concurrent_resets_with_one_link_have_one_winner() {
        let f = fixture();
        let id = f.identities.insert(
            ACCOUNT_EMAIL,
            AccountStatus::Active,
            Role::Student,
            Some(hash("old password here").await),
        );
        let token = f
            .tokens
            .grant(EmailTokenPurpose::PasswordReset, id, ACCOUNT_EMAIL);
        let service = Arc::new(f.service);
        let mut outcomes = Vec::new();
        let racers: Vec<_> = (0..4)
            .map(|_| {
                let service = service.clone();
                let token = token.clone();
                tokio::spawn(async move {
                    service
                        .reset_password(&token, NEW_PASSWORD.to_owned())
                        .await
                })
            })
            .collect();
        for racer in racers {
            outcomes.push(racer.await.unwrap());
        }
        assert_eq!(outcomes.iter().filter(|o| o.is_ok()).count(), 1);
        assert!(
            outcomes
                .iter()
                .all(|o| o.is_ok() || *o == Err(RecoveryError::InvalidToken))
        );
    }
}
