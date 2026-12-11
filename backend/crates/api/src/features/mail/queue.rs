//! Consumer side of the mail outbox: a Redis consumer group.
//!
//! New entries are read with `XREADGROUP`. An entry that was read but not
//! acknowledged (a failed send or a crashed worker) stays in the group's pending list
//! and is claimed again with `XCLAIM` once it has been idle long enough; Redis counts
//! each delivery, which bounds the retries.

use std::time::Duration;

use async_trait::async_trait;
use redis::streams::{StreamClaimReply, StreamId, StreamPendingCountReply, StreamReadReply};
use sea_orm::prelude::Uuid;

use super::outbox::{
    MailError, MailJob, MailKind, STREAM_MAX_LEN, dead_letter_key, outbox_key, unavailable,
    unix_millis,
};
use crate::infrastructure::{KeyNamespace, RedisClient};

/// Consumer group shared by every worker process.
pub(crate) const GROUP: &str = "mail-workers";

#[derive(Clone, Debug, PartialEq, Eq)]
/// One delivery of an outbox entry to this worker.
pub(crate) struct Delivery {
    /// Stream entry id.
    pub id: String,
    /// The decoded job, or `None` when the entry is malformed.
    pub job: Option<MailJob>,
    /// How many times the entry has been delivered, including this one.
    pub attempts: u64,
}

#[async_trait]
/// The worker's view of the outbox.
pub(crate) trait MailQueue: Send + Sync {
    /// Creates the consumer group (and stream) when missing.
    async fn ensure_group(&self) -> Result<(), MailError>;

    /// Reads entries never delivered to any consumer, waiting up to `block`.
    async fn read_new(
        &self,
        consumer: &str,
        count: usize,
        block: Duration,
    ) -> Result<Vec<Delivery>, MailError>;

    /// Claims entries left unacknowledged for at least `min_idle`.
    async fn claim_stale(
        &self,
        consumer: &str,
        min_idle: Duration,
        count: usize,
    ) -> Result<Vec<Delivery>, MailError>;

    /// Acknowledges and deletes a handled entry.
    async fn complete(&self, id: &str) -> Result<(), MailError>;

    /// Copies an entry to the dead-letter stream, then acknowledges and deletes it.
    async fn dead_letter(&self, delivery: &Delivery, reason: &'static str)
    -> Result<(), MailError>;
}

/// Redis implementation of [`MailQueue`].
pub(crate) struct RedisMailQueue {
    redis: RedisClient,
}

impl RedisMailQueue {
    /// Creates a queue on `redis`.
    pub(crate) fn new(redis: RedisClient) -> Self {
        Self { redis }
    }
}

/// Creates the consumer group (and the stream, when missing), then gives a newly
/// created stream its expiry. An existing group (`BUSYGROUP`) is success.
///
/// The commands run separately: inside a pipeline the driver does not expose the
/// `BUSYGROUP` code.
async fn create_group(
    connection: &mut redis::aio::ConnectionManager,
    key: &str,
) -> redis::RedisResult<()> {
    let created = redis::cmd("XGROUP")
        .arg("CREATE")
        .arg(key)
        .arg(GROUP)
        .arg("0")
        .arg("MKSTREAM")
        .query_async::<()>(connection)
        .await;
    match created {
        Err(error) if has_code(&error, "BUSYGROUP") => {}
        other => other?,
    }
    redis::cmd("EXPIRE")
        .arg(key)
        .arg(KeyNamespace::MailOutbox.default_ttl().as_secs())
        .arg("NX")
        .query_async::<()>(connection)
        .await
}

/// Whether a driver error has the given server error code.
fn has_code(error: &redis::RedisError, code: &str) -> bool {
    error.code() == Some(code)
}

/// Converts a stream entry into a delivery.
fn decode(entry: &StreamId, attempts: u64) -> Delivery {
    let kind = entry
        .get::<String>("kind")
        .and_then(|kind| MailKind::parse(&kind));
    let user_id = entry
        .get::<String>("user")
        .and_then(|user| Uuid::parse_str(&user).ok());
    Delivery {
        id: entry.id.clone(),
        job: kind
            .zip(user_id)
            .map(|(kind, user_id)| MailJob { kind, user_id }),
        attempts,
    }
}

/// Converts a duration to whole milliseconds for Redis arguments.
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[async_trait]
impl MailQueue for RedisMailQueue {
    async fn ensure_group(&self) -> Result<(), MailError> {
        let key = outbox_key().as_str().to_owned();
        self.redis
            .run(move |mut connection| {
                Box::pin(async move { create_group(&mut connection, &key).await })
            })
            .await
            .map_err(|error| unavailable("ensure_group", error))
    }

