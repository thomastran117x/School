//! The `course_announcements` table.

use sea_orm::entity::prelude::*;

use super::super::models::ContentVisibility;
use crate::features::auth::identity::entities::user;
use crate::features::courses::entities::course;

/// A course announcement.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "course_announcements")]
pub struct Model {
    /// Application-generated UUIDv7.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Owning course.
    pub course_id: Uuid,
    /// Original author, retained after membership removal.
    pub author_user_id: Uuid,
    /// Display title.
    pub title: String,
    /// Publication state.
    pub visibility: ContentVisibility,
    /// Plain text message.
    pub body: String,
    /// Earliest release time in UTC, absent on drafts.
    pub published_at: Option<DateTime>,
    /// Creation time in UTC.
    pub created_at: DateTime,
    /// Last modification in UTC.
    pub updated_at: DateTime,
}

/// Relations of this announcement.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    /// Related course.
    #[sea_orm(
        belongs_to = "course::Entity",
        from = "Column::CourseId",
        to = "course::Column::Id",
        on_update = "Restrict",
        on_delete = "Restrict"
    )]
    Course,
    /// Related author.
    #[sea_orm(
        belongs_to = "user::Entity",
        from = "Column::AuthorUserId",
        to = "user::Column::Id",
        on_update = "Restrict",
        on_delete = "Restrict"
    )]
    Author,
}

impl Related<course::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Course.def()
    }
}

impl Related<user::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Author.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
