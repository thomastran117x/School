//! Transactional email: a Redis-stream outbox and the worker that delivers it.
//!
//! The API enqueues a [`MailJob`](crate::features::mail::outbox::MailJob) that names only the message kind
//! and the user id. The worker (`backend-api worker`) reads the stream through a
//! consumer group, re-reads the account from MySQL, mints any one-time token, renders
//! the message and sends it over SMTP. Failed deliveries stay pending and are retried
//! after a pause; a message that exhausts its attempts moves to a dead-letter stream.
//!
//! Neither email addresses nor raw tokens are written to Redis or to logs.

// The producer half gains its callers (signup and recovery) in AUTH-13 (#39).
#[allow(dead_code)]
pub(crate) mod outbox;
pub(crate) mod queue;
pub(crate) mod sender;
pub(crate) mod templates;
pub(crate) mod worker;
