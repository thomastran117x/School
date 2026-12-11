//! Persistence contract for accounts and their sign-in methods.
//!
//! [`IdentityStore`] is what services and handlers depend on;
//! [`MySqlIdentityStore`] implements it over SeaORM through
//! [`DatabaseClient::run`], so every query keeps the shared deadline and
//! sanitized error contract.
//!
//! Infrastructure failures surface as [`IdentityStoreError::Unavailable`] and
//! are logged here with a fixed label only. Expected outcomes, such as an email
//! address that is already registered, are part of the `Ok` value.

use std::fmt;

use async_trait::async_trait;
use sea_orm::{
    ActiveEnum, ActiveValue, ColumnTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    SqlErr, TransactionTrait,
    prelude::{DateTime, Expr, Uuid},
};
use thiserror::Error;

use super::{
    AccountStatus, EmailAddress, IdentityProvider, NewExternalIdentity, NewLocalCredential,
    NewStudentAccount, PasswordHash, Role,
    entities::{account_role_change, external_identity, local_credential, user},
};
use crate::infrastructure::{DatabaseClient, DatabaseError};

/// Result of creating a local student account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignupOutcome {
    /// The account and its password credential were created.
    Created(Uuid),
    /// Another account already uses the canonical email; nothing was written.
    EmailTaken,
}

/// Result of deleting an account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeletionOutcome {
    /// The account was turned into an anonymized tombstone just now.
    Deleted,
    /// The account was already deleted; nothing changed.
    AlreadyDeleted,
    /// No account has this id.
    NotFound,
}

/// The ways an account can sign in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInMethods {
    /// Whether the account has a password credential.
    pub has_password: bool,
    /// Linked provider identities, oldest first.
    pub identities: Vec<LinkedIdentity>,
}

/// One linked provider identity, without its subject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedIdentity {
    /// The provider.
    pub provider: IdentityProvider,
    /// When it was linked (UTC).
    pub linked_at: DateTime,
}

/// Result of linking a provider identity to an existing account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkOutcome {
    /// The identity is now linked.
    Linked,
    /// The identity was already linked to this account; nothing changed.
    AlreadyLinked,
    /// The identity belongs to another account; nothing changed.
    IdentityTaken,
    /// The account already has a different identity for this provider.
    ProviderTaken,
    /// The account is missing or may not sign in.
    AccountUnavailable,
    /// The provider's subject or tenant does not fit the schema.
    InvalidIdentity,
}

/// Result of unlinking a provider identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnlinkOutcome {
    /// The identity was removed.
    Unlinked,
    /// The account has no identity for this provider.
    NotLinked,
    /// It is the account's only way to sign in; nothing changed.
    LastMethod,
    /// The account is missing or may not sign in.
    AccountUnavailable,
}

/// Result of granting or revoking the global instructor role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstructorOutcome {
    /// The role changed and the change was recorded.
    Changed,
    /// The account already was in the requested state; nothing was written.
    Unchanged,
    /// The account is missing or closed.
    AccountUnavailable,
    /// The email address is not verified, so the role cannot be granted.
    Unverified,
    /// The account is an administrator, whose role is never changed here.
    Administrator,
}

/// Display name given to every deleted account.
pub const DELETED_DISPLAY_NAME: &str = "Deleted user";

/// Result of creating a student from a federated identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FederatedSignup {
    /// The account and its identity link were created.
    Created(Uuid),
    /// Another account already uses the canonical email; nothing was written.
    EmailTaken,
    /// The identity was linked concurrently; nothing was written.
    IdentityTaken,
    /// The provider's subject or tenant does not fit the schema.
    InvalidIdentity,
}

/// A provider identity to link to a new account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FederatedIdentity {
    /// The identity provider.
    pub provider: IdentityProvider,
    /// The provider's immutable subject.
    pub subject: String,
    /// Microsoft tenant id; `None` for other providers.
    pub tenant_id: Option<String>,
    /// Whether the provider vouches for the email address.
    pub email_verified: bool,
}

/// Current state of one account, without credential material.
///
/// `Debug` omits the email address and display name, which are personal data.
#[derive(Clone, PartialEq, Eq)]
pub struct UserAccount {
    /// Immutable account id.
    pub id: Uuid,
    /// Email as entered; `None` only for a deleted tombstone.
    pub email: Option<String>,
    /// Name shown to other users.
    pub display_name: String,
    /// Current authorization role.
    pub role: Role,
    /// Current lifecycle state.
    pub status: AccountStatus,
    /// Whether the email address has been verified.
    pub email_verified: bool,
    /// Creation time (UTC).
    pub created_at: DateTime,
    /// Version that new refresh sessions are bound to. Replacing the password
    /// increments it, which ends every session opened before.
    pub session_version: u32,
}

impl UserAccount {
    /// Whether the account may hold a session.
    ///
    /// `UNVERIFIED` and `ACTIVE` accounts may; disabled, pending-deletion and
    /// deleted accounts may not. Unverified accounts are restricted by the
    /// operations that require verification, not at sign-in.
    pub fn can_sign_in(&self) -> bool {
        matches!(
            self.status,
            AccountStatus::Unverified | AccountStatus::Active
        )
    }
}

impl From<user::Model> for UserAccount {
    fn from(model: user::Model) -> Self {
        Self {
            id: model.id,
            email: model.email,
            display_name: model.display_name,
            role: model.role,
            status: model.account_status,
            email_verified: model.email_verified_at.is_some(),
            created_at: model.created_at,
            session_version: model.session_version,
        }
    }
}

impl fmt::Debug for UserAccount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UserAccount")
            .field("id", &self.id)
            .field("role", &self.role)
            .field("status", &self.status)
            .field("email_verified", &self.email_verified)
            .finish_non_exhaustive()
    }
}

/// An account found by email for password sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalLogin {
    /// The account.
    pub account: UserAccount,
    /// Its password hash; `None` for an OAuth-only account.
    pub password_hash: Option<PasswordHash>,
}

/// The identity datastore could not complete the operation.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum IdentityStoreError {
    /// MySQL is unreachable, saturated, timed out or rejected the operation.
    #[error("identity store is unavailable")]
    Unavailable,
}

/// Account persistence used by the authentication and user features.
#[async_trait]
pub trait IdentityStore: Send + Sync {
    /// Atomically creates an `UNVERIFIED` student and its password credential.
    ///
    /// A concurrent or earlier signup with the same canonical email yields
    /// [`SignupOutcome::EmailTaken`]; the unique index decides races.
    async fn create_local_student(
        &self,
        account: NewStudentAccount,
        password_hash: PasswordHash,
    ) -> Result<SignupOutcome, IdentityStoreError>;

    /// Finds the account whose canonical email is `email`, with its password
    /// hash if it has a local credential.
    async fn find_local_login(
        &self,
        email: &EmailAddress,
    ) -> Result<Option<LocalLogin>, IdentityStoreError>;

    /// Reads the current state of the account `id`.
    async fn find_user(&self, id: Uuid) -> Result<Option<UserAccount>, IdentityStoreError>;

