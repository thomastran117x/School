//! Adds the per-user session version that ties refresh sessions to a password.
//!
//! Replacing a password increments the version in the same transaction. A refresh
//! session remembers the version it was opened with and is refused once they
//! differ, so a sign-in racing a password reset cannot outlive it.

use sea_orm_migration::prelude::*;

/// Adds `users.session_version`.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE `users` ADD COLUMN `session_version` INT UNSIGNED NOT NULL DEFAULT 0",
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE `users` DROP COLUMN `session_version`")
            .await?;

        Ok(())
    }
}