    async fn read_new(
        &self,
        consumer: &str,
        count: usize,
        block: Duration,
    ) -> Result<Vec<Delivery>, MailError> {
        let key = outbox_key().as_str().to_owned();
        let consumer = consumer.to_owned();
        let reply = self
            .redis
            .run(move |mut connection| {
                Box::pin(async move {
                    let read = redis::cmd("XREADGROUP")
                        .arg("GROUP")
                        .arg(GROUP)
                        .arg(&consumer)
                        .arg("COUNT")
                        .arg(count)
                        .arg("BLOCK")
                        .arg(millis(block))
                        .arg("STREAMS")
                        .arg(&key)
                        .arg(">")
                        .query_async::<Option<StreamReadReply>>(&mut connection)
                        .await;
                    match read {
                        // The stream expired with its group; recreate both and read later.
                        Err(error) if has_code(&error, "NOGROUP") => {
                            create_group(&mut connection, &key).await?;
                            Ok(None)
                        }
                        other => other,
                    }
                })
            })
            .await
            .map_err(|error| unavailable("read_new", error))?;
        Ok(reply
            .into_iter()
            .flat_map(|reply| reply.keys)
            .flat_map(|stream| stream.ids)
            .map(|entry| decode(&entry, 1))
            .collect())
    }

    async fn claim_stale(
        &self,
        consumer: &str,
        min_idle: Duration,
        count: usize,
    ) -> Result<Vec<Delivery>, MailError> {
        let key = outbox_key().as_str().to_owned();
        let consumer = consumer.to_owned();
        self.redis
            .run(move |mut connection| {
                Box::pin(async move {
                    let pending = match redis::cmd("XPENDING")
                        .arg(&key)
                        .arg(GROUP)
                        .arg("IDLE")
                        .arg(millis(min_idle))
                        .arg("-")
                        .arg("+")
                        .arg(count)
                        .query_async::<StreamPendingCountReply>(&mut connection)
                        .await
                    {
                        Err(error) if has_code(&error, "NOGROUP") => return Ok(Vec::new()),
                        other => other?,
                    };
                    if pending.ids.is_empty() {
                        return Ok(Vec::new());
                    }
                    let ids: Vec<&str> = pending.ids.iter().map(|id| id.id.as_str()).collect();
                    let claimed = redis::cmd("XCLAIM")
                        .arg(&key)
                        .arg(GROUP)
                        .arg(&consumer)
                        .arg(millis(min_idle))
                        .arg(&ids)
                        .query_async::<StreamClaimReply>(&mut connection)
                        .await?;
                    Ok(claimed
                        .ids
                        .iter()
                        .map(|entry| {
                            let delivered = pending
                                .ids
                                .iter()
                                .find(|id| id.id == entry.id)
                                .map_or(0, |id| id.times_delivered);
                            // XCLAIM counts this delivery too.
                            decode(entry, u64::try_from(delivered).unwrap_or(u64::MAX) + 1)
                        })
                        .collect())
                })
            })
            .await
            .map_err(|error| unavailable("claim_stale", error))
    }