    /// Finds the account linked to `(provider, subject)`. Email is never consulted.
    async fn find_by_external_identity(
        &self,
        provider: IdentityProvider,
        subject: &str,
    ) -> Result<Option<UserAccount>, IdentityStoreError>;

    /// Atomically creates a student and links `identity` to it.
    ///
    /// The account is `ACTIVE` with a verification time when the provider vouches
    /// for the email address, `UNVERIFIED` otherwise. It has no password.
    async fn create_federated_student(
        &self,
        account: NewStudentAccount,
        identity: FederatedIdentity,
    ) -> Result<FederatedSignup, IdentityStoreError>;

    /// Sets the display name of an account that may sign in and returns its new
    /// state, or `None` (writing nothing) when it is missing or closed.
    async fn update_display_name(
        &self,
        id: Uuid,
        display_name: String,
    ) -> Result<Option<UserAccount>, IdentityStoreError>;

    /// Lists how a live account can sign in, or `None` when it is missing or
    /// closed.
    async fn sign_in_methods(&self, id: Uuid) -> Result<Option<SignInMethods>, IdentityStoreError>;

    /// Links `identity` to the live account `id` in one transaction holding the
    /// user row lock. Never moves an identity between accounts.
    async fn link_identity(
        &self,
        id: Uuid,
        identity: FederatedIdentity,
    ) -> Result<LinkOutcome, IdentityStoreError>;

    /// Removes the account's identity for `provider`, unless it is the only way
    /// left to sign in. The check and the delete run in one transaction holding
    /// the user row lock, so concurrent unlinks cannot remove the last method.
    async fn unlink_identity(
        &self,
        id: Uuid,
        provider: IdentityProvider,
    ) -> Result<UnlinkOutcome, IdentityStoreError>;

    /// Turns the account into an anonymized tombstone in one transaction.
    ///
    /// The row stays so owned courses and memberships keep a valid reference;
    /// its email columns are cleared (freeing the address), its display name is
    /// replaced, and its password credential and provider identities are deleted.
    /// Repeating the call reports [`DeletionOutcome::AlreadyDeleted`].
    async fn delete_account(&self, id: Uuid) -> Result<DeletionOutcome, IdentityStoreError>;

    /// Moves an `UNVERIFIED` account to `ACTIVE` and records the verification time.
    ///
    /// Returns whether the account changed; an account in any other state is left
    /// untouched.
    async fn mark_email_verified(&self, id: Uuid) -> Result<bool, IdentityStoreError>;

    /// Replaces the password of a live account that has a local credential.
    ///
    /// Updates `password_changed_at` and increments the account's session version,
    /// which outdates every refresh session. An `UNVERIFIED` account also becomes
    /// `ACTIVE`, because the reset link proved control of the address. Returns
    /// `false`, writing nothing, when the account is missing, closed or has no
    /// password credential.
    async fn replace_password(
        &self,
        id: Uuid,
        password_hash: PasswordHash,
    ) -> Result<bool, IdentityStoreError>;

    /// Grants (`true`) or revokes (`false`) the global instructor role of `id` on
    /// behalf of the administrator `actor`.
    ///
    /// The role and its `account_role_changes` record are written in one
    /// transaction holding the user row lock, so every change is recorded once.
    /// Course memberships are never touched.
    async fn set_instructor(
        &self,
        actor: Uuid,
        id: Uuid,
        granted: bool,
    ) -> Result<InstructorOutcome, IdentityStoreError>;
}

/// [`IdentityStore`] backed by the shared MySQL pool.
#[derive(Clone)]
pub struct MySqlIdentityStore {
    database: DatabaseClient,
}

impl MySqlIdentityStore {
    /// Creates a store over the shared pool. Nothing connects until first use.
    pub fn new(database: DatabaseClient) -> Self {
        Self { database }
    }
}

#[async_trait]
impl IdentityStore for MySqlIdentityStore {
    async fn create_local_student(
        &self,
        account: NewStudentAccount,
        password_hash: PasswordHash,
    ) -> Result<SignupOutcome, IdentityStoreError> {
        self.database
            .run(move |db| Box::pin(create_local_student(db, account, password_hash)))
            .await
            .map_err(|error| unavailable("create_local_student", &error))
    }

    async fn find_local_login(
        &self,
        email: &EmailAddress,
    ) -> Result<Option<LocalLogin>, IdentityStoreError> {
        let normalized = email.normalized().to_owned();
        let found = self
            .database
            .run(move |db| {
                Box::pin(
                    user::Entity::find()
                        .filter(user::Column::NormalizedEmail.eq(normalized))
                        .find_also_related(local_credential::Entity)
                        .one(db),
                )
            })
            .await
            .map_err(|error| unavailable("find_local_login", &error))?;
        Ok(found.map(|(user, credential)| LocalLogin {
            account: user.into(),
            password_hash: credential.map(|credential| credential.password_hash),
        }))
    }

    async fn find_user(&self, id: Uuid) -> Result<Option<UserAccount>, IdentityStoreError> {
        self.database
            .run(move |db| Box::pin(user::Entity::find_by_id(id).one(db)))
            .await
            .map(|user| user.map(UserAccount::from))
            .map_err(|error| unavailable("find_user", &error))
    }

    async fn find_by_external_identity(
        &self,
        provider: IdentityProvider,
        subject: &str,
    ) -> Result<Option<UserAccount>, IdentityStoreError> {
        let subject = subject.to_owned();
        let found = self
            .database
            .run(move |db| {
                Box::pin(
                    external_identity::Entity::find()
                        .filter(external_identity::Column::Provider.eq(provider))
                        .filter(external_identity::Column::ProviderSubject.eq(subject))
                        .find_also_related(user::Entity)
                        .one(db),
                )
            })
            .await
            .map_err(|error| unavailable("find_by_external_identity", &error))?;
        Ok(found.and_then(|(_, user)| user).map(UserAccount::from))
    }

    async fn create_federated_student(
        &self,
        account: NewStudentAccount,
        identity: FederatedIdentity,
    ) -> Result<FederatedSignup, IdentityStoreError> {
        self.database
            .run(move |db| Box::pin(create_federated_student(db, account, identity)))
            .await
            .map_err(|error| unavailable("create_federated_student", &error))
    }

    async fn update_display_name(
        &self,
        id: Uuid,
        display_name: String,
    ) -> Result<Option<UserAccount>, IdentityStoreError> {
        self.database
            .run(move |db| {
                Box::pin(async move {
                    // Conditional on a live state, so a closed account is never edited.
                    // The row is then re-read: MySQL reports an unchanged value as
                    // zero affected rows, which says nothing about the account.
                    user::Entity::update_many()
                        .col_expr(user::Column::DisplayName, Expr::value(display_name))
                        .filter(user::Column::Id.eq(id))
                        .filter(
                            user::Column::AccountStatus
                                .is_in([AccountStatus::Unverified, AccountStatus::Active]),
                        )
                        .exec(db)
                        .await?;
                    user::Entity::find_by_id(id).one(db).await
                })
            })
            .await
            .map(|user| user.map(UserAccount::from).filter(UserAccount::can_sign_in))
            .map_err(|error| unavailable("update_display_name", &error))
    }

