//! The mail delivery loop run by `backend-api worker`.

use std::{sync::Arc, time::Duration};

use tokio::{sync::watch, time::Instant};

use super::{
    outbox::{MailError, MailJob, MailKind},
    queue::{Delivery, MailQueue},
    sender::{MailSender, OutgoingMail, SendError},
    templates::{Rendered, Templates},
};
use crate::features::auth::{
    email_token::{EmailTokenPurpose, EmailTokenStore},
    identity::{AccountStatus, EmailAddress, IdentityStore, UserAccount},
};

#[derive(Clone, Debug, PartialEq, Eq)]
/// Tuning for the delivery loop.
pub(crate) struct WorkerConfig {
    /// This process's consumer name within the group.
    pub consumer: String,
    /// Deliveries attempted before a message is dead-lettered.
    pub max_attempts: u64,
    /// How long one read waits for new entries. Must be below the Redis command
    /// timeout, because the read shares the bounded connection.
    pub block: Duration,
    /// Longest one delivery attempt may take before it is abandoned as transient.
    pub attempt_timeout: Duration,
    /// Idle time after which an unacknowledged entry is retried. Longer than
    /// [`attempt_timeout`](Self::attempt_timeout), so an entry never becomes
    /// claimable while its worker is still processing it.
    pub retry_after: Duration,
    /// Pause after a Redis failure before trying again.
    pub error_backoff: Duration,
}