    async fn complete(&self, id: &str) -> Result<(), MailError> {
        let key = outbox_key().as_str().to_owned();
        let id = id.to_owned();
        self.redis
            .run(move |mut connection| {
                Box::pin(async move {
                    redis::pipe()
                        .atomic()
                        .cmd("XACK")
                        .arg(&key)
                        .arg(GROUP)
                        .arg(&id)
                        .ignore()
                        .cmd("XDEL")
                        .arg(&key)
                        .arg(&id)
                        .ignore()
                        .query_async::<()>(&mut connection)
                        .await
                })
            })
            .await
            .map_err(|error| unavailable("complete", error))
    }

    async fn dead_letter(
        &self,
        delivery: &Delivery,
        reason: &'static str,
    ) -> Result<(), MailError> {
        let key = outbox_key().as_str().to_owned();
        let dead = dead_letter_key().as_str().to_owned();
        let ttl = KeyNamespace::MailDeadLetter.default_ttl().as_secs();
        let delivery = delivery.clone();
        self.redis
            .run(move |mut connection| {
                Box::pin(async move {
                    let (kind, user) = delivery.job.map_or((String::new(), String::new()), |job| {
                        (job.kind.as_str().to_owned(), job.user_id.to_string())
                    });
                    redis::pipe()
                        .atomic()
                        .cmd("XADD")
                        .arg(&dead)
                        .arg("MAXLEN")
                        .arg("~")
                        .arg(STREAM_MAX_LEN)
                        .arg("*")
                        .arg("source_id")
                        .arg(&delivery.id)
                        .arg("kind")
                        .arg(kind)
                        .arg("user")
                        .arg(user)
                        .arg("attempts")
                        .arg(delivery.attempts)
                        .arg("reason")
                        .arg(reason)
                        .arg("failed_at")
                        .arg(unix_millis())
                        .ignore()
                        .cmd("EXPIRE")
                        .arg(&dead)
                        .arg(ttl)
                        .ignore()
                        .cmd("XACK")
                        .arg(&key)
                        .arg(GROUP)
                        .arg(&delivery.id)
                        .ignore()
                        .cmd("XDEL")
                        .arg(&key)
                        .arg(&delivery.id)
                        .ignore()
                        .query_async::<()>(&mut connection)
                        .await
                })
            })
            .await
            .map_err(|error| unavailable("dead_letter", error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests that need the Redis service started by `scripts/integration-test.sh`.
    ///
    /// They share the real outbox key, so run them with `--test-threads=1`.
    mod integration {
        use std::env;

        use super::*;
        use crate::{
            config::{RedisSettings, RedisTlsMode},
            features::mail::outbox::{MailOutbox, RedisMailOutbox},
            infrastructure::Cache,
        };

        async fn redis() -> RedisClient {
            let url = env::var("REDIS_URL").expect("REDIS_URL is set by the integration script");
            RedisClient::initialize(&RedisSettings {
                url,
                connect_timeout: Duration::from_millis(500),
                command_timeout: Duration::from_millis(2000),
                tls_mode: RedisTlsMode::Disabled,
                tls_ca_path: None,
            })
            .await
            .expect("redis client initializes lazily")
        }

        /// Removes both streams so each test starts from an empty group.
        async fn reset(redis: &RedisClient) {
            let cache = Cache::new(redis.clone());
            cache
                .delete_many(&[&outbox_key(), &dead_letter_key()])
                .await
                .unwrap();
        }

        fn job(kind: MailKind) -> MailJob {
            MailJob {
                kind,
                user_id: Uuid::now_v7(),
            }
        }

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service"]
        async fn delivers_retries_and_dead_letters_through_the_group() {
            let redis = redis().await;
            reset(&redis).await;
            let outbox = RedisMailOutbox::new(redis.clone());
            let queue = RedisMailQueue::new(redis.clone());
            let cache = Cache::new(redis.clone());

            // Enqueued before the group exists: still delivered (group starts at 0).
            let first = job(MailKind::VerifyEmail);
            outbox.enqueue(first).await.unwrap();
            queue.ensure_group().await.unwrap();
            queue.ensure_group().await.unwrap();
            let ttl = cache.ttl(&outbox_key()).await.unwrap();
            assert!(ttl.is_some(), "the outbox stream always carries an expiry");

            let second = job(MailKind::PasswordReset);
            outbox.enqueue(second).await.unwrap();
            let read = queue
                .read_new("worker-a", 10, Duration::from_millis(100))
                .await
                .unwrap();
            assert_eq!(
                read.iter().map(|d| d.job).collect::<Vec<_>>(),
                vec![Some(first), Some(second)]
            );
            assert!(read.iter().all(|delivery| delivery.attempts == 1));

            queue.complete(&read[0].id).await.unwrap();
            assert!(
                queue
                    .read_new("worker-a", 10, Duration::from_millis(100))
                    .await
                    .unwrap()
                    .is_empty()
            );

            // The unacknowledged entry is claimable once idle, with its count raised.
            assert!(
                queue
                    .claim_stale("worker-b", Duration::from_secs(60), 10)
                    .await
                    .unwrap()
                    .is_empty()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
            let claimed = queue
                .claim_stale("worker-b", Duration::from_millis(10), 10)
                .await
                .unwrap();
            assert_eq!(claimed.len(), 1);
            assert_eq!(claimed[0].job, Some(second));
            assert_eq!(claimed[0].attempts, 2);

            queue
                .dead_letter(&claimed[0], "attempts_exhausted")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(
                queue
                    .claim_stale("worker-b", Duration::from_millis(10), 10)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(cache.exists(&dead_letter_key()).await.unwrap());
            reset(&redis).await;
        }

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service"]
        async fn recreates_a_missing_group_and_flags_malformed_entries() {
            let redis = redis().await;
            reset(&redis).await;
            let queue = RedisMailQueue::new(redis.clone());

            // No stream and no group: the read recreates both and returns nothing.
            assert!(
                queue
                    .read_new("worker-a", 10, Duration::from_millis(50))
                    .await
                    .unwrap()
                    .is_empty()
            );

            let key = outbox_key().as_str().to_owned();
            redis
                .run(move |mut connection| {
                    Box::pin(async move {
                        redis::cmd("XADD")
                            .arg(&key)
                            .arg("*")
                            .arg("kind")
                            .arg("bogus")
                            .query_async::<String>(&mut connection)
                            .await
                    })
                })
                .await
                .unwrap();
            let read = queue
                .read_new("worker-a", 10, Duration::from_millis(50))
                .await
                .unwrap();
            assert_eq!(read.len(), 1);
            assert_eq!(read[0].job, None);
            reset(&redis).await;
        }

        #[tokio::test]
        #[ignore = "requires the integration-test Redis service"]
        async fn a_cooldown_suppresses_repeated_messages_to_one_account() {
            use crate::features::mail::outbox::Enqueued;

            let redis = redis().await;
            reset(&redis).await;
            let outbox = RedisMailOutbox::new(redis.clone());
            let notice = job(MailKind::AccountExists);
            assert_eq!(outbox.enqueue(notice).await.unwrap(), Enqueued::Queued);
            assert_eq!(outbox.enqueue(notice).await.unwrap(), Enqueued::CoolingDown);
            // Another kind, or another account, has its own cooldown.
            let reset_link = MailJob {
                kind: MailKind::PasswordReset,
                user_id: notice.user_id,
            };
            assert_eq!(outbox.enqueue(reset_link).await.unwrap(), Enqueued::Queued);
            assert_eq!(
                outbox.enqueue(job(MailKind::AccountExists)).await.unwrap(),
                Enqueued::Queued
            );

            let queue = RedisMailQueue::new(redis.clone());
            queue.ensure_group().await.unwrap();
            let read = queue
                .read_new("worker-a", 10, Duration::from_millis(100))
                .await
                .unwrap();
            assert_eq!(read.len(), 3);
            reset(&redis).await;
        }
    }
}