    async fn sign_in_methods(&self, id: Uuid) -> Result<Option<SignInMethods>, IdentityStoreError> {
        self.database
            .run(move |db| {
                Box::pin(async move {
                    let Some(account) = user::Entity::find_by_id(id).one(db).await? else {
                        return Ok(None);
                    };
                    if !UserAccount::from(account).can_sign_in() {
                        return Ok(None);
                    }
                    let has_password = local_credential::Entity::find_by_id(id)
                        .one(db)
                        .await?
                        .is_some();
                    let identities = external_identity::Entity::find()
                        .filter(external_identity::Column::UserId.eq(id))
                        .order_by_asc(external_identity::Column::LinkedAt)
                        .all(db)
                        .await?
                        .into_iter()
                        .map(|identity| LinkedIdentity {
                            provider: identity.provider,
                            linked_at: identity.linked_at,
                        })
                        .collect();
                    Ok(Some(SignInMethods {
                        has_password,
                        identities,
                    }))
                })
            })
            .await
            .map_err(|error| unavailable("sign_in_methods", &error))
    }

    async fn link_identity(
        &self,
        id: Uuid,
        identity: FederatedIdentity,
    ) -> Result<LinkOutcome, IdentityStoreError> {
        self.database
            .run(move |db| Box::pin(link_identity(db, id, identity)))
            .await
            .map_err(|error| unavailable("link_identity", &error))
    }

    async fn unlink_identity(
        &self,
        id: Uuid,
        provider: IdentityProvider,
    ) -> Result<UnlinkOutcome, IdentityStoreError> {
        self.database
            .run(move |db| Box::pin(unlink_identity(db, id, provider)))
            .await
            .map_err(|error| unavailable("unlink_identity", &error))
    }

    async fn delete_account(&self, id: Uuid) -> Result<DeletionOutcome, IdentityStoreError> {
        self.database
            .run(move |db| Box::pin(delete_account(db, id)))
            .await
            .map_err(|error| unavailable("delete_account", &error))
    }

    async fn mark_email_verified(&self, id: Uuid) -> Result<bool, IdentityStoreError> {
        self.database
            .run(move |db| {
                Box::pin(async move {
                    verify_unverified(db, id)
                        .await
                        .map(|result| result.rows_affected > 0)
                })
            })
            .await
            .map_err(|error| unavailable("mark_email_verified", &error))
    }

    async fn replace_password(
        &self,
        id: Uuid,
        password_hash: PasswordHash,
    ) -> Result<bool, IdentityStoreError> {
        self.database
            .run(move |db| Box::pin(replace_password(db, id, password_hash)))
            .await
            .map_err(|error| unavailable("replace_password", &error))
    }

    async fn set_instructor(
        &self,
        actor: Uuid,
        id: Uuid,
        granted: bool,
    ) -> Result<InstructorOutcome, IdentityStoreError> {
        self.database
            .run(move |db| Box::pin(set_instructor(db, actor, id, granted)))
            .await
            .map_err(|error| unavailable("set_instructor", &error))
    }
}

/// Changes the instructor role and records it. See [`IdentityStore::set_instructor`].
///
/// # Errors
///
/// Returns the `DbErr` of any failed statement; the transaction then rolls back
/// on drop and nothing changes.
pub(crate) async fn set_instructor<C>(
    db: &C,
    actor: Uuid,
    id: Uuid,
    granted: bool,
) -> Result<InstructorOutcome, DbErr>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let account = user::Entity::find_by_id(id)
        .lock_exclusive()
        .one(&txn)
        .await?
        .map(UserAccount::from)
        .filter(UserAccount::can_sign_in);
    let refused = match &account {
        None => Some(InstructorOutcome::AccountUnavailable),
        Some(account) => match (account.role, granted) {
            (Role::Admin, _) => Some(InstructorOutcome::Administrator),
            (Role::Instructor, true) | (Role::Student, false) => Some(InstructorOutcome::Unchanged),
            (Role::Student, true) if !account.email_verified => Some(InstructorOutcome::Unverified),
            (Role::Student, true) | (Role::Instructor, false) => None,
        },
    };
    if let Some(outcome) = refused {
        txn.rollback().await?;
        return Ok(outcome);
    }
    let (old_role, new_role) = if granted {
        (Role::Student, Role::Instructor)
    } else {
        (Role::Instructor, Role::Student)
    };
    user::Entity::update_many()
        .col_expr(user::Column::Role, Expr::value(new_role.into_value()))
        .filter(user::Column::Id.eq(id))
        .exec(&txn)
        .await?;
    account_role_change::Entity::insert(account_role_change::ActiveModel {
        id: ActiveValue::Set(Uuid::now_v7()),
        user_id: ActiveValue::Set(id),
        actor_user_id: ActiveValue::Set(actor),
        old_role: ActiveValue::Set(old_role),
        new_role: ActiveValue::Set(new_role),
        ..Default::default()
    })
    .exec_without_returning(&txn)
    .await?;
    txn.commit().await?;
    Ok(InstructorOutcome::Changed)
}

/// Locks the user row and returns whether the account may sign in.
async fn lock_live_account<C>(txn: &C, id: Uuid) -> Result<bool, DbErr>
where
    C: sea_orm::ConnectionTrait,
{
    Ok(user::Entity::find_by_id(id)
        .lock_exclusive()
        .one(txn)
        .await?
        .is_some_and(|account| UserAccount::from(account).can_sign_in()))
}

/// Links an identity to a live account. See [`IdentityStore::link_identity`].
///
/// # Errors
///
/// Returns the `DbErr` of any failed statement other than a duplicate identity,
/// after rolling back.
pub(crate) async fn link_identity<C>(
    db: &C,
    id: Uuid,
    identity: FederatedIdentity,
) -> Result<LinkOutcome, DbErr>
where
    C: TransactionTrait,
{
    let Ok(link) = NewExternalIdentity::new(
        id,
        identity.provider,
        identity.subject.clone(),
        identity.tenant_id,
    ) else {
        return Ok(LinkOutcome::InvalidIdentity);
    };
    let txn = db.begin().await?;
    if !lock_live_account(&txn, id).await? {
        txn.rollback().await?;
        return Ok(LinkOutcome::AccountUnavailable);
    }
    let existing = external_identity::Entity::find()
        .filter(external_identity::Column::Provider.eq(identity.provider))
        .filter(external_identity::Column::ProviderSubject.eq(identity.subject))
        .one(&txn)
        .await?;
    if let Some(existing) = existing {
        txn.rollback().await?;
        return Ok(if existing.user_id == id {
            LinkOutcome::AlreadyLinked
        } else {
            LinkOutcome::IdentityTaken
        });
    }
    let has_provider = external_identity::Entity::find()
        .filter(external_identity::Column::UserId.eq(id))
        .filter(external_identity::Column::Provider.eq(identity.provider))
        .one(&txn)
        .await?
        .is_some();
    if has_provider {
        txn.rollback().await?;
        return Ok(LinkOutcome::ProviderTaken);
    }
    if let Err(error) = external_identity::Entity::insert(link.into_active_model())
        .exec_without_returning(&txn)
        .await
    {
        txn.rollback().await?;
        // A concurrent link of the same identity to another account.
        return match error.sql_err() {
            Some(SqlErr::UniqueConstraintViolation(_)) => Ok(LinkOutcome::IdentityTaken),
            _ => Err(error),
        };
    }
    txn.commit().await?;
    Ok(LinkOutcome::Linked)
}

