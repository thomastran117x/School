//! The `course_join_codes` table: the live join code of a course, encrypted.

use sea_orm::entity::prelude::*;

/// The one live join code of a course. No column holds the code in clear text.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "course_join_codes")]
pub struct Model {
    /// The course the code opens.
    #[sea_orm(primary_key, auto_increment = false)]
    pub course_id: Uuid,
    /// HMAC-SHA-256 of the code, used for lookup.
    #[sea_orm(column_type = "Binary(32)")]
    pub code_digest: Vec<u8>,
    /// AES-GCM nonce of `ciphertext`.
    #[sea_orm(column_type = "Binary(12)")]
    pub nonce: Vec<u8>,
    /// The code under AES-256-GCM, bound to `course_id`.
    #[sea_orm(column_type = "VarBinary(StringLen::N(64))")]
    pub ciphertext: Vec<u8>,
    /// When the code stops working (UTC); `None` means it does not expire.
    pub expires_at: Option<DateTime>,
    /// The manager who created the code.
    pub created_by_user_id: Uuid,
    /// When the code was created or last replaced (UTC).
    pub created_at: DateTime,
}

/// This entity is only ever read and written by course or digest.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
