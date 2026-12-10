//! Request and response bodies of the authentication endpoints.
//!
//! Request DTOs reject unknown fields, so a client cannot smuggle `role`,
//! `account_status` or similar attributes into signup. Neither request bodies
//! (passwords) nor [`TokenResponse`] (access token) derive `Debug`.

use std::borrow::Cow;

use sea_orm::{ActiveEnum, prelude::Uuid};
use serde::{Deserialize, Serialize};
use validator::{Validate, ValidationError};

use super::{
    identity::{EmailAddress, UserAccount},
    password,
    service::Session,
};
use crate::extract::rules;

/// Upper bound on a submitted login password, in characters. Higher than the
/// signup policy maximum so a policy change never locks out existing users.
const MAX_LOGIN_PASSWORD_CHARS: u64 = 1_024;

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

/// Longest accepted one-time token. Real tokens are 43 characters; anything
/// longer is rejected before a datastore is touched.
const MAX_TOKEN_CHARS: u64 = 128;

/// Body of `POST /api/auth/verify-email`.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct VerifyEmailRequest {
    /// The token from the verification link's fragment.
    #[validate(length(min = 1, max = MAX_TOKEN_CHARS))]
    pub token: String,
}

/// Body of `POST /api/auth/resend-verification` and `POST /api/auth/forgot-password`.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct EmailRequest {
    /// Email address; matched case-insensitively.
    #[validate(custom(function = "valid_email"))]
    pub email: String,
}

/// Body of `POST /api/auth/reset-password`.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct ResetPasswordRequest {
    /// The token from the reset link's fragment.
    #[validate(length(min = 1, max = MAX_TOKEN_CHARS))]
    pub token: String,
    /// New plaintext password checked against the password policy.
    #[validate(custom(function = "password::validate_policy"))]
    pub password: String,
}

/// Body of a `202 Accepted` response to a request that names an address.
///
/// It is identical whether or not the address belongs to an account.
#[derive(Debug, Serialize)]
pub struct RequestAccepted {
    /// Always `accepted`.
    pub status: &'static str,
}

impl RequestAccepted {
    /// The single acknowledgement.
    pub const ACCEPTED: Self = Self { status: "accepted" };
}

/// Body of `POST /api/auth/reauthenticate`.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct ReauthenticateRequest {
    /// The signed-in account's current password.
    #[validate(length(min = 1, max = MAX_LOGIN_PASSWORD_CHARS))]
    pub password: String,
}

/// Body of `POST /api/auth/login`.
///
/// The password is checked only for presence and size here; the signup policy
/// is not reapplied, so accounts created under an older policy can still sign in.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    /// Email address; matched case-insensitively.
    #[validate(custom(function = "valid_email"))]
    pub email: String,
    /// Plaintext password.
    #[validate(length(min = 1, max = MAX_LOGIN_PASSWORD_CHARS))]
    pub password: String,
}

/// Body of a successful login or refresh.
///
/// The refresh token is never part of the body; it travels only in the
/// HttpOnly cookie.
#[derive(Serialize)]
pub struct TokenResponse {
    /// Compact JWT for the `Authorization: Bearer` header. Keep it in memory only.
    pub access_token: String,
    /// Always `Bearer`.
    pub token_type: &'static str,
    /// Access-token lifetime in seconds.
    pub expires_in: u64,
    /// The signed-in user.
    pub user: UserSummary,
}

impl From<&Session> for TokenResponse {
    fn from(session: &Session) -> Self {
        Self {
            access_token: session.access_token.token.clone(),
            token_type: "Bearer",
            expires_in: session.access_token.expires_in.as_secs(),
            user: UserSummary::from(&session.account),
        }
    }
}

/// The client-visible fields of a signed-in user.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct UserSummary {
    /// Account id.
    pub id: Uuid,
    /// Email address as entered.
    pub email: Option<String>,
    /// Display name.
    pub display_name: String,
    /// `STUDENT` or `ADMIN`; the frontend uses it only to choose a landing page.
    pub role: String,
    /// Whether the email address has been verified.
    pub email_verified: bool,
}

impl From<&UserAccount> for UserSummary {
    fn from(account: &UserAccount) -> Self {
        Self {
            id: account.id,
            email: account.email.clone(),
            display_name: account.display_name.clone(),
            role: account.role.to_value(),
            email_verified: account.email_verified,
        }
    }
}

/// Validator adapter for [`EmailAddress::parse`].
fn valid_email(email: &str) -> Result<(), ValidationError> {
    EmailAddress::parse(email).map(|_| ()).map_err(|_| {
        ValidationError::new("email").with_message(Cow::Borrowed("must be a valid email address"))
    })
}