/// Unlinks a provider identity unless it is the last sign-in method. See
/// [`IdentityStore::unlink_identity`].
///
/// # Errors
///
/// Returns the `DbErr` of any failed statement, after rolling back.
pub(crate) async fn unlink_identity<C>(
    db: &C,
    id: Uuid,
    provider: IdentityProvider,
) -> Result<UnlinkOutcome, DbErr>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    if !lock_live_account(&txn, id).await? {
        txn.rollback().await?;
        return Ok(UnlinkOutcome::AccountUnavailable);
    }
    let identities = external_identity::Entity::find()
        .filter(external_identity::Column::UserId.eq(id))
        .all(&txn)
        .await?;
    let Some(target) = identities
        .iter()
        .find(|identity| identity.provider == provider)
    else {
        txn.rollback().await?;
        return Ok(UnlinkOutcome::NotLinked);
    };
    let has_password = local_credential::Entity::find_by_id(id)
        .one(&txn)
        .await?
        .is_some();
    if !has_password && identities.len() == 1 {
        txn.rollback().await?;
        return Ok(UnlinkOutcome::LastMethod);
    }
    external_identity::Entity::delete_by_id(target.id)
        .exec(&txn)
        .await?;
    txn.commit().await?;
    Ok(UnlinkOutcome::Unlinked)
}

/// Tombstones an account in one transaction, locking its row first.
///
/// # Errors
///
/// Returns the `DbErr` of any failed statement; the transaction then rolls back
/// on drop and nothing changes.
pub(crate) async fn delete_account<C>(db: &C, id: Uuid) -> Result<DeletionOutcome, DbErr>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let Some(account) = user::Entity::find_by_id(id)
        .lock_exclusive()
        .one(&txn)
        .await?
    else {
        txn.rollback().await?;
        return Ok(DeletionOutcome::NotFound);
    };
    if account.account_status == AccountStatus::Deleted {
        txn.rollback().await?;
        return Ok(DeletionOutcome::AlreadyDeleted);
    }
    user::Entity::update_many()
        .col_expr(
            user::Column::AccountStatus,
            Expr::value(AccountStatus::Deleted.into_value()),
        )
        .col_expr(user::Column::Email, Expr::value(Option::<String>::None))
        .col_expr(
            user::Column::NormalizedEmail,
            Expr::value(Option::<String>::None),
        )
        .col_expr(user::Column::DisplayName, Expr::value(DELETED_DISPLAY_NAME))
        .col_expr(
            user::Column::DeletionRequestedAt,
            Expr::cust("COALESCE(`deletion_requested_at`, CURRENT_TIMESTAMP(6))"),
        )
        .col_expr(user::Column::DeletedAt, Expr::cust("CURRENT_TIMESTAMP(6)"))
        .filter(user::Column::Id.eq(id))
        .exec(&txn)
        .await?;
    local_credential::Entity::delete_many()
        .filter(local_credential::Column::UserId.eq(id))
        .exec(&txn)
        .await?;
    external_identity::Entity::delete_many()
        .filter(external_identity::Column::UserId.eq(id))
        .exec(&txn)
        .await?;
    txn.commit().await?;
    Ok(DeletionOutcome::Deleted)
}

/// Inserts a federated student and its identity link in one transaction.
///
/// # Errors
///
/// Returns the `DbErr` for any failure other than a duplicate email or
/// identity, after rolling back.
pub(crate) async fn create_federated_student<C>(
    db: &C,
    account: NewStudentAccount,
    identity: FederatedIdentity,
) -> Result<FederatedSignup, DbErr>
where
    C: TransactionTrait,
{
    let user = account.into_active_model();
    let ActiveValue::Set(user_id) = user.id else {
        return Err(DbErr::Custom(
            "signup insert has no generated id".to_owned(),
        ));
    };
    let Ok(link) = NewExternalIdentity::new(
        user_id,
        identity.provider,
        identity.subject,
        identity.tenant_id,
    ) else {
        return Ok(FederatedSignup::InvalidIdentity);
    };
    let txn = db.begin().await?;
    if let Err(error) = user::Entity::insert(user)
        .exec_without_returning(&txn)
        .await
    {
        txn.rollback().await?;
        return match error.sql_err() {
            Some(SqlErr::UniqueConstraintViolation(_)) => Ok(FederatedSignup::EmailTaken),
            _ => Err(error),
        };
    }
    if let Err(error) = external_identity::Entity::insert(link.into_active_model())
        .exec_without_returning(&txn)
        .await
    {
        txn.rollback().await?;
        // The user is new, so only `(provider, provider_subject)` can collide.
        return match error.sql_err() {
            Some(SqlErr::UniqueConstraintViolation(_)) => Ok(FederatedSignup::IdentityTaken),
            _ => Err(error),
        };
    }
    if identity.email_verified {
        verify_unverified(&txn, user_id).await?;
    }
    txn.commit().await?;
    Ok(FederatedSignup::Created(user_id))
}

/// `UPDATE users SET ACTIVE, email_verified_at = now WHERE id = ? AND UNVERIFIED`.
async fn verify_unverified<C>(db: &C, id: Uuid) -> Result<sea_orm::UpdateResult, DbErr>
where
    C: sea_orm::ConnectionTrait,
{
    user::Entity::update_many()
        .col_expr(
            user::Column::AccountStatus,
            Expr::value(AccountStatus::Active.into_value()),
        )
        .col_expr(
            user::Column::EmailVerifiedAt,
            Expr::cust("CURRENT_TIMESTAMP(6)"),
        )
        .filter(user::Column::Id.eq(id))
        .filter(user::Column::AccountStatus.eq(AccountStatus::Unverified))
        .exec(db)
        .await
}

