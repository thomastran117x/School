//! Bind verified course resources without trusting old placeholder UUIDs.

use sea_orm_migration::prelude::*;

/// Adds independent item versions and course-scoped private asset references.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(r#"
            CREATE TABLE file_assets (
                id BINARY(16) NOT NULL PRIMARY KEY,
                course_id BINARY(16) NOT NULL,
                owner_user_id BINARY(16) NOT NULL,
                purpose VARCHAR(32) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
                display_name VARCHAR(255) NOT NULL,
                private_object_key VARBINARY(512) NOT NULL,
                size_bytes BIGINT UNSIGNED NULL,
                detected_mime VARCHAR(255) NULL,
                sha256 BINARY(32) NULL,
                status VARCHAR(16) CHARACTER SET ascii COLLATE ascii_bin NOT NULL DEFAULT 'INITIATED',
                expires_at DATETIME(6) NULL,
                created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
                updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
                CONSTRAINT uq_assets_scope UNIQUE (course_id, id),
                CONSTRAINT uq_assets_object UNIQUE (private_object_key),
                INDEX idx_assets_owner (owner_user_id, course_id),
                INDEX idx_assets_expiry (status, expires_at),
                CONSTRAINT fk_assets_course FOREIGN KEY (course_id) REFERENCES courses (id) ON UPDATE RESTRICT ON DELETE RESTRICT,
                CONSTRAINT fk_assets_owner FOREIGN KEY (owner_user_id) REFERENCES users (id) ON UPDATE RESTRICT ON DELETE RESTRICT,
                CONSTRAINT ck_assets_purpose CHECK (CAST(purpose AS BINARY) IN ('COURSE_MATERIAL', 'SUBMISSION')),
                CONSTRAINT ck_assets_status CHECK (CAST(status AS BINARY) IN ('INITIATED','UPLOADED','SCANNING','CLEAN','REJECTED','DELETED')),
                CONSTRAINT ck_assets_metadata CHECK (
                    LENGTH(private_object_key) > 0 AND REGEXP_LIKE(display_name, '[^[:space:]]')
                    AND (status <> 'CLEAN' OR (size_bytes IS NOT NULL AND sha256 IS NOT NULL
                        AND detected_mime IS NOT NULL AND REGEXP_LIKE(detected_mime, '[^[:space:]]')))
                )
            ) ENGINE=InnoDB
        "#).await?;
        db.execute_unprepared(
            r#"
            ALTER TABLE course_modules
                ADD COLUMN version INT UNSIGNED NOT NULL DEFAULT 0,
                ADD CONSTRAINT uq_modules_scope UNIQUE (course_id, id)
        "#,
        )
        .await?;
        // The same scope binds both ends. NULL is reserved for non-files and
        // pre-migration drafts whose arbitrary UUID must never become trusted.
        db.execute_unprepared(
            r#"
            ALTER TABLE course_materials
                ADD COLUMN version INT UNSIGNED NOT NULL DEFAULT 0,
                ADD COLUMN file_course_id BINARY(16) NULL,
                ADD INDEX idx_materials_asset (file_course_id, file_id),
                ADD INDEX idx_materials_scope (file_course_id, module_id),
                ADD CONSTRAINT fk_materials_asset FOREIGN KEY (file_course_id, file_id)
                    REFERENCES file_assets (course_id, id) ON DELETE RESTRICT ON UPDATE RESTRICT,
                ADD CONSTRAINT fk_materials_scope FOREIGN KEY (file_course_id, module_id)
                    REFERENCES course_modules (course_id, id) ON DELETE RESTRICT ON UPDATE RESTRICT,
                DROP CHECK ck_materials_file_draft,
                ADD CONSTRAINT ck_materials_file_scope CHECK (
                    (file_course_id IS NULL AND (material_type <> 'FILE' OR visibility = 'DRAFT'))
                    OR (file_course_id IS NOT NULL AND material_type = 'FILE')
                )
        "#,
        )
        .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(
            "UPDATE course_materials SET visibility='DRAFT' WHERE material_type='FILE'",
        )
        .await?;
        db.execute_unprepared(r#"
            ALTER TABLE course_materials
                DROP FOREIGN KEY fk_materials_asset, DROP FOREIGN KEY fk_materials_scope,
                DROP INDEX idx_materials_asset, DROP INDEX idx_materials_scope,
                DROP CHECK ck_materials_file_scope,
                DROP COLUMN file_course_id, DROP COLUMN version,
                ADD CONSTRAINT ck_materials_file_draft CHECK (material_type <> 'FILE' OR visibility = 'DRAFT')
        "#).await?;
        db.execute_unprepared(
            "ALTER TABLE course_modules DROP INDEX uq_modules_scope, DROP COLUMN version",
        )
        .await?;
        db.execute_unprepared("DROP TABLE file_assets").await?;
        Ok(())
    }
}
