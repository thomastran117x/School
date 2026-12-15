//! Ordered course content and announcements. All references preserve history.

use sea_orm_migration::prelude::*;

/// Adds modules, independently publishable materials and the course feed.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(
            r#"
            CREATE TABLE course_modules (
                id BINARY(16) NOT NULL PRIMARY KEY,
                course_id BINARY(16) NOT NULL,
                title VARCHAR(200) NOT NULL,
                position INT UNSIGNED NOT NULL,
                visibility VARCHAR(16) CHARACTER SET ascii COLLATE ascii_bin NOT NULL DEFAULT 'DRAFT',
                created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
                updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
                CONSTRAINT uq_modules_position UNIQUE (course_id, position),
                INDEX idx_modules_visible (course_id, visibility, position),
                CONSTRAINT fk_modules_course FOREIGN KEY (course_id) REFERENCES courses (id) ON UPDATE RESTRICT ON DELETE RESTRICT,
                CONSTRAINT ck_modules_title CHECK (REGEXP_LIKE(title, '[^[:space:]]')),
                CONSTRAINT ck_modules_visibility CHECK (CAST(visibility AS BINARY) IN ('DRAFT', 'PUBLISHED'))
            ) ENGINE=InnoDB
            "#,
        ).await?;

        // Until file_assets and its attachment checks exist, a file can only be a draft.
        db.execute_unprepared(
            r#"
            CREATE TABLE course_materials (
                id BINARY(16) NOT NULL PRIMARY KEY,
                module_id BINARY(16) NOT NULL,
                title VARCHAR(200) NOT NULL,
                position INT UNSIGNED NOT NULL,
                visibility VARCHAR(16) CHARACTER SET ascii COLLATE ascii_bin NOT NULL DEFAULT 'DRAFT',
                material_type VARCHAR(16) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
                body TEXT NULL,
                link_url VARCHAR(2048) NULL,
                file_id BINARY(16) NULL,
                created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
                updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
                CONSTRAINT uq_materials_position UNIQUE (module_id, position),
                INDEX idx_materials_visible (module_id, visibility, position),
                CONSTRAINT fk_materials_module FOREIGN KEY (module_id) REFERENCES course_modules (id) ON UPDATE RESTRICT ON DELETE RESTRICT,
                CONSTRAINT ck_materials_title CHECK (REGEXP_LIKE(title, '[^[:space:]]')),
                CONSTRAINT ck_materials_visibility CHECK (CAST(visibility AS BINARY) IN ('DRAFT', 'PUBLISHED')),
                CONSTRAINT ck_materials_payload CHECK (
                    (CAST(material_type AS BINARY) = 'TEXT' AND body IS NOT NULL AND link_url IS NULL AND file_id IS NULL
                        AND CHAR_LENGTH(body) <= 10000 AND REGEXP_LIKE(body, '[^[:space:]]')) OR
                    (CAST(material_type AS BINARY) = 'LINK' AND body IS NULL AND link_url IS NOT NULL AND file_id IS NULL
                        AND REGEXP_LIKE(link_url, '^https?://[^[:space:]/?#]+[^[:space:]]*$', 'i')) OR
                    (CAST(material_type AS BINARY) = 'FILE' AND body IS NULL AND link_url IS NULL AND file_id IS NOT NULL)
                ),
                CONSTRAINT ck_materials_file_draft CHECK (material_type <> 'FILE' OR visibility = 'DRAFT')
            ) ENGINE=InnoDB
            "#,
        ).await?;

        db.execute_unprepared(
            r#"
            CREATE TABLE course_announcements (
                id BINARY(16) NOT NULL PRIMARY KEY,
                course_id BINARY(16) NOT NULL,
                author_user_id BINARY(16) NOT NULL,
                title VARCHAR(200) NOT NULL,
                body TEXT NOT NULL,
                visibility VARCHAR(16) CHARACTER SET ascii COLLATE ascii_bin NOT NULL DEFAULT 'DRAFT',
                published_at DATETIME(6) NULL,
                created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
                updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
                INDEX idx_announcements_feed (course_id, visibility, published_at, id),
                INDEX idx_announcements_author (author_user_id),
                CONSTRAINT fk_announcements_course FOREIGN KEY (course_id) REFERENCES courses (id) ON UPDATE RESTRICT ON DELETE RESTRICT,
                CONSTRAINT fk_announcements_author FOREIGN KEY (author_user_id) REFERENCES users (id) ON UPDATE RESTRICT ON DELETE RESTRICT,
                CONSTRAINT ck_announcements_title CHECK (REGEXP_LIKE(title, '[^[:space:]]')),
                CONSTRAINT ck_announcements_body CHECK (CHAR_LENGTH(body) <= 10000 AND REGEXP_LIKE(body, '[^[:space:]]')),
                CONSTRAINT ck_announcements_publication CHECK (
                    (CAST(visibility AS BINARY) = 'DRAFT' AND published_at IS NULL) OR
                    (CAST(visibility AS BINARY) = 'PUBLISHED' AND published_at IS NOT NULL)
                )
            ) ENGINE=InnoDB
            "#,
        ).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared("DROP TABLE course_announcements")
            .await?;
        db.execute_unprepared("DROP TABLE course_materials").await?;
        db.execute_unprepared("DROP TABLE course_modules").await?;
        Ok(())
    }
}