/// Replaces a live account's password hash and increments its session version in
/// one transaction, locking the user row so a concurrent status change cannot
/// interleave.
///
/// # Errors
///
/// Returns the `DbErr` of any failed statement, after rolling back.
pub(crate) async fn replace_password<C>(
    db: &C,
    id: Uuid,
    password_hash: PasswordHash,
) -> Result<bool, DbErr>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let account = user::Entity::find_by_id(id)
        .lock_exclusive()
        .one(&txn)
        .await?;
    let Some(account) = account.filter(|account| {
        matches!(
            account.account_status,
            AccountStatus::Unverified | AccountStatus::Active
        )
    }) else {
        txn.rollback().await?;
        return Ok(false);
    };
    let updated = local_credential::Entity::update_many()
        .col_expr(
            local_credential::Column::PasswordHash,
            Expr::value(password_hash.expose().to_owned()),
        )
        .col_expr(
            local_credential::Column::PasswordChangedAt,
            Expr::cust("CURRENT_TIMESTAMP(6)"),
        )
        .filter(local_credential::Column::UserId.eq(id))
        .exec(&txn)
        .await?;
    if updated.rows_affected == 0 {
        txn.rollback().await?;
        return Ok(false);
    }
    // Committed with the new hash, so a sign-in reads either both old values or
    // both new ones.
    user::Entity::update_many()
        .col_expr(
            user::Column::SessionVersion,
            Expr::col(user::Column::SessionVersion).add(1),
        )
        .filter(user::Column::Id.eq(id))
        .exec(&txn)
        .await?;
    if account.account_status == AccountStatus::Unverified {
        verify_unverified(&txn, id).await?;
    }
    txn.commit().await?;
    Ok(true)
}

/// Logs a sanitized datastore failure and maps it to the store error.
fn unavailable(operation: &'static str, error: &DatabaseError) -> IdentityStoreError {
    let kind = match error {
        DatabaseError::PoolExhausted => "pool_exhausted",
        DatabaseError::Unavailable => "unavailable",
        DatabaseError::QueryTimedOut => "timeout",
        DatabaseError::OperationFailed(_) => "operation_failed",
    };
    tracing::warn!(operation, error = kind, "identity store operation failed");
    IdentityStoreError::Unavailable
}

/// Inserts the user and credential in one transaction.
///
/// # Errors
///
/// Returns the `DbErr` for any failure other than a duplicate canonical email,
/// after rolling back.
pub(crate) async fn create_local_student<C>(
    db: &C,
    account: NewStudentAccount,
    password_hash: PasswordHash,
) -> Result<SignupOutcome, DbErr>
where
    C: TransactionTrait,
{
    let user = account.into_active_model();
    let ActiveValue::Set(user_id) = user.id else {
        return Err(DbErr::Custom(
            "signup insert has no generated id".to_owned(),
        ));
    };
    let txn = db.begin().await?;
    if let Err(error) = user::Entity::insert(user)
        .exec_without_returning(&txn)
        .await
    {
        txn.rollback().await?;
        // The primary key is a fresh UUIDv7, so the only unique index that can
        // reject this insert is `uq_users_normalized_email`.
        return match error.sql_err() {
            Some(SqlErr::UniqueConstraintViolation(_)) => Ok(SignupOutcome::EmailTaken),
            _ => Err(error),
        };
    }
    let credential = NewLocalCredential::new(user_id, password_hash).into_active_model();
    if let Err(error) = local_credential::Entity::insert(credential)
        .exec_without_returning(&txn)
        .await
    {
        txn.rollback().await?;
        return Err(error);
    }
    txn.commit().await?;
    Ok(SignupOutcome::Created(user_id))
}

#[cfg(test)]
mod tests {
    mod integration {
        use std::{env, sync::Arc, time::Duration};

        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

        use super::super::*;
        use crate::{
            config::{DatabaseSettings, DatabaseTlsMode},
            features::auth::identity::{AccountStatus, EmailAddress, Role},
        };

        const HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNo";

        async fn client() -> DatabaseClient {
            DatabaseClient::initialize(&DatabaseSettings {
                url: env::var("DATABASE_URL").expect("integration DATABASE_URL should be set"),
                min_connections: 0,
                max_connections: 16,
                connect_timeout: Duration::from_secs(2),
                acquire_timeout: Duration::from_secs(5),
                query_timeout: Duration::from_secs(15),
                tls_mode: DatabaseTlsMode::Disabled,
                tls_ca_path: None,
            })
            .await
            .expect("integration database client should initialize")
        }

        fn unique_email() -> EmailAddress {
            EmailAddress::parse(&format!("Signup-{}@Example.com", Uuid::now_v7().simple()))
                .expect("generated email is valid")
        }

        fn hash() -> PasswordHash {
            PasswordHash::new(HASH.to_owned()).expect("fixture hash is valid")
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn creates_an_unverified_student_with_only_a_hashed_credential() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let email = unique_email();

            let outcome = store
                .create_local_student(NewStudentAccount::new(&email, "Ada".to_owned()), hash())
                .await
                .expect("signup should succeed");
            let SignupOutcome::Created(user_id) = outcome else {
                panic!("expected a new account, got {outcome:?}");
            };

            let (user, credential) = client
                .run(move |db| {
                    Box::pin(async move {
                        let user = user::Entity::find_by_id(user_id).one(db).await?;
                        let credential = local_credential::Entity::find_by_id(user_id)
                            .one(db)
                            .await?;
                        Ok((user, credential))
                    })
                })
                .await
                .expect("reads should succeed");
            let user = user.expect("user row exists");
            assert_eq!(user.role, Role::Student);
            assert_eq!(user.account_status, AccountStatus::Unverified);
            assert_eq!(user.email.as_deref(), Some(email.as_str()));
            assert_eq!(user.normalized_email.as_deref(), Some(email.normalized()));
            assert!(user.email_verified_at.is_none());
            let credential = credential.expect("credential row exists");
            assert_eq!(credential.password_hash.expose(), HASH);
        }

        /// Creates an account, verified unless stated otherwise.
        async fn new_account(store: &MySqlIdentityStore, verified: bool) -> Uuid {
            let account = NewStudentAccount::new(&unique_email(), "Role".to_owned());
            let SignupOutcome::Created(id) =
                store.create_local_student(account, hash()).await.unwrap()
            else {
                panic!("signup should create an account");
            };
            if verified {
                assert!(store.mark_email_verified(id).await.unwrap());
            }
            id
        }

