//! Adds the global `INSTRUCTOR` account role and the role-change audit table.
//!
//! The global role only controls who may create courses; teaching rights inside a
//! course come from `course_memberships`. `account_role_changes` is append-only:
//! the API writes one row per actual change in the same transaction as the
//! change. Both user references `RESTRICT`, so the trail outlives account
//! deletion (which keeps a tombstone row).
//!
//! Rolling back demotes every instructor to `STUDENT`, because the narrower
//! constraint cannot hold the value, and drops the audit trail.

use sea_orm_migration::prelude::*;

/// Widens `ck_users_role` and creates `account_role_changes`.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let connection = manager.get_connection();
        connection
            .execute_unprepared(
                "ALTER TABLE `users` DROP CHECK `ck_users_role`, ADD CONSTRAINT `ck_users_role` CHECK (`role` IN ('STUDENT', 'INSTRUCTOR', 'ADMIN'))",
            )
            .await?;
        connection
            .execute_unprepared(
                r#"
                CREATE TABLE `account_role_changes` (
                    `id` BINARY(16) NOT NULL,
                    `user_id` BINARY(16) NOT NULL,
                    `actor_user_id` BINARY(16) NOT NULL,
                    `old_role` VARCHAR(16) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
                    `new_role` VARCHAR(16) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
                    `created_at` DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
                    CONSTRAINT `pk_account_role_changes` PRIMARY KEY (`id`),
                    INDEX `idx_account_role_changes_user_created` (`user_id`, `created_at`),
                    INDEX `idx_account_role_changes_actor_created` (`actor_user_id`, `created_at`),
                    CONSTRAINT `fk_account_role_changes_user` FOREIGN KEY (`user_id`) REFERENCES `users` (`id`) ON UPDATE RESTRICT ON DELETE RESTRICT,
                    CONSTRAINT `fk_account_role_changes_actor` FOREIGN KEY (`actor_user_id`) REFERENCES `users` (`id`) ON UPDATE RESTRICT ON DELETE RESTRICT,
                    CONSTRAINT `ck_account_role_changes_roles` CHECK (`old_role` IN ('STUDENT', 'INSTRUCTOR', 'ADMIN') AND `new_role` IN ('STUDENT', 'INSTRUCTOR', 'ADMIN') AND `old_role` <> `new_role`)
                ) ENGINE=InnoDB
                "#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let connection = manager.get_connection();
        connection
            .execute_unprepared("DROP TABLE `account_role_changes`")
            .await?;
        connection
            .execute_unprepared("UPDATE `users` SET `role` = 'STUDENT' WHERE `role` = 'INSTRUCTOR'")
            .await?;
        connection
            .execute_unprepared(
                "ALTER TABLE `users` DROP CHECK `ck_users_role`, ADD CONSTRAINT `ck_users_role` CHECK (`role` IN ('STUDENT', 'ADMIN'))",
            )
            .await?;

        Ok(())
    }
}
