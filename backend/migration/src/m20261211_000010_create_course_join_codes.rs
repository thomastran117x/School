//! Creates the join code of each course.
//!
//! The primary key is the course, so a course has at most one live code:
//! replacing a code overwrites the row and disabling joins deletes it. A row that
//! is gone cannot be told apart from a code that never existed.
//!
//! The code itself is never stored. `code_digest` is an HMAC-SHA-256 used to look a
//! submitted code up, and `nonce`/`ciphertext` hold it under AES-256-GCM so
//! instructors can read it again. Both keys live outside the database.

use sea_orm_migration::prelude::*;

/// Creates the `course_join_codes` table.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                r#"
                CREATE TABLE `course_join_codes` (
                    `course_id` BINARY(16) NOT NULL,
                    `code_digest` BINARY(32) NOT NULL,
                    `nonce` BINARY(12) NOT NULL,
                    `ciphertext` VARBINARY(64) NOT NULL,
                    `expires_at` DATETIME(6) NULL,
                    `created_by_user_id` BINARY(16) NOT NULL,
                    `created_at` DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
                    CONSTRAINT `pk_course_join_codes` PRIMARY KEY (`course_id`),
                    CONSTRAINT `uq_course_join_codes_digest` UNIQUE (`code_digest`),
                    INDEX `idx_course_join_codes_creator` (`created_by_user_id`),
                    CONSTRAINT `fk_course_join_codes_course` FOREIGN KEY (`course_id`) REFERENCES `courses` (`id`) ON UPDATE RESTRICT ON DELETE RESTRICT,
                    CONSTRAINT `fk_course_join_codes_creator` FOREIGN KEY (`created_by_user_id`) REFERENCES `users` (`id`) ON UPDATE RESTRICT ON DELETE RESTRICT
                ) ENGINE=InnoDB
                "#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP TABLE `course_join_codes`")
            .await?;

        Ok(())
    }
}
