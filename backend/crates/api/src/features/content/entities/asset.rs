//! Read-only projection of file metadata. Object keys never enter this feature.

use sea_orm::{QueryFilter, Select, entity::prelude::*};

/// Only the columns needed for authorization and attachment.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "file_assets")]
pub struct Model {
    /// Opaque asset identifier.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Owning course.
    pub course_id: Uuid,
    /// Authenticated uploader.
    pub owner_user_id: Uuid,
    /// Only COURSE_MATERIAL may be attached here.
    pub purpose: String,
    /// Authoritative server-side scan state.
    pub status: String,
    /// Optional UTC expiry.
    pub expires_at: Option<DateTime>,
}

/// No navigation to private storage.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}

/// The same eligibility predicate guards attachment, publication and student reads.
pub fn eligible(course: Uuid) -> Select<Entity> {
    Entity::find()
        .filter(Column::CourseId.eq(course))
        .filter(Column::Purpose.eq("COURSE_MATERIAL"))
        .filter(Column::Status.eq("CLEAN"))
        .filter(
            Column::ExpiresAt
                .is_null()
                .or(Expr::col(Column::ExpiresAt).gt(Expr::cust("UTC_TIMESTAMP(6)"))),
        )
}
