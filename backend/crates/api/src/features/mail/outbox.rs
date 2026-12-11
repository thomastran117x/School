//! Producer side of the mail outbox.

use async_trait::async_trait;
use sea_orm::prelude::Uuid;
use thiserror::Error;

use crate::infrastructure::{Key, KeyNamespace, RedisClient, RedisError};

/// Approximate number of entries kept in each mail stream (`XADD MAXLEN ~`).
pub(crate) const STREAM_MAX_LEN: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The message to send.
pub(crate) enum MailKind {
    /// A link that verifies the account's email address.
    VerifyEmail,
    /// A link that sets a new password.
    PasswordReset,
    /// Tells the owner that someone tried to sign up with their address.
    AccountExists,
    /// Tells a federated-only account holder how they sign in, in reply to a reset.
    OAuthOnlyRecovery,
}

impl MailKind {
    /// Returns the identifier stored in the stream.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::VerifyEmail => "verify_email",
            Self::PasswordReset => "password_reset",
            Self::AccountExists => "account_exists",
            Self::OAuthOnlyRecovery => "oauth_only_recovery",
        }
    }

    /// Parses an identifier produced by [`Self::as_str`].
    pub(crate) fn parse(value: &str) -> Option<Self> {
        [
            Self::VerifyEmail,
            Self::PasswordReset,
            Self::AccountExists,
            Self::OAuthOnlyRecovery,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// One queued message: what to send and to whom. No address or secret is stored.
pub(crate) struct MailJob {
    /// The message to send.
    pub kind: MailKind,
    /// The recipient account; the worker reads its current address from MySQL.
    pub user_id: Uuid,
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
/// Failures of the mail streams. Callers decide whether to fail the request.
pub(crate) enum MailError {
    /// Redis could not complete the operation.
    #[error("mail outbox is unavailable")]
    Unavailable,
}

#[async_trait]
/// Enqueues messages for the mail worker.
pub(crate) trait MailOutbox: Send + Sync {
    /// Appends `job` to the outbox.
    async fn enqueue(&self, job: MailJob) -> Result<(), MailError>;
}

/// Redis-stream implementation of [`MailOutbox`].
pub(crate) struct RedisMailOutbox {
    redis: RedisClient,
}

impl RedisMailOutbox {
    /// Creates an outbox on the shared Redis connection.
    pub(crate) fn new(redis: RedisClient) -> Self {
        Self { redis }
    }
}

/// Key of the outbox stream.
pub(crate) fn outbox_key() -> Key {
    Key::new(KeyNamespace::MailOutbox, "stream").expect("static key id is valid")
}

/// Key of the dead-letter stream.
pub(crate) fn dead_letter_key() -> Key {
    Key::new(KeyNamespace::MailDeadLetter, "stream").expect("static key id is valid")
}

#[async_trait]
impl MailOutbox for RedisMailOutbox {
    async fn enqueue(&self, job: MailJob) -> Result<(), MailError> {
        let key = outbox_key().as_str().to_owned();
        let ttl = KeyNamespace::MailOutbox.default_ttl().as_secs();
        let enqueued_at = unix_millis();
        self.redis
            .run(move |mut connection| {
                Box::pin(async move {
                    redis::pipe()
                        .atomic()
                        .cmd("XADD")
                        .arg(&key)
                        .arg("MAXLEN")
                        .arg("~")
                        .arg(STREAM_MAX_LEN)
                        .arg("*")
                        .arg("kind")
                        .arg(job.kind.as_str())
                        .arg("user")
                        .arg(job.user_id.to_string())
                        .arg("enqueued_at")
                        .arg(enqueued_at)
                        .ignore()
                        .cmd("EXPIRE")
                        .arg(&key)
                        .arg(ttl)
                        .ignore()
                        .query_async::<()>(&mut connection)
                        .await
                })
            })
            .await
            .map_err(|error| unavailable("enqueue", error))
    }
}

/// Milliseconds since the Unix epoch, for the `enqueued_at` field.
pub(crate) fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Logs a sanitized Redis failure and converts it into [`MailError::Unavailable`].
pub(crate) fn unavailable(operation: &'static str, error: RedisError) -> MailError {
    tracing::warn!(%error, operation, "mail stream operation failed");
    MailError::Unavailable
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;

    /// In-memory outbox recording enqueued jobs.
    #[derive(Default)]
    pub(crate) struct FakeOutbox {
        /// Jobs in enqueue order.
        pub jobs: Mutex<Vec<MailJob>>,
        /// When set, every call fails as unavailable.
        pub unavailable: bool,
    }

    #[async_trait]
    impl MailOutbox for FakeOutbox {
        async fn enqueue(&self, job: MailJob) -> Result<(), MailError> {
            if self.unavailable {
                return Err(MailError::Unavailable);
            }
            self.jobs.lock().unwrap().push(job);
            Ok(())
        }
    }

    #[test]
    fn kinds_round_trip() {
        for kind in [
            MailKind::VerifyEmail,
            MailKind::PasswordReset,
            MailKind::AccountExists,
            MailKind::OAuthOnlyRecovery,
        ] {
            assert_eq!(MailKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(MailKind::parse("unknown"), None);
    }
}
