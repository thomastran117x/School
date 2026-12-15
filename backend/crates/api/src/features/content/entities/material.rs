//! The `course_materials` table.

use sea_orm::entity::prelude::*;

use super::super::models::{ContentVisibility, MaterialType};

/// A course material.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "course_materials")]
pub struct Model {
    /// Application-generated UUIDv7.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Owning module.
    pub module_id: Uuid,
    /// Display title.
    pub title: String,
    /// Unique zero-based position within the module.
    pub position: u32,
    /// Publication state.
    pub visibility: ContentVisibility,
    /// Selects exactly one payload column.
    pub material_type: MaterialType,
    /// Plain text for a text material.
    pub body: Option<String>,
    /// Absolute HTTP(S) URL for a link.
    pub link_url: Option<String>,
    /// Opaque draft reference pending file asset support.
    pub file_id: Option<Uuid>,
    /// Creation time in UTC.
    pub created_at: DateTime,
    /// Last modification in UTC.
    pub updated_at: DateTime,
}

/// Relations of this material.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    /// Related module.
    #[sea_orm(
        belongs_to = "super::module::Entity",
        from = "Column::ModuleId",
        to = "super::module::Column::Id",
        on_update = "Restrict",
        on_delete = "Restrict"
    )]
    Module,
}

impl Related<super::module::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Module.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
