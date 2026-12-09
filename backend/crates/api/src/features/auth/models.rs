//! Request and response bodies of the authentication endpoints.
//!
//! Request DTOs reject unknown fields, so a client cannot smuggle `role`,
//! `account_status` or similar attributes into signup. None of them derive
//! `Debug`, because they carry passwords.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use validator::{Validate, ValidationError};

use super::{identity::EmailAddress, password};
use crate::extract::rules;

/// Body of `POST /api/auth/signup`.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct SignupRequest {
    /// Email address; trimmed and validated, case-insensitive for uniqueness.
    #[validate(custom(function = "valid_email"))]
    pub email: String,
    /// Plaintext password checked against the password policy.
    #[validate(custom(function = "password::validate_policy"))]
    pub password: String,
    /// Name shown to other users.
    #[validate(
        length(min = 1, max = rules::MAX_NAME_LEN),
        custom(function = "rules::not_blank")
    )]
    pub display_name: String,
}

/// Body of a `202 Accepted` signup response.
///
/// It is identical for new and already registered addresses.
#[derive(Debug, Serialize)]
pub struct SignupAccepted {
    /// Always `verification_pending`.
    pub status: &'static str,
}

impl SignupAccepted {
    /// The single signup acknowledgement.
    pub const PENDING: Self = Self {
        status: "verification_pending",
    };
}

/// Validator adapter for [`EmailAddress::parse`].
fn valid_email(email: &str) -> Result<(), ValidationError> {
    EmailAddress::parse(email).map(|_| ()).map_err(|_| {
        ValidationError::new("email").with_message(Cow::Borrowed("must be a valid email address"))
    })
}
