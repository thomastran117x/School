//! Response bodies of the user endpoints.

use sea_orm::{ActiveEnum, prelude::Uuid};
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::{
    extract::rules,
    features::auth::identity::{IdentityProvider, SignInMethods, UserAccount},
};

/// Body of `GET /api/users/me/sign-in-methods`.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct SignInMethodsResponse {
    /// Whether the account has a password.
    pub password: bool,
    /// Linked providers, oldest first.
    pub identities: Vec<LinkedIdentityResponse>,
}

/// One linked provider. The provider's subject is never exposed.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct LinkedIdentityResponse {
    /// `google` or `microsoft`, the same slug as the sign-in routes.
    pub provider: &'static str,
    /// When it was linked, RFC 3339 in UTC.
    pub linked_at: String,
}

impl From<SignInMethods> for SignInMethodsResponse {
    fn from(methods: SignInMethods) -> Self {
        Self {
            password: methods.has_password,
            identities: methods
                .identities
                .into_iter()
                .map(|identity| LinkedIdentityResponse {
                    provider: match identity.provider {
                        IdentityProvider::Google => "google",
                        IdentityProvider::Microsoft => "microsoft",
                    },
                    linked_at: identity.linked_at.and_utc().to_rfc3339(),
                })
                .collect(),
        }
    }
}

/// Body of `DELETE /api/users/me`.
///
/// `acknowledged` must be `true`: the client confirms the user read the
/// consequences. It is not proof of identity; that is the step-up marker.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct DeleteAccountRequest {
    /// Must be `true`.
    #[validate(custom(function = "must_be_true"))]
    pub acknowledged: bool,
}

/// Rejects an unchecked acknowledgement.
fn must_be_true(value: &bool) -> Result<(), validator::ValidationError> {
    if *value {
        Ok(())
    } else {
        Err(validator::ValidationError::new("acknowledgement_required")
            .with_message("the consequences of deletion must be acknowledged".into()))
    }
}

/// Body of `PATCH /api/users/me`.
///
/// The allow-list of editable fields. Unknown fields, including `role`, `email`,
/// `account_status` and `password`, are rejected with `422 unknown_field`, so a
/// client can never mass-assign privileged attributes. An absent field is left
/// unchanged.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct UpdateProfileRequest {
    /// New display name; stored trimmed.
    #[validate(
        length(min = 1, max = rules::MAX_NAME_LEN),
        custom(function = "rules::not_blank")
    )]
    pub display_name: Option<String>,
}

/// Body of `GET /api/users/me`: the fields a user may see about themselves.
///
/// Credential material, account status and deletion timestamps are never
/// included.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct CurrentUser {
    /// Account id.
    pub id: Uuid,
    /// Email address as entered.
    pub email: Option<String>,
    /// Display name.
    pub display_name: String,
    /// `STUDENT`, `INSTRUCTOR` or `ADMIN`.
    pub role: String,
    /// Whether the email address has been verified.
    pub email_verified: bool,
    /// Account creation time, RFC 3339 in UTC.
    pub created_at: String,
}

impl From<UserAccount> for CurrentUser {
    fn from(account: UserAccount) -> Self {
        Self {
            id: account.id,
            email: account.email,
            display_name: account.display_name,
            role: account.role.to_value(),
            email_verified: account.email_verified,
            created_at: account.created_at.and_utc().to_rfc3339(),
        }
    }
}
