//! Adds the per-course version that detects lost updates.
//!
//! Every edit and lifecycle change increments it in the same statement. An edit
//! names the version it was based on and is refused when the course has moved on,
//! so two instructors cannot silently overwrite each other.

use sea_orm_migration::prelude::*;

/// Adds `courses.version`.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE `courses` ADD COLUMN `version` INT UNSIGNED NOT NULL DEFAULT 0",
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE `courses` DROP COLUMN `version`")
            .await?;

        Ok(())
    }
}
