//! The `course_modules` table.

use sea_orm::entity::prelude::*;

use super::super::models::ContentVisibility;
use crate::features::courses::entities::course;

/// A course module.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "course_modules")]
pub struct Model {
    /// Application-generated UUIDv7.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Owning course.
    pub course_id: Uuid,
    /// Display title.
    pub title: String,
    /// Unique zero-based position within the course.
    pub position: u32,
    /// Publication state.
    pub visibility: ContentVisibility,
    /// Revision of the item, independent of sibling order.
    pub version: u32,
    /// Creation time in UTC.
    pub created_at: DateTime,
    /// Last modification in UTC.
    pub updated_at: DateTime,
}

/// Relations of this module.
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
    /// Related materials.
    #[sea_orm(has_many = "super::material::Entity")]
    Materials,
}

impl Related<course::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Course.def()
    }
}

impl Related<super::material::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Materials.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
