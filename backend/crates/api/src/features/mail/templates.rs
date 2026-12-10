//! Message templates (Canadian English, plain text with an HTML alternative).
//!
//! One-time tokens travel in the URL fragment (`#token=…`). Browsers never send a
//! fragment to a server or in a `Referer`, so the token stays out of access logs.
//! The only personal data in a message is the recipient's own display name.

use std::time::Duration;

use url::Url;

use crate::config::EmailTokenSettings;

#[derive(Clone, Debug, PartialEq, Eq)]
/// A rendered subject and body pair.
pub(crate) struct Rendered {
    /// Subject line.
    pub subject: String,
    /// Plain-text body.
    pub text: String,
    /// HTML body.
    pub html: String,
}

#[derive(Clone, Debug)]
/// Builds every message the worker sends.
pub(crate) struct Templates {
    frontend: Url,
    tokens: EmailTokenSettings,
}

impl Templates {
    /// Creates templates that link to `frontend`.
    pub(crate) fn new(frontend: Url, tokens: EmailTokenSettings) -> Self {
        Self { frontend, tokens }
    }

    /// Asks the recipient to confirm their address.
    pub(crate) fn verify_email(&self, name: &str, token: &str) -> Rendered {
        let link = self.token_link("/verify-email", token);
        let expires = describe(self.tokens.verification_ttl);
        self.compose(
            "Confirm your email address",
            name,
            &[
                "Confirm your email address to finish setting up your School account.",
                &format!("This link expires in {expires} and can be used once."),
            ],
            Some(("Confirm email address", &link)),
            "If you did not create an account, you can ignore this message.",
        )
    }

    /// Sends a link that sets a new password.
    pub(crate) fn password_reset(&self, name: &str, token: &str) -> Rendered {
        let link = self.token_link("/reset-password", token);
        let expires = describe(self.tokens.password_reset_ttl);
        self.compose(
            "Reset your password",
            name,
            &[
                "We received a request to reset the password for your School account.",
                &format!(
                    "This link expires in {expires} and can be used once. Resetting \
                     your password signs you out on every device."
                ),
            ],
            Some(("Choose a new password", &link)),
            "If you did not ask to reset your password, you can ignore this message; \
             your password has not changed.",
        )
    }

    /// Tells an existing account holder that someone tried to sign up again.
    pub(crate) fn account_exists(&self, name: &str) -> Rendered {
        let login = self.page("/login");
        let forgot = self.page("/forgot-password");
        self.compose(
            "You already have a School account",
            name,
            &[
                "Someone tried to create a School account with this email address, \
                 but an account already exists.",
                &format!(
                    "If that was you, sign in instead. Forgot your password? Reset it at {forgot}"
                ),
            ],
            Some(("Sign in", &login)),
            "If it was not you, no action is needed; no new account was created.",
        )
    }

    /// Explains to a federated-only account holder how they sign in.
    pub(crate) fn oauth_only_recovery(&self, name: &str) -> Rendered {
        let login = self.page("/login");
        self.compose(
            "How to sign in to School",
            name,
            &[
                "We received a request to reset the password for your School account, \
                 but your account has no password.",
                "You sign in with Google or Microsoft. Choose the same provider you \
                 used before on the sign-in page.",
            ],
            Some(("Go to sign in", &login)),
            "If you did not make this request, you can ignore this message.",
        )
    }

    /// Returns `path` on the frontend origin with the token in the fragment.
    fn token_link(&self, path: &str, token: &str) -> String {
        let mut url = self.frontend.join(path).expect("static paths join");
        url.set_fragment(Some(&format!("token={token}")));
        url.into()
    }

    /// Returns `path` on the frontend origin.
    fn page(&self, path: &str) -> String {
        self.frontend.join(path).expect("static paths join").into()
    }

    /// Lays out a message in both formats.
    fn compose(
        &self,
        subject: &str,
        name: &str,
        paragraphs: &[&str],
        action: Option<(&str, &str)>,
        footer: &str,
    ) -> Rendered {
        let greeting = format!("Hello {},", single_line(name));
        let mut text = format!("{greeting}\n\n");
        let mut html = format!(
            "<!DOCTYPE html><html lang=\"en-CA\"><body style=\"font-family:sans-serif;\
             line-height:1.5;color:#1f2933\"><p>{}</p>",
            escape(&greeting)
        );
        for paragraph in paragraphs {
            text.push_str(paragraph);
            text.push_str("\n\n");
            html.push_str(&format!("<p>{}</p>", escape(paragraph)));
        }
        if let Some((label, link)) = action {
            text.push_str(&format!("{label}: {link}\n\n"));
            html.push_str(&format!(
                "<p><a href=\"{href}\">{label}</a></p><p style=\"font-size:0.875em\">\
                 Or paste this link into your browser:<br>{href}</p>",
                href = escape(link),
                label = escape(label),
            ));
        }
        text.push_str(footer);
        text.push_str("\n\n- School\n");
        html.push_str(&format!(
            "<p style=\"font-size:0.875em;color:#52606d\">{}</p></body></html>",
            escape(footer)
        ));
        Rendered {
            subject: subject.to_owned(),
            text,
            html,
        }
    }
}

/// Describes a token lifetime in whole hours or minutes.
fn describe(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (value, unit) = if seconds >= 3600 && seconds.is_multiple_of(3600) {
        (seconds / 3600, "hour")
    } else {
        ((seconds / 60).max(1), "minute")
    };
    if value == 1 {
        format!("1 {unit}")
    } else {
        format!("{value} {unit}s")
    }
}

/// Collapses control characters so a display name cannot inject lines.
fn single_line(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Escapes text for HTML element content and double-quoted attributes.
fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn templates() -> Templates {
        Templates::new(
            Url::parse("https://school.example.edu").unwrap(),
            EmailTokenSettings {
                verification_ttl: Duration::from_secs(86_400),
                password_reset_ttl: Duration::from_secs(1_800),
            },
        )
    }

    #[test]
    fn token_links_use_the_fragment() {
        let rendered = templates().verify_email("Ada", "tok_123");
        assert!(
            rendered
                .text
                .contains("https://school.example.edu/verify-email#token=tok_123")
        );
        assert!(rendered.text.contains("24 hours"));
        let reset = templates().password_reset("Ada", "tok_456");
        assert!(
            reset
                .html
                .contains("https://school.example.edu/reset-password#token=tok_456")
        );
        assert!(reset.text.contains("30 minutes"));
        assert!(!reset.text.contains('?'), "no token in a query string");
    }

    #[test]
    fn display_names_are_escaped_and_single_line() {
        let rendered = templates().account_exists("<b>Eve</b>\r\nBcc: x");
        assert!(rendered.html.contains("&lt;b&gt;Eve&lt;/b&gt;"));
        assert!(!rendered.html.contains("<b>Eve"));
        assert!(!rendered.text.contains('\r'));
        assert!(rendered.text.starts_with("Hello <b>Eve</b>  Bcc: x,"));
    }

    #[test]
    fn messages_without_tokens_link_to_public_pages() {
        let rendered = templates().oauth_only_recovery("Ada");
        assert!(rendered.text.contains("https://school.example.edu/login"));
        assert!(!rendered.text.contains("token="));
    }

    #[test]
    fn lifetimes_read_naturally() {
        assert_eq!(describe(Duration::from_secs(3600)), "1 hour");
        assert_eq!(describe(Duration::from_secs(7200)), "2 hours");
        assert_eq!(describe(Duration::from_secs(5400)), "90 minutes");
        assert_eq!(describe(Duration::from_secs(30)), "1 minute");
    }
}
