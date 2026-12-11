//! The `account_role_changes` table: the append-only audit trail of global roles.

use sea_orm::entity::prelude::*;

use crate::features::auth::identity::models::Role;

/// One change of one account's global role. Rows are never updated or deleted.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "account_role_changes")]
pub struct Model {
    /// Application-generated UUIDv7.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// The account whose role changed.
    pub user_id: Uuid,
    /// The administrator who changed it.
    pub actor_user_id: Uuid,
    /// Role before the change.
    pub old_role: Role,
    /// Role after the change.
    pub new_role: Role,
    /// When the change happened (UTC).
    pub created_at: DateTime,
}

/// This entity is only ever read and written by id or user.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
