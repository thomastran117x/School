//! SMTP delivery.

use async_trait::async_trait;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, MultiPart},
    transport::smtp::authentication::Credentials,
};
use thiserror::Error;

use crate::config::{MailSettings, SmtpTlsMode};

#[derive(Clone, PartialEq, Eq)]
/// A rendered message ready to send.
///
/// Its `Debug` output shows the subject only; the address and body (which may hold a
/// one-time link) are never printed.
pub(crate) struct OutgoingMail {
    /// Recipient address.
    pub to: String,
    /// Subject line.
    pub subject: String,
    /// Plain-text body.
    pub text: String,
    /// HTML body.
    pub html: String,
}

impl std::fmt::Debug for OutgoingMail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingMail")
            .field("subject", &self.subject)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
/// Classified delivery failures.
pub(crate) enum SendError {
    /// Worth retrying: connection failures, timeouts and `4xx` replies.
    #[error("transient mail delivery failure")]
    Transient,
    /// Retrying cannot help: an invalid address or a `5xx` reply.
    #[error("permanent mail delivery failure")]
    Permanent,
}

#[async_trait]
/// Sends one rendered message.
pub(crate) trait MailSender: Send + Sync {
    /// Delivers `mail` to the relay.
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendError>;
}

#[derive(Debug, Error)]
#[error("the SMTP relay configuration is invalid")]
/// The relay host or `From` mailbox could not be used. Details are omitted.
pub(crate) struct SmtpSetupError;

/// [`MailSender`] backed by an SMTP relay.
pub(crate) struct SmtpMailSender {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl SmtpMailSender {
    /// Builds a pooled SMTP transport from validated settings.
    ///
    /// # Errors
    ///
    /// Returns [`SmtpSetupError`] when the host or `from` mailbox is rejected.
    pub(crate) fn new(settings: &MailSettings, from: &str) -> Result<Self, SmtpSetupError> {
        let from = from.parse::<Mailbox>().map_err(|_| SmtpSetupError)?;
        let builder = match settings.smtp_tls {
            SmtpTlsMode::None => {
                AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&settings.smtp_host)
            }
            SmtpTlsMode::StartTls => {
                AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&settings.smtp_host)
                    .map_err(|_| SmtpSetupError)?
            }
            SmtpTlsMode::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&settings.smtp_host)
                .map_err(|_| SmtpSetupError)?,
        };
        let mut builder = builder
            .port(settings.smtp_port)
            .timeout(Some(settings.smtp_timeout));
        if let (Some(username), Some(password)) = (
            settings.smtp_username.as_ref(),
            settings.smtp_password.as_ref(),
        ) {
            builder = builder.credentials(Credentials::new(username.clone(), password.clone()));
        }
        Ok(Self {
            transport: builder.build(),
            from,
        })
    }
}

#[async_trait]
impl MailSender for SmtpMailSender {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendError> {
        let to = mail
            .to
            .parse::<Mailbox>()
            .map_err(|_| SendError::Permanent)?;
        let message = Message::builder()
            .from(self.from.clone())
            .to(to)
            .subject(mail.subject.clone())
            .multipart(MultiPart::alternative_plain_html(
                mail.text.clone(),
                mail.html.clone(),
            ))
            .map_err(|_| SendError::Permanent)?;
        match self.transport.send(message).await {
            Ok(_) => Ok(()),
            // The relay's reply text can echo the recipient, so only the class is kept.
            Err(error) if error.is_permanent() => Err(SendError::Permanent),
            Err(_) => Err(SendError::Transient),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{collections::VecDeque, sync::Mutex};

    use super::*;

    /// Sender that records messages and replays scripted failures.
    #[derive(Default)]
    pub(crate) struct FakeSender {
        /// Messages accepted, in order.
        pub sent: Mutex<Vec<OutgoingMail>>,
        /// Results returned by the next calls; `Ok` once exhausted.
        pub script: Mutex<VecDeque<Result<(), SendError>>>,
    }

    #[async_trait]
    impl MailSender for FakeSender {
        async fn send(&self, mail: &OutgoingMail) -> Result<(), SendError> {
            let result = self.script.lock().unwrap().pop_front().unwrap_or(Ok(()));
            if result.is_ok() {
                self.sent.lock().unwrap().push(mail.clone());
            }
            result
        }
    }

    #[test]
    fn debug_hides_address_and_body() {
        let mail = OutgoingMail {
            to: "ada@example.com".to_owned(),
            subject: "Verify".to_owned(),
            text: "https://school.example/verify-email#token=secret".to_owned(),
            html: "secret".to_owned(),
        };
        let debug = format!("{mail:?}");
        assert!(!debug.contains("ada@"), "{debug}");
        assert!(!debug.contains("secret"), "{debug}");
    }

    #[tokio::test]
    async fn builds_transports_for_each_tls_mode() {
        let mut settings = crate::config::Settings::for_tests().mail;
        for mode in [SmtpTlsMode::None, SmtpTlsMode::StartTls, SmtpTlsMode::Tls] {
            settings.smtp_tls = mode;
            assert!(SmtpMailSender::new(&settings, "School <no-reply@example.edu>").is_ok());
        }
        assert!(SmtpMailSender::new(&settings, "not a mailbox").is_err());
    }
}