        /// The recorded role changes of `user_id`, oldest first.
        async fn role_changes(client: &DatabaseClient, user_id: Uuid) -> Vec<(Uuid, Role, Role)> {
            client
                .run(move |db| {
                    Box::pin(
                        account_role_change::Entity::find()
                            .filter(account_role_change::Column::UserId.eq(user_id))
                            .order_by_asc(account_role_change::Column::CreatedAt)
                            .order_by_asc(account_role_change::Column::Id)
                            .all(db),
                    )
                })
                .await
                .unwrap()
                .into_iter()
                .map(|change| (change.actor_user_id, change.old_role, change.new_role))
                .collect()
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn instructor_changes_are_recorded_once_and_refused_for_ineligible_accounts() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let actor = new_account(&store, true).await;
            let target = new_account(&store, true).await;

            for (granted, outcome) in [
                (false, InstructorOutcome::Unchanged),
                (true, InstructorOutcome::Changed),
                (true, InstructorOutcome::Unchanged),
            ] {
                let actual = store.set_instructor(actor, target, granted).await.unwrap();
                assert_eq!(actual, outcome);
            }
            let account = store.find_user(target).await.unwrap().unwrap();
            assert_eq!(account.role, Role::Instructor);
            assert_eq!(
                store.set_instructor(actor, target, false).await.unwrap(),
                InstructorOutcome::Changed
            );
            assert_eq!(
                role_changes(&client, target).await,
                [
                    (actor, Role::Student, Role::Instructor),
                    (actor, Role::Instructor, Role::Student)
                ]
            );

            let unverified = new_account(&store, false).await;
            let admin = new_account(&store, true).await;
            client
                .run(move |db| {
                    Box::pin(
                        user::Entity::update_many()
                            .col_expr(user::Column::Role, Expr::value(Role::Admin.into_value()))
                            .filter(user::Column::Id.eq(admin))
                            .exec(db),
                    )
                })
                .await
                .unwrap();
            let deleted = new_account(&store, true).await;
            store.delete_account(deleted).await.unwrap();
            for (id, granted, outcome) in [
                (unverified, true, InstructorOutcome::Unverified),
                (admin, true, InstructorOutcome::Administrator),
                (admin, false, InstructorOutcome::Administrator),
                (deleted, true, InstructorOutcome::AccountUnavailable),
                (Uuid::now_v7(), true, InstructorOutcome::AccountUnavailable),
            ] {
                let actual = store.set_instructor(actor, id, granted).await.unwrap();
                assert_eq!(actual, outcome);
                assert!(role_changes(&client, id).await.is_empty());
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn concurrent_instructor_grants_record_one_change() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let actor = new_account(&store, true).await;
            let target = new_account(&store, true).await;

            let grants: Vec<_> = (0..8)
                .map(|_| {
                    let store = store.clone();
                    tokio::spawn(async move { store.set_instructor(actor, target, true).await })
                })
                .collect();
            let mut changed = 0;
            for grant in grants {
                if grant.await.unwrap().unwrap() == InstructorOutcome::Changed {
                    changed += 1;
                }
            }
            assert_eq!(changed, 1);
            assert_eq!(role_changes(&client, target).await.len(), 1);
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn duplicate_canonical_email_is_reported_and_writes_nothing() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let email = unique_email();
            let upper = EmailAddress::parse(&email.as_str().to_uppercase()).unwrap();

            let first = store
                .create_local_student(NewStudentAccount::new(&email, "First".to_owned()), hash())
                .await
                .unwrap();
            assert!(matches!(first, SignupOutcome::Created(_)));
            let second = store
                .create_local_student(NewStudentAccount::new(&upper, "Second".to_owned()), hash())
                .await
                .unwrap();
            assert_eq!(second, SignupOutcome::EmailTaken);

            let normalized = email.normalized().to_owned();
            let rows = client
                .run(move |db| {
                    Box::pin(
                        user::Entity::find()
                            .filter(user::Column::NormalizedEmail.eq(normalized))
                            .all(db),
                    )
                })
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].display_name, "First");
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn finds_local_logins_case_insensitively_and_users_by_id() {
            let store = MySqlIdentityStore::new(client().await);
            let email = unique_email();
            let SignupOutcome::Created(user_id) = store
                .create_local_student(NewStudentAccount::new(&email, "Grace".to_owned()), hash())
                .await
                .unwrap()
            else {
                panic!("signup should create an account");
            };

            let lookup = EmailAddress::parse(&email.as_str().to_lowercase()).unwrap();
            let login = store
                .find_local_login(&lookup)
                .await
                .unwrap()
                .expect("account should be found by canonical email");
            assert_eq!(login.account.id, user_id);
            assert_eq!(login.account.role, Role::Student);
            assert_eq!(login.account.status, AccountStatus::Unverified);
            assert!(!login.account.email_verified);
            assert!(login.account.can_sign_in());
            assert_eq!(
                login.password_hash.expect("local credential").expose(),
                HASH
            );

            let account = store
                .find_user(user_id)
                .await
                .unwrap()
                .expect("user exists");
            assert_eq!(account, login.account);
            assert_eq!(account.display_name, "Grace");

            assert!(
                store
                    .find_local_login(&unique_email())
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(store.find_user(Uuid::now_v7()).await.unwrap().is_none());
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn oauth_only_accounts_have_no_password_hash() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let email = unique_email();
            let user = NewStudentAccount::new(&email, "OAuth".to_owned()).into_active_model();
            client
                .run(move |db| Box::pin(user::Entity::insert(user).exec_without_returning(db)))
                .await
                .unwrap();

            let login = store
                .find_local_login(&email)
                .await
                .unwrap()
                .expect("found");
            assert!(login.password_hash.is_none());
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn concurrent_signups_for_one_email_have_exactly_one_winner() {
            let store = Arc::new(MySqlIdentityStore::new(client().await));
            let email = unique_email();

            let attempts = (0..8).map(|n| {
                let store = Arc::clone(&store);
                let account = NewStudentAccount::new(&email, format!("Racer {n}"));
                tokio::spawn(async move { store.create_local_student(account, hash()).await })
            });
            let mut created = 0;
            let mut taken = 0;
            for attempt in attempts {
                match attempt.await.unwrap().expect("no infrastructure failure") {
                    SignupOutcome::Created(_) => created += 1,
                    SignupOutcome::EmailTaken => taken += 1,
                }
            }
            assert_eq!((created, taken), (1, 7));
        }

        /// A second valid Argon2id PHC string, distinct from [`HASH`].
        const OTHER_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$b3RoZXJzYWx0$bmV3aGFzaG5ld2hhc2g";

        async fn create(store: &MySqlIdentityStore) -> Uuid {
            let email = unique_email();
            match store
                .create_local_student(NewStudentAccount::new(&email, "Ada".to_owned()), hash())
                .await
                .expect("signup should succeed")
            {
                SignupOutcome::Created(id) => id,
                other => panic!("expected a new account, got {other:?}"),
            }
        }

        async fn credential(client: &DatabaseClient, id: Uuid) -> local_credential::Model {
            client
                .run(move |db| Box::pin(local_credential::Entity::find_by_id(id).one(db)))
                .await
                .expect("query should succeed")
                .expect("credential exists")
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn verification_activates_an_unverified_account_once() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let id = create(&store).await;

            assert!(store.mark_email_verified(id).await.unwrap());
            let account = store.find_user(id).await.unwrap().unwrap();
            assert_eq!(account.status, AccountStatus::Active);
            assert!(account.email_verified);
            assert!(
                !store.mark_email_verified(id).await.unwrap(),
                "an active account is left untouched"
            );
            assert!(!store.mark_email_verified(Uuid::now_v7()).await.unwrap());
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn password_replacement_updates_the_hash_and_verifies_the_address() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let id = create(&store).await;
            let before = credential(&client, id).await;
            let opened = store.find_user(id).await.unwrap().unwrap();
            assert_eq!(opened.session_version, 0);

            let replacement = PasswordHash::new(OTHER_HASH.to_owned()).unwrap();
            assert!(store.replace_password(id, replacement).await.unwrap());

            let after = credential(&client, id).await;
            assert_eq!(after.password_hash.expose(), OTHER_HASH);
            assert!(after.password_changed_at > before.password_changed_at);
            let account = store.find_user(id).await.unwrap().unwrap();
            assert_eq!(account.status, AccountStatus::Active);
            assert_eq!(account.session_version, 1, "older sessions are outdated");

            assert!(
                !store
                    .replace_password(Uuid::now_v7(), hash())
                    .await
                    .unwrap(),
                "an unknown account has nothing to replace"
            );
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn password_replacement_refuses_closed_accounts() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let id = create(&store).await;
            client
                .run(move |db| {
                    Box::pin(async move {
                        user::Entity::update_many()
                            .col_expr(
                                user::Column::AccountStatus,
                                Expr::value(AccountStatus::Disabled.into_value()),
                            )
                            .filter(user::Column::Id.eq(id))
                            .exec(db)
                            .await
                    })
                })
                .await
                .unwrap();

            let replacement = PasswordHash::new(OTHER_HASH.to_owned()).unwrap();
            assert!(!store.replace_password(id, replacement).await.unwrap());
            assert_eq!(credential(&client, id).await.password_hash.expose(), HASH);
        }

        fn google(subject: &str, email_verified: bool) -> FederatedIdentity {
            FederatedIdentity {
                provider: IdentityProvider::Google,
                subject: subject.to_owned(),
                tenant_id: None,
                email_verified,
            }
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn federated_students_are_created_linked_and_found_by_subject_only() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let email = unique_email();
            let subject = format!("sub-{}", Uuid::now_v7().simple());

            let created = store
                .create_federated_student(
                    NewStudentAccount::new(&email, "Ada".to_owned()),
                    google(&subject, true),
                )
                .await
                .unwrap();
            let FederatedSignup::Created(user_id) = created else {
                panic!("expected a new account, got {created:?}");
            };
            let account = store
                .find_by_external_identity(IdentityProvider::Google, &subject)
                .await
                .unwrap()
                .expect("the identity is linked");
            assert_eq!(account.id, user_id);
            assert_eq!(account.role, Role::Student);
            assert_eq!(account.status, AccountStatus::Active);
            let login = store.find_local_login(&email).await.unwrap().unwrap();
            assert!(login.password_hash.is_none(), "no password credential");

            assert_eq!(
                store
                    .find_by_external_identity(IdentityProvider::Microsoft, &subject)
                    .await
                    .unwrap(),
                None,
                "the provider is part of the key"
            );
            assert_eq!(
                store
                    .find_by_external_identity(IdentityProvider::Google, &subject.to_uppercase())
                    .await
                    .unwrap(),
                None,
                "subjects are case-sensitive"
            );
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn federated_signups_never_merge_or_duplicate() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let email = unique_email();
            store
                .create_local_student(NewStudentAccount::new(&email, "Ada".to_owned()), hash())
                .await
                .unwrap();
            let subject = format!("sub-{}", Uuid::now_v7().simple());
            assert_eq!(
                store
                    .create_federated_student(
                        NewStudentAccount::new(&email, "Ada".to_owned()),
                        google(&subject, true),
                    )
                    .await
                    .unwrap(),
                FederatedSignup::EmailTaken
            );
            assert_eq!(
                store
                    .find_by_external_identity(IdentityProvider::Google, &subject)
                    .await
                    .unwrap(),
                None,
                "a refused signup links nothing"
            );

            let first = store
                .create_federated_student(
                    NewStudentAccount::new(&unique_email(), "Bo".to_owned()),
                    google(&subject, false),
                )
                .await
                .unwrap();
            assert!(matches!(first, FederatedSignup::Created(_)));
            assert_eq!(
                store
                    .create_federated_student(
                        NewStudentAccount::new(&unique_email(), "Cy".to_owned()),
                        google(&subject, false),
                    )
                    .await
                    .unwrap(),
                FederatedSignup::IdentityTaken
            );
            assert_eq!(
                store
                    .create_federated_student(
                        NewStudentAccount::new(&unique_email(), "Di".to_owned()),
                        google("", false),
                    )
                    .await
                    .unwrap(),
                FederatedSignup::InvalidIdentity
            );
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn microsoft_identities_keep_their_tenant() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let subject = format!("ms-{}", Uuid::now_v7().simple());
            let tenant = "72f988bf-86f1-41af-91ab-2d7cd011db47";
            let created = store
                .create_federated_student(
                    NewStudentAccount::new(&unique_email(), "Ada".to_owned()),
                    FederatedIdentity {
                        provider: IdentityProvider::Microsoft,
                        subject: subject.clone(),
                        tenant_id: Some(tenant.to_owned()),
                        email_verified: false,
                    },
                )
                .await
                .unwrap();
            let FederatedSignup::Created(user_id) = created else {
                panic!("expected a new account, got {created:?}");
            };
            let link = client
                .run(move |db| {
                    Box::pin(
                        external_identity::Entity::find()
                            .filter(external_identity::Column::UserId.eq(user_id))
                            .one(db),
                    )
                })
                .await
                .unwrap()
                .expect("the identity is linked");
            assert_eq!(link.provider, IdentityProvider::Microsoft);
            assert_eq!(link.tenant_id.as_deref(), Some(tenant));
            let account = store.find_user(user_id).await.unwrap().unwrap();
            assert_eq!(account.status, AccountStatus::Unverified);

            assert_eq!(
                store
                    .create_federated_student(
                        NewStudentAccount::new(&unique_email(), "Bo".to_owned()),
                        FederatedIdentity {
                            provider: IdentityProvider::Google,
                            subject: format!("g-{}", Uuid::now_v7().simple()),
                            tenant_id: Some(tenant.to_owned()),
                            email_verified: true,
                        },
                    )
                    .await
                    .unwrap(),
                FederatedSignup::InvalidIdentity,
                "only Microsoft identities carry a tenant"
            );
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn display_names_change_only_on_live_accounts() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let id = create(&store).await;

            let updated = store
                .update_display_name(id, "Ada L.".to_owned())
                .await
                .unwrap()
                .expect("a live account is updated");
            assert_eq!(updated.display_name, "Ada L.");
            let same = store
                .update_display_name(id, "Ada L.".to_owned())
                .await
                .unwrap();
            assert!(same.is_some(), "an unchanged value is still a success");

            client
                .run(move |db| {
                    Box::pin(async move {
                        user::Entity::update_many()
                            .col_expr(
                                user::Column::AccountStatus,
                                Expr::value(AccountStatus::Disabled.into_value()),
                            )
                            .filter(user::Column::Id.eq(id))
                            .exec(db)
                            .await
                    })
                })
                .await
                .unwrap();
            assert!(
                store
                    .update_display_name(id, "Changed".to_owned())
                    .await
                    .unwrap()
                    .is_none()
            );
            let row = client
                .run(move |db| Box::pin(user::Entity::find_by_id(id).one(db)))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.display_name, "Ada L.", "a closed account is not edited");
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn deletion_tombstones_the_account_and_keeps_its_course_history() {
            use crate::features::courses::{NewCourse, store::create_course};

            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let email = unique_email();
            let SignupOutcome::Created(id) = store
                .create_local_student(NewStudentAccount::new(&email, "Ada".to_owned()), hash())
                .await
                .unwrap()
            else {
                panic!("expected a new account");
            };
            let subject = format!("sub-{}", Uuid::now_v7().simple());
            client
                .run(move |db| {
                    Box::pin(async move {
                        let link =
                            NewExternalIdentity::new(id, IdentityProvider::Google, subject, None)
                                .unwrap();
                        external_identity::Entity::insert(link.into_active_model())
                            .exec_without_returning(db)
                            .await
                    })
                })
                .await
                .unwrap();
            let course = client
                .run(move |db| {
                    Box::pin(async move {
                        let new = NewCourse::new(id, "History", None, None, String::new())
                            .expect("valid course");
                        Ok(create_course(db, new).await?.expect("course created"))
                    })
                })
                .await
                .unwrap();

            assert_eq!(
                store.delete_account(id).await.unwrap(),
                DeletionOutcome::Deleted
            );
            let row = client
                .run(move |db| Box::pin(user::Entity::find_by_id(id).one(db)))
                .await
                .unwrap()
                .expect("the tombstone row stays");
            assert_eq!(row.account_status, AccountStatus::Deleted);
            assert_eq!(row.email, None);
            assert_eq!(row.normalized_email, None);
            assert_eq!(row.display_name, DELETED_DISPLAY_NAME);
            assert!(row.deleted_at.is_some() && row.deletion_requested_at.is_some());
            let (credentials, links, owned) = client
                .run(move |db| {
                    Box::pin(async move {
                        let credentials = local_credential::Entity::find_by_id(id).one(db).await?;
                        let links = external_identity::Entity::find()
                            .filter(external_identity::Column::UserId.eq(id))
                            .all(db)
                            .await?;
                        let owned = crate::features::courses::entities::course::Entity::find_by_id(
                            course.id,
                        )
                        .one(db)
                        .await?;
                        Ok((credentials, links, owned))
                    })
                })
                .await
                .unwrap();
            assert!(credentials.is_none(), "the password credential is deleted");
            assert!(links.is_empty(), "provider identities are deleted");
            assert_eq!(
                owned.expect("the course is kept").owner_user_id,
                id,
                "it still points at the tombstone"
            );

            assert_eq!(
                store.delete_account(id).await.unwrap(),
                DeletionOutcome::AlreadyDeleted
            );
            assert!(store.find_local_login(&email).await.unwrap().is_none());
            assert!(
                matches!(
                    store
                        .create_local_student(
                            NewStudentAccount::new(&email, "New".to_owned()),
                            hash()
                        )
                        .await
                        .unwrap(),
                    SignupOutcome::Created(_)
                ),
                "the address is free again"
            );
            assert_eq!(
                store.delete_account(Uuid::now_v7()).await.unwrap(),
                DeletionOutcome::NotFound
            );
        }

        async fn federated(store: &MySqlIdentityStore, provider_subject: &str) -> Uuid {
            match store
                .create_federated_student(
                    NewStudentAccount::new(&unique_email(), "Fed".to_owned()),
                    google(provider_subject, true),
                )
                .await
                .unwrap()
            {
                FederatedSignup::Created(id) => id,
                other => panic!("expected a new account, got {other:?}"),
            }
        }

        fn microsoft(subject: &str) -> FederatedIdentity {
            FederatedIdentity {
                provider: IdentityProvider::Microsoft,
                subject: subject.to_owned(),
                tenant_id: Some("9188040d-6c67-4c5b-b112-36a304b66dad".to_owned()),
                email_verified: false,
            }
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn identities_link_once_and_never_move() {
            let client = client().await;
            let store = MySqlIdentityStore::new(client.clone());
            let google_subject = format!("g-{}", Uuid::now_v7().simple());
            let owner = federated(&store, &google_subject).await;
            let other = create(&store).await;
            let ms_subject = format!("m-{}", Uuid::now_v7().simple());

            assert_eq!(
                store
                    .link_identity(other, microsoft(&ms_subject))
                    .await
                    .unwrap(),
                LinkOutcome::Linked
            );
            assert_eq!(
                store
                    .link_identity(other, microsoft(&ms_subject))
                    .await
                    .unwrap(),
                LinkOutcome::AlreadyLinked
            );
            assert_eq!(
                store
                    .link_identity(owner, microsoft(&ms_subject))
                    .await
                    .unwrap(),
                LinkOutcome::IdentityTaken
            );
            assert_eq!(
                store
                    .link_identity(owner, microsoft(&format!("m-{}", Uuid::now_v7().simple())))
                    .await
                    .unwrap(),
                LinkOutcome::Linked
            );
            assert_eq!(
                store
                    .link_identity(other, google(&google_subject, true))
                    .await
                    .unwrap(),
                LinkOutcome::IdentityTaken,
                "another account's identity is never moved"
            );
            let methods = store.sign_in_methods(other).await.unwrap().unwrap();
            assert!(methods.has_password);
            assert_eq!(methods.identities.len(), 1);
            assert_eq!(methods.identities[0].provider, IdentityProvider::Microsoft);
            assert_eq!(
                store
                    .link_identity(other, microsoft(&format!("m-{}", Uuid::now_v7().simple())))
                    .await
                    .unwrap(),
                LinkOutcome::ProviderTaken
            );
        }

        #[tokio::test]
        #[ignore = "requires the integration-test MySQL instance (DATABASE_URL)"]
        async fn concurrent_unlinks_never_remove_the_last_method() {
            let client = client().await;
            let store = Arc::new(MySqlIdentityStore::new(client.clone()));
            let user = federated(&store, &format!("g-{}", Uuid::now_v7().simple())).await;
            assert_eq!(
                store
                    .link_identity(user, microsoft(&format!("m-{}", Uuid::now_v7().simple())))
                    .await
                    .unwrap(),
                LinkOutcome::Linked
            );

            let racers: Vec<_> = [IdentityProvider::Google, IdentityProvider::Microsoft]
                .into_iter()
                .cycle()
                .take(8)
                .map(|provider| {
                    let store = store.clone();
                    tokio::spawn(
                        async move { store.unlink_identity(user, provider).await.unwrap() },
                    )
                })
                .collect();
            let mut unlinked = 0;
            for racer in racers {
                if racer.await.unwrap() == UnlinkOutcome::Unlinked {
                    unlinked += 1;
                }
            }
            assert_eq!(unlinked, 1, "exactly one of the two identities can go");
            let methods = store.sign_in_methods(user).await.unwrap().unwrap();
            assert!(!methods.has_password);
            assert_eq!(methods.identities.len(), 1, "one way to sign in remains");
        }
    }
}
