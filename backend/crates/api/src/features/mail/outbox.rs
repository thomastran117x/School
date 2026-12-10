//! Producer side of the mail outbox.

use std::time::Duration;

use async_trait::async_trait;
use sea_orm::prelude::Uuid;
use thiserror::Error;

use crate::infrastructure::{Cache, Key, KeyNamespace, RedisClient, RedisError};

/// Appends a job unless the recipient's cooldown for that kind is still running.
///
/// KEYS: outbox stream, cooldown. ARGV: cooldown ms, max length, kind, user id,
/// enqueued-at ms, stream TTL seconds. Returns 1 when queued, 0 when suppressed.
const ENQUEUE: &str = r"
if not redis.call('SET', KEYS[2], '1', 'NX', 'PX', ARGV[1]) then
  return 0
end
redis.call('XADD', KEYS[1], 'MAXLEN', '~', ARGV[2], '*', 'kind', ARGV[3], 'user', ARGV[4], 'enqueued_at', ARGV[5])
redis.call('EXPIRE', KEYS[1], ARGV[6])
return 1
";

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

    /// Minimum time between two messages of this kind to one account.
    ///
    /// Link-bearing messages allow a prompt resend; notices that a third party can
    /// trigger (a signup or reset with someone else's address) are rarer.
    pub(crate) const fn cooldown(self) -> Duration {
        match self {
            Self::VerifyEmail | Self::PasswordReset => Duration::from_secs(60),
            Self::AccountExists | Self::OAuthOnlyRecovery => Duration::from_secs(15 * 60),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Result of an enqueue request.
pub(crate) enum Enqueued {
    /// The job was appended to the outbox.
    Queued,
    /// A message of the same kind went to this account within its
    /// [`MailKind::cooldown`]; nothing was queued.
    CoolingDown,
}

#[async_trait]
/// Enqueues messages for the mail worker.
pub(crate) trait MailOutbox: Send + Sync {
    /// Appends `job` to the outbox unless its kind's cooldown for the account is
    /// still running.
    async fn enqueue(&self, job: MailJob) -> Result<Enqueued, MailError>;
}

/// Redis-stream implementation of [`MailOutbox`].
pub(crate) struct RedisMailOutbox {
    cache: Cache,
}

impl RedisMailOutbox {
    /// Creates an outbox on the shared Redis connection.
    pub(crate) fn new(redis: RedisClient) -> Self {
        Self {
            cache: Cache::new(redis),
        }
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
    async fn enqueue(&self, job: MailJob) -> Result<Enqueued, MailError> {
        let cooldown = Key::new(
            KeyNamespace::MailCooldown,
            &format!("{}.{}", job.kind.as_str(), job.user_id.simple()),
        )
        .expect("kind and uuid form a valid key id");
        let cooldown_ms = u64::try_from(job.kind.cooldown().as_millis()).unwrap_or(u64::MAX);
        let queued = self
            .cache
            .eval::<i64>(
                ENQUEUE,
                &[&outbox_key(), &cooldown],
                &[
                    cooldown_ms.to_string(),
                    STREAM_MAX_LEN.to_string(),
                    job.kind.as_str().to_owned(),
                    job.user_id.to_string(),
                    unix_millis().to_string(),
                    KeyNamespace::MailOutbox.default_ttl().as_secs().to_string(),
                ],
            )
            .await
            .map_err(|error| unavailable("enqueue", error))?;
        Ok(if queued == 1 {
            Enqueued::Queued
        } else {
            Enqueued::CoolingDown
        })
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
        async fn enqueue(&self, job: MailJob) -> Result<Enqueued, MailError> {
            if self.unavailable {
                return Err(MailError::Unavailable);
            }
            self.jobs.lock().unwrap().push(job);
            Ok(Enqueued::Queued)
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
