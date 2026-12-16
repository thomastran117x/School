//! SeaORM migration registry for the backend's MySQL schema.
//!
//! Migrations are registered in dependency order and are never run implicitly by
//! the API process.
#![warn(missing_docs)]
#![warn(rustdoc::broken_intra_doc_links)]

mod m20261113_000001_create_users;
mod m20261113_000002_create_external_identities;
mod m20261113_000003_create_courses;
mod m20261113_000004_create_course_memberships;
mod m20261115_000006_create_local_credentials;
mod m20261210_000007_add_user_session_version;
mod m20261211_000008_add_instructor_role;
mod m20261211_000009_add_course_version;
mod m20261211_000010_create_course_join_codes;
mod m20261215_000011_create_course_content;
mod m20261215_000012_course_material_assets;

use async_trait::async_trait;
pub use sea_orm_migration::prelude::*;

/// Registers every schema migration known to the backend.
///
pub struct Migrator;

#[async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261113_000001_create_users::Migration),
            Box::new(m20261113_000002_create_external_identities::Migration),
            Box::new(m20261113_000003_create_courses::Migration),
            Box::new(m20261113_000004_create_course_memberships::Migration),
            Box::new(m20261115_000006_create_local_credentials::Migration),
            Box::new(m20261210_000007_add_user_session_version::Migration),
            Box::new(m20261211_000008_add_instructor_role::Migration),
            Box::new(m20261211_000009_add_course_version::Migration),
            Box::new(m20261211_000010_create_course_join_codes::Migration),
            Box::new(m20261215_000011_create_course_content::Migration),
            Box::new(m20261215_000012_course_material_assets::Migration),
        ]
    }
}
