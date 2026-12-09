//! Response bodies of the user endpoints.

use sea_orm::{ActiveEnum, prelude::Uuid};
use serde::Serialize;

use crate::features::auth::identity::UserAccount;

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
    /// `STUDENT` or `ADMIN`.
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