impl WorkerConfig {
    /// Derives a configuration whose blocking read fits within `command_timeout`
    /// and whose retry delay outlasts one attempt.
    ///
    /// `smtp_timeout` bounds each SMTP step, not the whole conversation, so an
    /// attempt is allowed several of them. The margin before a retry covers
    /// reading the entry and settling it in Redis.
    pub(crate) fn new(
        consumer: String,
        max_attempts: u32,
        command_timeout: Duration,
        smtp_timeout: Duration,
    ) -> Self {
        let attempt_timeout = (smtp_timeout * 3).max(Duration::from_secs(45));
        let margin = (command_timeout * 4).max(Duration::from_secs(15));
        Self {
            consumer,
            max_attempts: u64::from(max_attempts),
            block: (command_timeout / 2).clamp(Duration::from_millis(50), Duration::from_secs(5)),
            attempt_timeout,
            retry_after: attempt_timeout + margin,
            error_backoff: Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// What happened to one delivery.
pub(crate) enum Outcome {
    /// The message was sent and acknowledged.
    Sent,
    /// The account no longer needs the message; it was acknowledged unsent.
    Skipped,
    /// Left pending; it is retried after [`WorkerConfig::retry_after`].
    Retry,
    /// Moved to the dead-letter stream.
    DeadLettered,
}

/// Entries taken from the stream at a time.
///
/// Redis marks every entry of a read as pending at once. Taking more than one would
/// let the later ones go idle behind a slow delivery, and another worker would then
/// claim and send them a second time.
const ENTRIES_PER_READ: usize = 1;

/// Reads the outbox and delivers each message.
pub(crate) struct MailWorker {
    queue: Arc<dyn MailQueue>,
    identities: Arc<dyn IdentityStore>,
    tokens: Arc<dyn EmailTokenStore>,
    sender: Arc<dyn MailSender>,
    templates: Templates,
    config: WorkerConfig,
}

impl MailWorker {
    /// Assembles a worker from its dependencies.
    pub(crate) fn new(
        queue: Arc<dyn MailQueue>,
        identities: Arc<dyn IdentityStore>,
        tokens: Arc<dyn EmailTokenStore>,
        sender: Arc<dyn MailSender>,
        templates: Templates,
        config: WorkerConfig,
    ) -> Self {
        Self {
            queue,
            identities,
            tokens,
            sender,
            templates,
            config,
        }
    }

    /// Runs until `shutdown` turns `true`. A delivery in progress finishes first.
    pub(crate) async fn run(&self, mut shutdown: watch::Receiver<bool>) {
        while let Err(MailError::Unavailable) = self.queue.ensure_group().await {
            if self.pause(&mut shutdown).await {
                return;
            }
        }
        tracing::info!(consumer = %self.config.consumer, "mail worker started");
        let mut next_retry_scan = Instant::now();
        loop {
            if *shutdown.borrow() {
                break;
            }
            if Instant::now() >= next_retry_scan {
                match self
                    .queue
                    .claim_stale(
                        &self.config.consumer,
                        self.config.retry_after,
                        ENTRIES_PER_READ,
                    )
                    .await
                {
                    Ok(stale) if stale.is_empty() => {
                        next_retry_scan = Instant::now() + self.config.retry_after / 2;
                    }
                    // More may be waiting; scan again before reading new entries. A
                    // claim restarts the entry's idle time, so this terminates.
                    Ok(stale) => {
                        self.handle_all(stale).await;
                        continue;
                    }
                    Err(MailError::Unavailable) => {
                        if self.pause(&mut shutdown).await {
                            break;
                        }
                        continue;
                    }
                }
            }
            let read = tokio::select! {
                _ = shutdown.changed() => break,
                read = self.queue.read_new(&self.config.consumer, ENTRIES_PER_READ, self.config.block) => read,
            };
            match read {
                Ok(batch) => self.handle_all(batch).await,
                Err(MailError::Unavailable) => {
                    if self.pause(&mut shutdown).await {
                        break;
                    }
                }
            }
        }
        tracing::info!("mail worker stopped");
    }

    /// Waits out the error backoff; returns `true` when shutdown was requested.
    async fn pause(&self, shutdown: &mut watch::Receiver<bool>) -> bool {
        tokio::select! {
            _ = shutdown.changed() => true,
            () = tokio::time::sleep(self.config.error_backoff) => *shutdown.borrow(),
        }
    }

    /// Handles entries in order, logging each outcome.
    async fn handle_all(&self, deliveries: Vec<Delivery>) {
        for delivery in deliveries {
            let outcome = self.handle(&delivery).await;
            let kind = delivery.job.map(|job| job.kind.as_str());
            let user_id = delivery.job.map(|job| job.user_id.to_string());
            match outcome {
                Outcome::DeadLettered => tracing::error!(
                    kind,
                    user_id,
                    attempts = delivery.attempts,
                    "mail moved to the dead-letter stream"
                ),
                Outcome::Retry => tracing::warn!(
                    kind,
                    user_id,
                    attempts = delivery.attempts,
                    "mail delivery deferred for retry"
                ),
                Outcome::Sent | Outcome::Skipped => tracing::info!(
                    kind,
                    user_id,
                    attempts = delivery.attempts,
                    outcome = ?outcome,
                    "mail handled"
                ),
            }
        }
    }

    /// Delivers one entry and settles it in the stream.
    ///
    /// A failure to settle (Redis down) leaves the entry pending, so it is retried;
    /// a message may then be delivered twice, which is safe because each send mints
    /// a fresh token that replaces the previous one. An attempt that overruns
    /// [`WorkerConfig::attempt_timeout`] counts as a transient failure, so it ends
    /// before another worker may claim the entry.
    pub(crate) async fn handle(&self, delivery: &Delivery) -> Outcome {
        let settle = tokio::time::timeout(self.config.attempt_timeout, self.deliver(delivery))
            .await
            .unwrap_or_else(|_| self.retry_or_dead_letter(delivery));
        match settle {
            Settle::Complete(outcome) => match self.queue.complete(&delivery.id).await {
                Ok(()) => outcome,
                Err(MailError::Unavailable) => Outcome::Retry,
            },
            Settle::DeadLetter(reason) => match self.queue.dead_letter(delivery, reason).await {
                Ok(()) => Outcome::DeadLettered,
                Err(MailError::Unavailable) => Outcome::Retry,
            },
            Settle::Retry => Outcome::Retry,
        }
    }

    /// Decides what to do with one entry, sending the message when appropriate.
    async fn deliver(&self, delivery: &Delivery) -> Settle {
        let Some(job) = delivery.job else {
            return Settle::DeadLetter("malformed");
        };
        if delivery.attempts > self.config.max_attempts {
            return Settle::DeadLetter("attempts_exhausted");
        }
        let account = match self.identities.find_user(job.user_id).await {
            Ok(Some(account)) => account,
            Ok(None) => return Settle::Complete(Outcome::Skipped),
            Err(_) => return self.retry_or_dead_letter(delivery),
        };
        if !eligible(job.kind, &account) {
            return Settle::Complete(Outcome::Skipped);
        }
        let Some(address) = account
            .email
            .as_deref()
            .and_then(|email| EmailAddress::parse(email).ok())
        else {
            return Settle::DeadLetter("invalid_address");
        };
        let rendered = match self.render(job, &account, &address).await {
            Ok(rendered) => rendered,
            Err(()) => return self.retry_or_dead_letter(delivery),
        };
        let mail = OutgoingMail {
            to: address.as_str().to_owned(),
            subject: rendered.subject,
            text: rendered.text,
            html: rendered.html,
        };
        match self.sender.send(&mail).await {
            Ok(()) => Settle::Complete(Outcome::Sent),
            Err(SendError::Permanent) => Settle::DeadLetter("rejected_by_relay"),
            Err(SendError::Transient) => self.retry_or_dead_letter(delivery),
        }
    }

    /// Retries a transient failure unless this was the last permitted attempt.
    fn retry_or_dead_letter(&self, delivery: &Delivery) -> Settle {
        if delivery.attempts >= self.config.max_attempts {
            Settle::DeadLetter("attempts_exhausted")
        } else {
            Settle::Retry
        }
    }

    /// Renders the message, minting a one-time token where the kind needs one.
    async fn render(
        &self,
        job: MailJob,
        account: &UserAccount,
        address: &EmailAddress,
    ) -> Result<Rendered, ()> {
        let name = account.display_name.as_str();
        let token = |purpose| async move {
            self.tokens
                .issue(purpose, account.id, address.normalized())
                .await
                .map_err(|_| ())
        };
        Ok(match job.kind {
            MailKind::VerifyEmail => self
                .templates
                .verify_email(name, &token(EmailTokenPurpose::VerifyEmail).await?),
            MailKind::PasswordReset => self
                .templates
                .password_reset(name, &token(EmailTokenPurpose::PasswordReset).await?),
            MailKind::AccountExists => self.templates.account_exists(name),
            MailKind::OAuthOnlyRecovery => self.templates.oauth_only_recovery(name),
        })
    }
}

/// How to settle an entry after a delivery attempt.
enum Settle {
    /// Acknowledge and delete it.
    Complete(Outcome),
    /// Leave it pending for a later attempt.
    Retry,
    /// Move it to the dead-letter stream with a reason.
    DeadLetter(&'static str),
}

/// Whether the account still needs a message of `kind` when it is sent.
fn eligible(kind: MailKind, account: &UserAccount) -> bool {
    match kind {
        MailKind::VerifyEmail => account.status == AccountStatus::Unverified,
        MailKind::PasswordReset | MailKind::AccountExists | MailKind::OAuthOnlyRecovery => {
            account.can_sign_in()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::VecDeque, sync::Mutex};

    use async_trait::async_trait;
    use sea_orm::prelude::Uuid;

    use super::*;
    use crate::features::{
        auth::{
            email_token::tests::FakeEmailTokens, identity::Role, service::tests::FakeIdentityStore,
        },
        mail::sender::tests::FakeSender,
    };

    /// Queue that records how each entry was settled.
    #[derive(Default)]
    struct FakeQueue {
        completed: Mutex<Vec<String>>,
        dead: Mutex<Vec<(String, &'static str)>>,
        new: Mutex<VecDeque<Vec<Delivery>>>,
        stale: Mutex<VecDeque<Delivery>>,
        unavailable: bool,
    }

    #[async_trait]
    impl MailQueue for FakeQueue {
        async fn ensure_group(&self) -> Result<(), MailError> {
            Ok(())
        }
        async fn read_new(
            &self,
            _consumer: &str,
            count: usize,
            block: Duration,
        ) -> Result<Vec<Delivery>, MailError> {
            assert_eq!(count, 1, "a waiting entry must not be left pending");
            let next = self.new.lock().unwrap().pop_front();
            if next.is_none() {
                tokio::time::sleep(block).await;
            }
            Ok(next.unwrap_or_default())
        }
        async fn claim_stale(
            &self,
            _consumer: &str,
            _min_idle: Duration,
            count: usize,
        ) -> Result<Vec<Delivery>, MailError> {
            assert_eq!(count, 1, "a waiting entry must not be left pending");
            Ok(self.stale.lock().unwrap().pop_front().into_iter().collect())
        }
        async fn complete(&self, id: &str) -> Result<(), MailError> {
            if self.unavailable {
                return Err(MailError::Unavailable);
            }
            self.completed.lock().unwrap().push(id.to_owned());
            Ok(())
        }
        async fn dead_letter(
            &self,
            delivery: &Delivery,
            reason: &'static str,
        ) -> Result<(), MailError> {
            if self.unavailable {
                return Err(MailError::Unavailable);
            }
            self.dead
                .lock()
                .unwrap()
                .push((delivery.id.clone(), reason));
            Ok(())
        }
    }

    struct Harness {
        worker: MailWorker,
        queue: Arc<FakeQueue>,
        identities: Arc<FakeIdentityStore>,
        tokens: Arc<FakeEmailTokens>,
        sender: Arc<FakeSender>,
    }

    fn harness_with(queue: FakeQueue, identities: FakeIdentityStore) -> Harness {
        let queue = Arc::new(queue);
        let identities = Arc::new(identities);
        let tokens = Arc::new(FakeEmailTokens::default());
        let sender = Arc::new(FakeSender::default());
        let templates = Templates::new(
            url::Url::parse("https://school.example.edu").unwrap(),
            crate::config::Settings::for_tests().email_tokens,
        );
        let worker = MailWorker::new(
            queue.clone(),
            identities.clone(),
            tokens.clone(),
            sender.clone(),
            templates,
            WorkerConfig::new(
                "test".to_owned(),
                3,
                Duration::from_millis(100),
                Duration::from_secs(10),
            ),
        );
        Harness {
            worker,
            queue,
            identities,
            tokens,
            sender,
        }
    }

    fn harness() -> Harness {
        harness_with(FakeQueue::default(), FakeIdentityStore::default())
    }

    fn delivery(kind: MailKind, user_id: Uuid, attempts: u64) -> Delivery {
        Delivery {
            id: format!("1-{attempts}"),
            job: Some(MailJob { kind, user_id }),
            attempts,
        }
    }

    #[tokio::test]
    async fn sends_a_verification_link_with_a_fresh_token() {
        let h = harness();
        let user = h.identities.insert(
            "Ada@Example.com",
            AccountStatus::Unverified,
            Role::Student,
            None,
        );
        let outcome = h
            .worker
            .handle(&delivery(MailKind::VerifyEmail, user, 1))
            .await;

        assert_eq!(outcome, Outcome::Sent);
        assert_eq!(*h.queue.completed.lock().unwrap(), vec!["1-1".to_owned()]);
        let issued = h.tokens.issued.lock().unwrap();
        assert_eq!(issued.len(), 1);
        assert_eq!(issued[0].0, EmailTokenPurpose::VerifyEmail);
        let sent = h.sender.sent.lock().unwrap();
        assert_eq!(sent[0].to, "Ada@Example.com");
        assert!(sent[0].text.contains(&format!("#token={}", issued[0].2)));
    }

    #[tokio::test]
    async fn skips_messages_the_account_no_longer_needs() {
        let h = harness();
        let verified =
            h.identities
                .insert("a@example.com", AccountStatus::Active, Role::Student, None);
        let disabled = h.identities.insert(
            "b@example.com",
            AccountStatus::Disabled,
            Role::Student,
            None,
        );
        for d in [
            delivery(MailKind::VerifyEmail, verified, 1),
            delivery(MailKind::PasswordReset, disabled, 1),
            delivery(MailKind::AccountExists, Uuid::now_v7(), 1),
        ] {
            assert_eq!(h.worker.handle(&d).await, Outcome::Skipped);
        }
        assert!(h.sender.sent.lock().unwrap().is_empty());
        assert!(h.tokens.issued.lock().unwrap().is_empty());
        assert_eq!(h.queue.completed.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn retries_transient_failures_then_dead_letters_them() {
        let h = harness();
        let user = h
            .identities
            .insert("a@example.com", AccountStatus::Active, Role::Student, None);
        h.sender
            .script
            .lock()
            .unwrap()
            .extend([Err(SendError::Transient), Err(SendError::Transient)]);

        let first = delivery(MailKind::PasswordReset, user, 1);
        assert_eq!(h.worker.handle(&first).await, Outcome::Retry);
        assert!(h.queue.completed.lock().unwrap().is_empty());

        let last = delivery(MailKind::PasswordReset, user, 3);
        assert_eq!(h.worker.handle(&last).await, Outcome::DeadLettered);
        assert_eq!(
            *h.queue.dead.lock().unwrap(),
            vec![("1-3".to_owned(), "attempts_exhausted")]
        );
        // A retry mints a new token each time; the store keeps only the latest.
        assert_eq!(h.tokens.issued.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn dead_letters_poison_entries_and_relay_rejections() {
        let h = harness();
        let user = h
            .identities
            .insert("a@example.com", AccountStatus::Active, Role::Student, None);
        let malformed = Delivery {
            id: "9-0".to_owned(),
            job: None,
            attempts: 1,
        };
        assert_eq!(h.worker.handle(&malformed).await, Outcome::DeadLettered);

        let exhausted = delivery(MailKind::AccountExists, user, 4);
        assert_eq!(h.worker.handle(&exhausted).await, Outcome::DeadLettered);

        h.sender
            .script
            .lock()
            .unwrap()
            .push_back(Err(SendError::Permanent));
        let rejected = delivery(MailKind::AccountExists, user, 1);
        assert_eq!(h.worker.handle(&rejected).await, Outcome::DeadLettered);

        let reasons: Vec<_> = h
            .queue
            .dead
            .lock()
            .unwrap()
            .iter()
            .map(|(_, r)| *r)
            .collect();
        assert_eq!(
            reasons,
            vec!["malformed", "attempts_exhausted", "rejected_by_relay"]
        );
    }

    #[tokio::test]
    async fn dependency_outages_leave_the_entry_pending() {
        let h = harness_with(
            FakeQueue::default(),
            FakeIdentityStore {
                unavailable: true,
                ..FakeIdentityStore::default()
            },
        );
        let d = delivery(MailKind::AccountExists, Uuid::now_v7(), 1);
        assert_eq!(h.worker.handle(&d).await, Outcome::Retry);

        let h = harness_with(
            FakeQueue {
                unavailable: true,
                ..FakeQueue::default()
            },
            FakeIdentityStore::default(),
        );
        let user = h
            .identities
            .insert("a@example.com", AccountStatus::Active, Role::Student, None);
        let d = delivery(MailKind::AccountExists, user, 1);
        assert_eq!(h.worker.handle(&d).await, Outcome::Retry);
    }

    #[tokio::test]
    async fn token_store_outages_retry_without_sending() {
        let mut h = harness();
        h.worker.tokens = Arc::new(FakeEmailTokens {
            unavailable: true,
            ..FakeEmailTokens::default()
        });
        let user = h.identities.insert(
            "a@example.com",
            AccountStatus::Unverified,
            Role::Student,
            None,
        );
        let d = delivery(MailKind::VerifyEmail, user, 1);
        assert_eq!(h.worker.handle(&d).await, Outcome::Retry);
        assert!(h.sender.sent.lock().unwrap().is_empty());
    }

    /// A relay that accepts the connection and never answers.
    struct HangingSender;

    #[async_trait]
    impl MailSender for HangingSender {
        async fn send(&self, _mail: &OutgoingMail) -> Result<(), SendError> {
            std::future::pending().await
        }
    }

    #[test]
    fn an_entry_is_not_claimable_until_its_attempt_must_have_ended() {
        for (command, smtp) in [(1, 1), (1, 10), (30, 10), (1, 120)] {
            let config = WorkerConfig::new(
                "test".to_owned(),
                3,
                Duration::from_secs(command),
                Duration::from_secs(smtp),
            );
            assert!(config.attempt_timeout >= Duration::from_secs(smtp));
            assert!(
                config.retry_after > config.attempt_timeout + Duration::from_secs(command),
                "{config:?}"
            );
        }
    }

    #[tokio::test]
    async fn an_attempt_that_overruns_is_abandoned_for_retry() {
        let mut h = harness();
        h.worker.sender = Arc::new(HangingSender);
        h.worker.config.attempt_timeout = Duration::from_millis(20);
        let user = h
            .identities
            .insert("a@example.com", AccountStatus::Active, Role::Student, None);

        let first = delivery(MailKind::AccountExists, user, 1);
        assert_eq!(h.worker.handle(&first).await, Outcome::Retry);
        assert!(h.queue.completed.lock().unwrap().is_empty());

        let last = delivery(MailKind::AccountExists, user, 3);
        assert_eq!(h.worker.handle(&last).await, Outcome::DeadLettered);
    }

    #[tokio::test]
    async fn run_drains_every_stale_entry_without_waiting_for_the_next_scan() {
        let identities = FakeIdentityStore::default();
        let user = identities.insert("a@example.com", AccountStatus::Active, Role::Student, None);
        let queue = FakeQueue::default();
        queue
            .stale
            .lock()
            .unwrap()
            .extend([2, 3].map(|attempts| delivery(MailKind::AccountExists, user, attempts)));
        let h = harness_with(queue, identities);
        let (stop, stopped) = watch::channel(false);
        let worker = h.worker;
        let task = tokio::spawn(async move { worker.run(stopped).await });
        for _ in 0..50 {
            if h.sender.sent.lock().unwrap().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("worker stops promptly")
            .unwrap();
        assert_eq!(h.sender.sent.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn run_processes_new_entries_and_stops_on_shutdown() {
        let identities = FakeIdentityStore::default();
        let user = identities.insert("a@example.com", AccountStatus::Active, Role::Student, None);
        let queue = FakeQueue::default();
        queue
            .new
            .lock()
            .unwrap()
            .push_back(vec![delivery(MailKind::AccountExists, user, 1)]);
        let h = harness_with(queue, identities);
        let (stop, stopped) = watch::channel(false);
        let worker = Arc::new(h.worker);
        let task = tokio::spawn({
            let worker = worker.clone();
            async move { worker.run(stopped).await }
        });
        for _ in 0..50 {
            if !h.sender.sent.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("worker stops promptly")
            .unwrap();
        assert_eq!(h.sender.sent.lock().unwrap().len(), 1);
    }
}
