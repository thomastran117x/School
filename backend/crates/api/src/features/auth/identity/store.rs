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
    ActiveValue, ColumnTrait, DbErr, EntityTrait, QueryFilter, SqlErr, TransactionTrait,
    prelude::{DateTime, Uuid},
};
use thiserror::Error;

use super::{
    AccountStatus, EmailAddress, NewLocalCredential, NewStudentAccount, PasswordHash, Role,
    entities::{local_credential, user},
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
    }
}
