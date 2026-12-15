#!/usr/bin/env bash
# Verifies the complete migration lifecycle against the current Compose MySQL service.

set -Eeuo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BACKEND_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
cd "${BACKEND_DIR}"

# Single-quoted so the PHC `$` separators are not expanded by Bash.
ARGON2ID_HASH='$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNo'
BCRYPT_HASH='$2b$12$abcdefghijklmnopqrstuuK1Zb5n2a6m0uS4r7nWQh3x9yJvP2Gq'

mysql_query() {
    docker compose exec -T --env "MYSQL_PWD=${MYSQL_PASSWORD:-app}" mysql mysql \
        --user="${MYSQL_USER:-app}" \
        --database="${MYSQL_DATABASE:-app}" \
        --batch \
        --skip-column-names \
        --execute "$1"
}

assert_scalar() {
    local description=$1
    local expected=$2
    local query=$3
    local actual

    actual="$(mysql_query "${query}")"
    if [[ "${actual}" != "${expected}" ]]; then
        echo "Expected ${description} to be '${expected}', got '${actual}'." >&2
        return 1
    fi
}

assert_index_candidate() {
    local description=$1
    local index=$2
    local query=$3

    if ! mysql_query "EXPLAIN ${query}" | grep -q "${index}"; then
        echo "Expected ${description} to be able to use ${index}." >&2
        return 1
    fi
}

expect_rejected() {
    local description=$1
    local statement=$2

    if mysql_query "${statement}" >/dev/null 2>&1; then
        echo "Expected MySQL to reject ${description}." >&2
        return 1
    fi
}

DOMAIN_TABLES="'users', 'local_credentials', 'external_identities', 'courses', 'course_memberships', 'account_role_changes', 'course_join_codes', 'course_modules', 'course_materials', 'course_announcements', 'file_assets'"

assert_schema_contract() {
    assert_scalar \
        "the number of domain tables" \
        "11" \
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name IN (${DOMAIN_TABLES});"

    assert_scalar \
        "binary UUID columns" \
        "13" \
        "SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = DATABASE() AND data_type = 'binary' AND character_maximum_length = 16 AND CONCAT(table_name, '.', column_name) IN ('users.id', 'local_credentials.user_id', 'external_identities.id', 'external_identities.user_id', 'courses.id', 'courses.owner_user_id', 'course_memberships.course_id', 'course_memberships.user_id', 'account_role_changes.id', 'account_role_changes.user_id', 'account_role_changes.actor_user_id', 'course_join_codes.course_id', 'course_join_codes.created_by_user_id');"

    assert_scalar \
        "join code columns (no clear-text code)" \
        "ciphertext,code_digest,course_id,created_at,created_by_user_id,expires_at,nonce" \
        "SELECT GROUP_CONCAT(column_name ORDER BY column_name) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'course_join_codes';"

    assert_scalar \
        "password hash columns (only in local_credentials)" \
        "local_credentials" \
        "SELECT GROUP_CONCAT(table_name) FROM information_schema.columns WHERE table_schema = DATABASE() AND column_name = 'password_hash';"

    assert_scalar \
        "the default session version" \
        "int unsigned NO 0" \
        "SELECT CONCAT_WS(' ', column_type, is_nullable, column_default) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'users' AND column_name = 'session_version';"

    assert_scalar \
        "the default course version" \
        "int unsigned NO 0" \
        "SELECT CONCAT_WS(' ', column_type, is_nullable, column_default) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'courses' AND column_name = 'version';"

    assert_scalar \
        "audit-preserving foreign keys" \
        "7" \
        "SELECT COUNT(*) FROM information_schema.referential_constraints WHERE constraint_schema = DATABASE() AND constraint_name IN ('fk_courses_owner', 'fk_course_memberships_course', 'fk_course_memberships_user', 'fk_account_role_changes_user', 'fk_account_role_changes_actor', 'fk_course_join_codes_course', 'fk_course_join_codes_creator') AND update_rule = 'RESTRICT' AND delete_rule = 'RESTRICT';"

    assert_scalar \
        "auth-only cascading foreign keys" \
        "2" \
        "SELECT COUNT(*) FROM information_schema.referential_constraints WHERE constraint_schema = DATABASE() AND constraint_name IN ('fk_external_identities_user', 'fk_local_credentials_user') AND update_rule = 'RESTRICT' AND delete_rule = 'CASCADE';"

    assert_scalar \
        "all foreign keys" \
        "17" \
        "SELECT COUNT(*) FROM information_schema.referential_constraints WHERE constraint_schema = DATABASE();"

    assert_scalar \
        "named check constraints" \
        "20" \
        "SELECT COUNT(*) FROM information_schema.table_constraints WHERE constraint_schema = DATABASE() AND constraint_type = 'CHECK' AND constraint_name IN ('ck_users_role', 'ck_users_account_status', 'ck_users_deleted_state', 'ck_users_deletion_requested', 'ck_users_email_presence', 'ck_users_verification_state', 'ck_local_credentials_algorithm', 'ck_local_credentials_hash_format', 'ck_external_identities_provider', 'ck_external_identities_subject_not_empty', 'ck_external_identities_tenant', 'ck_courses_status', 'ck_courses_title_not_blank', 'ck_courses_code_not_blank', 'ck_courses_term_not_blank', 'ck_courses_description_length', 'ck_courses_published_state', 'ck_courses_archived_state', 'ck_course_memberships_role', 'ck_account_role_changes_roles');"

    assert_scalar \
        "domain uniqueness constraints" \
        "5" \
        "SELECT COUNT(*) FROM information_schema.table_constraints WHERE constraint_schema = DATABASE() AND constraint_type = 'UNIQUE' AND constraint_name IN ('uq_users_normalized_email', 'uq_external_identities_provider_subject', 'uq_external_identities_user_provider', 'uq_courses_owner_code_term', 'uq_course_join_codes_digest');"

    assert_scalar \
        "query indexes" \
        "7" \
        "SELECT COUNT(DISTINCT index_name) FROM information_schema.statistics WHERE table_schema = DATABASE() AND index_name IN ('idx_users_deletion_queue', 'idx_courses_owner_status', 'idx_courses_status_created_at', 'idx_course_memberships_user_role_created', 'idx_course_memberships_course_role_created', 'idx_account_role_changes_user_created', 'idx_account_role_changes_actor_created');"

    assert_scalar "content UUIDs and references" "8" \
        "SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = DATABASE() AND column_type = 'binary(16)' AND CONCAT(table_name, '.', column_name) IN ('course_modules.id', 'course_modules.course_id', 'course_materials.id', 'course_materials.module_id', 'course_materials.file_id', 'course_announcements.id', 'course_announcements.course_id', 'course_announcements.author_user_id');"
    assert_scalar "restrictive content foreign keys" "8" \
        "SELECT COUNT(*) FROM information_schema.referential_constraints WHERE constraint_schema = DATABASE() AND constraint_name IN ('fk_modules_course', 'fk_materials_module', 'fk_announcements_course', 'fk_announcements_author', 'fk_assets_owner', 'fk_assets_course', 'fk_materials_asset', 'fk_materials_scope') AND update_rule = 'RESTRICT' AND delete_rule = 'RESTRICT';"
    assert_scalar "ordered content indexes" \
        "idx_announcements_author=author_user_id;idx_announcements_feed=course_id,visibility,published_at,id;idx_materials_asset=file_course_id,file_id;idx_materials_scope=file_course_id,module_id;idx_materials_visible=module_id,visibility,position;idx_modules_visible=course_id,visibility,position;uq_materials_position=module_id,position;uq_modules_position=course_id,position;uq_modules_scope=course_id,id" \
        "SELECT GROUP_CONCAT(entry ORDER BY entry SEPARATOR ';') FROM (SELECT CONCAT(index_name, '=', GROUP_CONCAT(column_name ORDER BY seq_in_index)) AS entry FROM information_schema.statistics WHERE table_schema = DATABASE() AND table_name IN ('course_modules', 'course_materials', 'course_announcements') AND index_name <> 'PRIMARY' GROUP BY index_name) AS indexes;"

    # One role per user and course: the primary key is exactly (course_id, user_id).
    assert_scalar \
        "course membership key and index columns" \
        "idx_course_memberships_course_role_created=course_id,role,created_at;idx_course_memberships_user_role_created=user_id,role,created_at;PRIMARY=course_id,user_id" \
        "SELECT GROUP_CONCAT(entry ORDER BY entry SEPARATOR ';') FROM (SELECT CONCAT(index_name, '=', GROUP_CONCAT(column_name ORDER BY seq_in_index)) AS entry FROM information_schema.statistics WHERE table_schema = DATABASE() AND table_name = 'course_memberships' GROUP BY index_name) AS indexes;"
    assert_scalar \
        "course membership role default" \
        "NULL" \
        "SELECT COALESCE(column_default, 'NULL') FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'course_memberships' AND column_name = 'role';"
}

assert_content_contract() {
    # Dedicated parents without unrelated references, so only the content FKs
    # can prevent deletion. The second course also reuses position zero.
    local course="UNHEX('00000000000070008000000000000081')"
    local other="UNHEX('00000000000070008000000000000082')"
    local author="UNHEX('00000000000070008000000000000083')"
    local first="UNHEX('00000000000070008000000000000084')"
    local second="UNHEX('00000000000070008000000000000085')"
    local missing="UNHEX('00000000000070008000000000000099')"
    mysql_query "
        INSERT INTO users (id, display_name, email, normalized_email)
            VALUES ($author, 'Author', 'author@example.com', 'author@example.com');
        INSERT INTO courses (id, owner_user_id, title, description) VALUES
            ($course, UNHEX('00000000000070008000000000000002'), 'One', ''),
            ($other, UNHEX('00000000000070008000000000000002'), 'Two', '');
        INSERT INTO course_modules (id, course_id, title, position) VALUES
            ($second, $course, 'Second', 5), ($first, $course, 'First', 0),
            (UUID_TO_BIN(UUID()), $other, 'Other', 0);
        INSERT INTO course_materials (id, module_id, title, position, material_type, body, link_url, file_id) VALUES
            (UUID_TO_BIN(UUID()), $first, 'Link', 4, 'LINK', NULL, 'https://example.org/', NULL),
            (UUID_TO_BIN(UUID()), $first, 'Text', 0, 'TEXT', 'Some text', NULL, NULL),
            (UUID_TO_BIN(UUID()), $second, 'File', 0, 'FILE', NULL, NULL, UUID_TO_BIN(UUID()));
        INSERT INTO course_announcements (id, course_id, author_user_id, title, body)
            VALUES (UUID_TO_BIN(UUID()), $course, $author, 'News', 'Message');
    "
    assert_scalar "module ordering" "First,Second" \
        "SELECT GROUP_CONCAT(title ORDER BY position) FROM course_modules WHERE course_id = $course;"
    assert_scalar "material ordering" "Text,Link" \
        "SELECT GROUP_CONCAT(title ORDER BY position) FROM course_materials WHERE module_id = $first;"
    assert_scalar "default draft visibility" "DRAFT:DRAFT:DRAFT" \
        "SELECT CONCAT_WS(':', m.visibility, t.visibility, a.visibility) FROM course_modules m JOIN course_materials t ON t.module_id=m.id JOIN course_announcements a ON a.course_id=m.course_id WHERE m.id=$first AND t.position=0;"

    local modules="UPDATE course_modules SET"
    local materials="UPDATE course_materials SET"
    local posts="UPDATE course_announcements SET"
    local text_row="WHERE module_id=$first AND position=0"
    expect_rejected "duplicate module position" "$modules position=5 WHERE id=$first;"
    expect_rejected "duplicate material position" "$materials position=4 $text_row;"
    expect_rejected "negative module position" "$modules position=-1 WHERE id=$first;"
    expect_rejected "negative material position" "$materials position=-1 $text_row;"
    expect_rejected "unknown module course" "$modules course_id=$missing WHERE id=$first;"
    expect_rejected "unknown material parent" "$materials module_id=$missing $text_row;"
    expect_rejected "unknown announcement course" "$posts course_id=$missing WHERE course_id=$course;"
    expect_rejected "unknown author" "$posts author_user_id=$missing WHERE course_id=$course;"
    expect_rejected "invalid module visibility" "$modules visibility='draft' WHERE id=$first;"
    expect_rejected "invalid material visibility" "$materials visibility='PRIVATE' $text_row;"
    expect_rejected "invalid announcement visibility" "$posts visibility='OTHER' WHERE course_id=$course;"
    expect_rejected "blank module title" "$modules title='  ' WHERE id=$first;"
    expect_rejected "oversized title" "$materials title=REPEAT('a',201) $text_row;"
    expect_rejected "blank announcement title" "$posts title=' ' WHERE course_id=$course;"
    expect_rejected "blank announcement body" "$posts body=CHAR(9) WHERE course_id=$course;"
    expect_rejected "oversized announcement" "$posts body=REPEAT('x',10001) WHERE course_id=$course;"
    expect_rejected "draft with a publication timestamp" "$posts published_at=UTC_TIMESTAMP(6) WHERE course_id=$course;"
    expect_rejected "published without a timestamp" "$posts visibility='PUBLISHED' WHERE course_id=$course;"
    expect_rejected "unknown material type" "$materials material_type='OTHER' $text_row;"
    expect_rejected "missing text" "$materials body=NULL $text_row;"
    expect_rejected "blank text" "$materials body='  ' $text_row;"
    expect_rejected "oversized text" "$materials body=REPEAT('x',10001) $text_row;"
    expect_rejected "mixed text and file" "$materials file_id=$author $text_row;"
    expect_rejected "mixed text and link" "$materials body='Text' WHERE module_id=$first AND position=4;"
    expect_rejected "unsafe link" "$materials link_url='javascript:alert(1)' WHERE module_id=$first AND position=4;"
    expect_rejected "missing link" "$materials link_url=NULL WHERE module_id=$first AND position=4;"
    expect_rejected "missing file" "$materials file_id=NULL WHERE module_id=$second;"
    expect_rejected "publishing a file" "$materials visibility='PUBLISHED' WHERE module_id=$second;"
    mysql_query "INSERT INTO file_assets (id, course_id, owner_user_id, purpose, display_name, private_object_key)
        VALUES ($author, $course, $author, 'COURSE_MATERIAL', 'Notes', 'private-one'),
               ($other, $other, $author, 'COURSE_MATERIAL', 'Other', 'private-two');"
    expect_rejected "clean without verified metadata" "UPDATE file_assets SET status='CLEAN' WHERE id=$author;"
    expect_rejected "cross-course file" "$materials file_course_id=$course, file_id=$other WHERE module_id=$second;"
    expect_rejected "wrong module scope" "$materials file_course_id=$other, file_id=$other WHERE module_id=$second;"
    mysql_query "UPDATE file_assets SET status='CLEAN',size_bytes=1,sha256=UNHEX(SHA2('a',256)),detected_mime='text/plain' WHERE id=$author;
        $materials file_course_id=$course, file_id=$author, visibility='PUBLISHED' WHERE module_id=$second;"
    expect_rejected "deleting an attached file" "DELETE FROM file_assets WHERE id=$author;"
    expect_rejected "deleting a populated module" "DELETE FROM course_modules WHERE id=$first;"
    expect_rejected "deleting a course with only modules" "DELETE FROM courses WHERE id=$other;"
    expect_rejected "deleting a referenced author" "DELETE FROM users WHERE id=$author;"
    mysql_query "
        UPDATE users SET account_status='DELETED', deletion_requested_at=UTC_TIMESTAMP(6), deleted_at=UTC_TIMESTAMP(6),
            email=NULL, normalized_email=NULL, display_name='Deleted user' WHERE id=$author;
        DELETE FROM course_materials WHERE module_id IN ($first, $second);
        DELETE FROM file_assets WHERE owner_user_id=$author;
        DELETE FROM course_modules WHERE course_id=$course;
    "
    assert_scalar "post retained after author anonymization and module removal" "1" \
        "SELECT COUNT(*) FROM course_announcements WHERE author_user_id=$author AND course_id=$course;"
    expect_rejected "deleting a course with only announcements" "DELETE FROM courses WHERE id=$course;"
    mysql_query "DELETE FROM course_announcements WHERE course_id=$course; DELETE FROM courses WHERE id=$course;"
}

assert_data_contract() {
    mysql_query "
        INSERT INTO users (id, email, normalized_email, display_name)
        VALUES (UNHEX('00000000000070008000000000000001'), 'Student@Example.com', 'student@example.com', 'Student');
        INSERT INTO local_credentials (user_id, password_hash)
        VALUES (UNHEX('00000000000070008000000000000001'), '${ARGON2ID_HASH}');
        INSERT INTO users (id, email, normalized_email, display_name, role, account_status, email_verified_at)
        VALUES (UNHEX('00000000000070008000000000000002'), 'admin@example.com', 'admin@example.com', 'Administrator', 'ADMIN', 'ACTIVE', CURRENT_TIMESTAMP(6));
        INSERT INTO external_identities (id, user_id, provider, provider_subject)
        VALUES (UNHEX('00000000000070008000000000000011'), UNHEX('00000000000070008000000000000001'), 'GOOGLE', 'CaseSensitiveSubject');
        INSERT INTO courses (id, owner_user_id, title, code, term, description)
        VALUES (UNHEX('00000000000070008000000000000021'), UNHEX('00000000000070008000000000000002'), 'Introduction to Computing', 'CSC101', 'Fall 2030', 'Foundational computing course');

        -- An OAuth-only account linked to two providers, one of them reusing a subject string.
        INSERT INTO users (id, email, normalized_email, display_name, account_status, email_verified_at)
        VALUES (UNHEX('00000000000070008000000000000007'), 'oauth@example.com', 'oauth@example.com', 'OAuth Only', 'ACTIVE', CURRENT_TIMESTAMP(6));
        INSERT INTO external_identities (id, user_id, provider, provider_subject)
        VALUES (UNHEX('00000000000070008000000000000014'), UNHEX('00000000000070008000000000000007'), 'GOOGLE', 'oauth-google-subject');
        INSERT INTO external_identities (id, user_id, provider, provider_subject, tenant_id)
        VALUES (UNHEX('00000000000070008000000000000015'), UNHEX('00000000000070008000000000000007'), 'MICROSOFT', 'CaseSensitiveSubject', '9188040d-6c67-4c5b-b112-36a304b66dad');

        -- Two anonymized tombstones may both have NULL emails.
        INSERT INTO users (id, display_name, account_status, email_verified_at, deletion_requested_at, deleted_at)
        VALUES (UNHEX('00000000000070008000000000000008'), 'Deleted user', 'DELETED', CURRENT_TIMESTAMP(6), CURRENT_TIMESTAMP(6), CURRENT_TIMESTAMP(6));
        INSERT INTO users (id, display_name, account_status, deletion_requested_at, deleted_at)
        VALUES (UNHEX('00000000000070008000000000000009'), 'Deleted user', 'DELETED', CURRENT_TIMESTAMP(6), CURRENT_TIMESTAMP(6));

        -- An account awaiting deletion keeps its email until anonymization.
        INSERT INTO users (id, email, normalized_email, display_name, account_status, email_verified_at, deletion_requested_at)
        VALUES (UNHEX('0000000000007000800000000000000A'), 'leaving@example.com', 'leaving@example.com', 'Leaving', 'PENDING_DELETION', CURRENT_TIMESTAMP(6), CURRENT_TIMESTAMP(6));

        -- An unreferenced account whose auth rows are removed by a hard purge.
        INSERT INTO users (id, email, normalized_email, display_name)
        VALUES (UNHEX('0000000000007000800000000000000B'), 'purge@example.com', 'purge@example.com', 'Purge Me');
        INSERT INTO local_credentials (user_id, password_hash)
        VALUES (UNHEX('0000000000007000800000000000000B'), '${ARGON2ID_HASH}');
        INSERT INTO external_identities (id, user_id, provider, provider_subject)
        VALUES (UNHEX('00000000000070008000000000000016'), UNHEX('0000000000007000800000000000000B'), 'GOOGLE', 'purge-subject');

        -- Course uniqueness is per owner: another owner may reuse a code and term,
        -- courses without a code are unconstrained, and a code may repeat across terms.
        INSERT INTO courses (id, owner_user_id, title, code, term, description)
        VALUES (UNHEX('00000000000070008000000000000061'), UNHEX('00000000000070008000000000000001'), 'Parallel Section', 'CSC101', 'Fall 2030', '');
        INSERT INTO courses (id, owner_user_id, title, description)
        VALUES (UNHEX('00000000000070008000000000000062'), UNHEX('00000000000070008000000000000002'), 'Uncoded A', '');
        INSERT INTO courses (id, owner_user_id, title, description)
        VALUES (UNHEX('00000000000070008000000000000063'), UNHEX('00000000000070008000000000000002'), 'Uncoded B', '');
        INSERT INTO courses (id, owner_user_id, title, code, term, description)
        VALUES (UNHEX('00000000000070008000000000000064'), UNHEX('00000000000070008000000000000002'), 'Next Offering', 'CSC101', 'Winter 2031', '');
        INSERT INTO courses (id, owner_user_id, title, code, description)
        VALUES (UNHEX('00000000000070008000000000000065'), UNHEX('00000000000070008000000000000002'), 'Termless', 'MAT200', '');
        INSERT INTO courses (id, owner_user_id, title, description)
        VALUES (UNHEX('00000000000070008000000000000066'), UNHEX('00000000000070008000000000000007'), 'Owned by OAuth user', REPEAT('d', 10000));

        -- Every owner is an instructor member, as the course store guarantees. Course
        -- roles are independent of global roles: the global STUDENT (user 1) teaches
        -- course 61 and takes course 21, and the global ADMIN (user 2) has no role
        -- in course 61. A tombstone and an account awaiting deletion keep memberships.
        INSERT INTO course_memberships (course_id, user_id, role)
        SELECT id, owner_user_id, 'INSTRUCTOR' FROM courses;
        INSERT INTO course_memberships (course_id, user_id, role) VALUES
            (UNHEX('00000000000070008000000000000021'), UNHEX('00000000000070008000000000000001'), 'STUDENT'),
            (UNHEX('00000000000070008000000000000021'), UNHEX('00000000000070008000000000000008'), 'STUDENT'),
            (UNHEX('00000000000070008000000000000064'), UNHEX('0000000000007000800000000000000A'), 'STUDENT');
    "

    assert_scalar \
        "user defaults" \
        "STUDENT:UNVERIFIED" \
        "SELECT CONCAT(role, ':', account_status) FROM users WHERE id = UNHEX('00000000000070008000000000000001');"
    assert_scalar \
        "local credential algorithm default" \
        "ARGON2ID" \
        "SELECT password_algorithm FROM local_credentials WHERE user_id = UNHEX('00000000000070008000000000000001');"
    assert_scalar \
        "credentials of the OAuth-only account" \
        "0" \
        "SELECT COUNT(*) FROM local_credentials WHERE user_id = UNHEX('00000000000070008000000000000007');"
    assert_scalar \
        "providers linked to the OAuth-only account" \
        "GOOGLE,MICROSOFT" \
        "SELECT GROUP_CONCAT(provider ORDER BY provider) FROM external_identities WHERE user_id = UNHEX('00000000000070008000000000000007');"
    assert_scalar \
        "anonymized tombstones" \
        "2" \
        "SELECT COUNT(*) FROM users WHERE account_status = 'DELETED' AND email IS NULL AND normalized_email IS NULL;"
    assert_scalar \
        "course lifecycle defaults" \
        "DRAFT:1:1" \
        "SELECT CONCAT(status, ':', published_at IS NULL, ':', archived_at IS NULL) FROM courses WHERE id = UNHEX('00000000000070008000000000000021');"
    assert_scalar \
        "courses sharing CSC101 across owners and terms" \
        "3" \
        "SELECT COUNT(*) FROM courses WHERE code = 'csc101';"
    assert_scalar \
        "course owners holding an instructor membership" \
        "7:0" \
        "SELECT CONCAT(COUNT(*), ':', SUM(m.user_id IS NULL)) FROM courses c LEFT JOIN course_memberships m ON m.course_id = c.id AND m.user_id = c.owner_user_id AND m.role = 'INSTRUCTOR';"
    assert_scalar \
        "global and course roles of the global student" \
        "STUDENT:INSTRUCTOR,STUDENT:STUDENT" \
        "SELECT GROUP_CONCAT(CONCAT(u.role, ':', m.role) ORDER BY m.role) FROM course_memberships m JOIN users u ON u.id = m.user_id WHERE m.user_id = UNHEX('00000000000070008000000000000001');"
    assert_scalar \
        "course roles of the global admin in a course it does not belong to" \
        "0" \
        "SELECT COUNT(*) FROM course_memberships WHERE course_id = UNHEX('00000000000070008000000000000061') AND user_id = UNHEX('00000000000070008000000000000002');"
    assert_scalar \
        "membership creation time default" \
        "1" \
        "SELECT TIMESTAMPDIFF(SECOND, created_at, CURRENT_TIMESTAMP(6)) BETWEEN 0 AND 600 FROM course_memberships WHERE course_id = UNHEX('00000000000070008000000000000021') AND user_id = UNHEX('00000000000070008000000000000001');"

    # My Courses, rosters, and authorization can each be served by an index. These
    # run with fixtures present so the primary-key lookup is not optimized away.
    assert_index_candidate \
        "a My Courses listing" \
        "idx_course_memberships_user_role_created" \
        "SELECT course_id FROM course_memberships WHERE user_id = UNHEX('00000000000070008000000000000001') AND role = 'STUDENT' ORDER BY created_at;"
    assert_index_candidate \
        "an instructor roster" \
        "idx_course_memberships_course_role_created" \
        "SELECT user_id FROM course_memberships WHERE course_id = UNHEX('00000000000070008000000000000021') AND role = 'INSTRUCTOR' ORDER BY created_at;"
    assert_index_candidate \
        "a membership authorization lookup" \
        "PRIMARY" \
        "SELECT role FROM course_memberships WHERE course_id = UNHEX('00000000000070008000000000000021') AND user_id = UNHEX('00000000000070008000000000000001');"

    # Users and lifecycle.
    expect_rejected \
        "a duplicate normalized email" \
        "INSERT INTO users (id, email, normalized_email, display_name) VALUES (UNHEX('00000000000070008000000000000003'), 'duplicate@example.com', 'student@example.com', 'Duplicate');"
    expect_rejected \
        "an invalid user role" \
        "INSERT INTO users (id, email, normalized_email, display_name, role) VALUES (UNHEX('00000000000070008000000000000004'), 'role@example.com', 'role@example.com', 'Invalid Role', 'SUPERUSER');"
    expect_rejected \
        "a non-canonical user role" \
        "INSERT INTO users (id, email, normalized_email, display_name, role) VALUES (UNHEX('00000000000070008000000000000004'), 'role@example.com', 'role@example.com', 'Invalid Role', 'admin');"
    expect_rejected \
        "a non-canonical account status" \
        "INSERT INTO users (id, email, normalized_email, display_name, account_status) VALUES (UNHEX('00000000000070008000000000000006'), 'status@example.com', 'status@example.com', 'Invalid Status', 'active');"
    expect_rejected \
        "an inconsistent deleted account" \
        "INSERT INTO users (id, email, normalized_email, display_name, account_status, deletion_requested_at) VALUES (UNHEX('00000000000070008000000000000005'), 'deleted@example.com', 'deleted@example.com', 'Deleted', 'DELETED', CURRENT_TIMESTAMP(6));"
    expect_rejected \
        "an active account without a verified email" \
        "INSERT INTO users (id, email, normalized_email, display_name, account_status) VALUES (UNHEX('00000000000070008000000000000050'), 'unverified@example.com', 'unverified@example.com', 'Unverified', 'ACTIVE');"
    expect_rejected \
        "an unverified account with a verification time" \
        "INSERT INTO users (id, email, normalized_email, display_name, email_verified_at) VALUES (UNHEX('00000000000070008000000000000051'), 'verified@example.com', 'verified@example.com', 'Verified', CURRENT_TIMESTAMP(6));"
    expect_rejected \
        "a pending deletion without a request time" \
        "INSERT INTO users (id, email, normalized_email, display_name, account_status, email_verified_at) VALUES (UNHEX('00000000000070008000000000000052'), 'pending@example.com', 'pending@example.com', 'Pending', 'PENDING_DELETION', CURRENT_TIMESTAMP(6));"
    expect_rejected \
        "a deletion request time on an active account" \
        "INSERT INTO users (id, email, normalized_email, display_name, account_status, email_verified_at, deletion_requested_at) VALUES (UNHEX('00000000000070008000000000000053'), 'requested@example.com', 'requested@example.com', 'Requested', 'ACTIVE', CURRENT_TIMESTAMP(6), CURRENT_TIMESTAMP(6));"
    expect_rejected \
        "a live account without an email" \
        "INSERT INTO users (id, display_name, account_status, email_verified_at) VALUES (UNHEX('00000000000070008000000000000054'), 'No Email', 'ACTIVE', CURRENT_TIMESTAMP(6));"
    expect_rejected \
        "an email without a normalized email" \
        "INSERT INTO users (id, email, display_name, account_status, deletion_requested_at, deleted_at) VALUES (UNHEX('00000000000070008000000000000055'), 'half@example.com', 'Half', 'DELETED', CURRENT_TIMESTAMP(6), CURRENT_TIMESTAMP(6));"

    # Global instructor role and its audit trail.
    mysql_query "
        UPDATE users SET role = 'INSTRUCTOR' WHERE id = UNHEX('00000000000070008000000000000007');
        INSERT INTO account_role_changes (id, user_id, actor_user_id, old_role, new_role)
        VALUES (UNHEX('00000000000070008000000000000081'), UNHEX('00000000000070008000000000000007'), UNHEX('00000000000070008000000000000002'), 'STUDENT', 'INSTRUCTOR');
    "
    expect_rejected \
        "a role change to the same role" \
        "INSERT INTO account_role_changes (id, user_id, actor_user_id, old_role, new_role) VALUES (UNHEX('00000000000070008000000000000082'), UNHEX('00000000000070008000000000000007'), UNHEX('00000000000070008000000000000002'), 'STUDENT', 'STUDENT');"
    expect_rejected \
        "a role change to an unknown role" \
        "INSERT INTO account_role_changes (id, user_id, actor_user_id, old_role, new_role) VALUES (UNHEX('00000000000070008000000000000082'), UNHEX('00000000000070008000000000000007'), UNHEX('00000000000070008000000000000002'), 'STUDENT', 'OWNER');"
    expect_rejected \
        "a role change by an unknown actor" \
        "INSERT INTO account_role_changes (id, user_id, actor_user_id, old_role, new_role) VALUES (UNHEX('00000000000070008000000000000082'), UNHEX('00000000000070008000000000000007'), UNHEX('00000000000070008000000000000099'), 'STUDENT', 'INSTRUCTOR');"

    # Local credentials.
    expect_rejected \
        "a second credential for one user" \
        "INSERT INTO local_credentials (user_id, password_hash) VALUES (UNHEX('00000000000070008000000000000001'), '${ARGON2ID_HASH}');"
    expect_rejected \
        "a credential for an unknown user" \
        "INSERT INTO local_credentials (user_id, password_hash) VALUES (UNHEX('00000000000070008000000000000099'), '${ARGON2ID_HASH}');"
    expect_rejected \
        "a plaintext password" \
        "INSERT INTO local_credentials (user_id, password_hash) VALUES (UNHEX('00000000000070008000000000000002'), 'correct horse battery staple');"
    expect_rejected \
        "a non-Argon2id hash" \
        "INSERT INTO local_credentials (user_id, password_hash) VALUES (UNHEX('00000000000070008000000000000002'), '${BCRYPT_HASH}');"
    expect_rejected \
        "an unknown password algorithm" \
        "INSERT INTO local_credentials (user_id, password_hash, password_algorithm) VALUES (UNHEX('00000000000070008000000000000002'), '${BCRYPT_HASH}', 'BCRYPT');"
    expect_rejected \
        "a NULL password hash" \
        "INSERT INTO local_credentials (user_id, password_hash) VALUES (UNHEX('00000000000070008000000000000002'), NULL);"

    # External identities.
    expect_rejected \
        "a duplicate provider subject" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject) VALUES (UNHEX('00000000000070008000000000000012'), UNHEX('00000000000070008000000000000002'), 'GOOGLE', 'CaseSensitiveSubject');"
    expect_rejected \
        "a second identity from the same provider for one user" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject) VALUES (UNHEX('00000000000070008000000000000017'), UNHEX('00000000000070008000000000000001'), 'GOOGLE', 'another-google-subject');"
    expect_rejected \
        "an external identity for an unknown user" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject) VALUES (UNHEX('00000000000070008000000000000013'), UNHEX('00000000000070008000000000000099'), 'GOOGLE', 'unknown-user');"
    expect_rejected \
        "a non-canonical provider" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject) VALUES (UNHEX('00000000000070008000000000000018'), UNHEX('00000000000070008000000000000002'), 'google', 'lowercase-provider');"
    expect_rejected \
        "an unsupported provider" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject) VALUES (UNHEX('00000000000070008000000000000018'), UNHEX('00000000000070008000000000000002'), 'GITHUB', 'github-subject');"
    expect_rejected \
        "an empty provider subject" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject) VALUES (UNHEX('00000000000070008000000000000018'), UNHEX('00000000000070008000000000000002'), 'GOOGLE', '');"
    expect_rejected \
        "a NULL provider subject" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject) VALUES (UNHEX('00000000000070008000000000000018'), UNHEX('00000000000070008000000000000002'), 'GOOGLE', NULL);"
    expect_rejected \
        "a tenant on a Google identity" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject, tenant_id) VALUES (UNHEX('00000000000070008000000000000018'), UNHEX('00000000000070008000000000000002'), 'GOOGLE', 'tenant-subject', 'some-tenant');"
    expect_rejected \
        "an empty Microsoft tenant" \
        "INSERT INTO external_identities (id, user_id, provider, provider_subject, tenant_id) VALUES (UNHEX('00000000000070008000000000000018'), UNHEX('00000000000070008000000000000002'), 'MICROSOFT', 'tenant-subject', '');"

    # Courses.
    expect_rejected \
        "an owner reusing a course code and term case-insensitively" \
        "INSERT INTO courses (id, owner_user_id, title, code, term, description) VALUES (UNHEX('00000000000070008000000000000070'), UNHEX('00000000000070008000000000000002'), 'Duplicate', 'csc101', 'fall 2030', '');"
    expect_rejected \
        "an owner reusing a course code without a term" \
        "INSERT INTO courses (id, owner_user_id, title, code, description) VALUES (UNHEX('00000000000070008000000000000071'), UNHEX('00000000000070008000000000000002'), 'Duplicate', 'mat200', '');"
    expect_rejected \
        "a course for an unknown owner" \
        "INSERT INTO courses (id, owner_user_id, title, description) VALUES (UNHEX('00000000000070008000000000000072'), UNHEX('00000000000070008000000000000099'), 'Orphan', '');"
    expect_rejected \
        "an empty course title" \
        "INSERT INTO courses (id, owner_user_id, title, description) VALUES (UNHEX('00000000000070008000000000000073'), UNHEX('00000000000070008000000000000002'), '', '');"
    expect_rejected \
        "a whitespace-only course title" \
        "INSERT INTO courses (id, owner_user_id, title, description) VALUES (UNHEX('00000000000070008000000000000073'), UNHEX('00000000000070008000000000000002'), '   ', '');"
    expect_rejected \
        "an over-long course title" \
        "INSERT INTO courses (id, owner_user_id, title, description) VALUES (UNHEX('00000000000070008000000000000073'), UNHEX('00000000000070008000000000000002'), REPEAT('t', 201), '');"
    expect_rejected \
        "a whitespace-only course code" \
        "INSERT INTO courses (id, owner_user_id, title, code, description) VALUES (UNHEX('00000000000070008000000000000074'), UNHEX('00000000000070008000000000000002'), 'Blank Code', '  ', '');"
    expect_rejected \
        "an empty course term" \
        "INSERT INTO courses (id, owner_user_id, title, term, description) VALUES (UNHEX('00000000000070008000000000000075'), UNHEX('00000000000070008000000000000002'), 'Blank Term', '', '');"
    expect_rejected \
        "an over-long course description" \
        "INSERT INTO courses (id, owner_user_id, title, description) VALUES (UNHEX('00000000000070008000000000000076'), UNHEX('00000000000070008000000000000002'), 'Long', REPEAT('d', 10001));"
    expect_rejected \
        "an invalid course status" \
        "INSERT INTO courses (id, owner_user_id, title, description, status) VALUES (UNHEX('00000000000070008000000000000077'), UNHEX('00000000000070008000000000000002'), 'Bad Status', '', 'DELETED');"
    expect_rejected \
        "a non-canonical course status" \
        "INSERT INTO courses (id, owner_user_id, title, description, status) VALUES (UNHEX('00000000000070008000000000000077'), UNHEX('00000000000070008000000000000002'), 'Bad Status', '', 'draft');"
    expect_rejected \
        "a published course without a publication time" \
        "UPDATE courses SET status = 'PUBLISHED' WHERE id = UNHEX('00000000000070008000000000000062');"
    expect_rejected \
        "a draft course with a publication time" \
        "UPDATE courses SET published_at = CURRENT_TIMESTAMP(6) WHERE id = UNHEX('00000000000070008000000000000062');"
    expect_rejected \
        "an archived course without an archive time" \
        "UPDATE courses SET status = 'ARCHIVED' WHERE id = UNHEX('00000000000070008000000000000062');"
    expect_rejected \
        "an archive time on a course that is not archived" \
        "UPDATE courses SET archived_at = CURRENT_TIMESTAMP(6) WHERE id = UNHEX('00000000000070008000000000000062');"
    expect_rejected \
        "a direct write to the generated term key" \
        "INSERT INTO courses (id, owner_user_id, title, description, term_key) VALUES (UNHEX('00000000000070008000000000000078'), UNHEX('00000000000070008000000000000002'), 'Term Key', '', 'x');"

    # Publishing, archiving, and restoring are status changes that keep history.
    mysql_query "
        UPDATE courses SET status = 'PUBLISHED', published_at = CURRENT_TIMESTAMP(6) WHERE id = UNHEX('00000000000070008000000000000021');
        UPDATE courses SET status = 'ARCHIVED', archived_at = CURRENT_TIMESTAMP(6) WHERE id = UNHEX('00000000000070008000000000000021');
        UPDATE courses SET status = 'ARCHIVED', archived_at = CURRENT_TIMESTAMP(6) WHERE id = UNHEX('00000000000070008000000000000064');
    "
    assert_scalar \
        "memberships of an archived course" \
        "ARCHIVED:3" \
        "SELECT CONCAT(c.status, ':', COUNT(m.user_id)) FROM courses c LEFT JOIN course_memberships m ON m.course_id = c.id WHERE c.id = UNHEX('00000000000070008000000000000021') GROUP BY c.id, c.status;"
    mysql_query "UPDATE courses SET status = 'PUBLISHED', archived_at = NULL WHERE id = UNHEX('00000000000070008000000000000021');"
    assert_scalar \
        "a restored course keeps its first publication time" \
        "PUBLISHED:0:1" \
        "SELECT CONCAT(status, ':', published_at IS NULL, ':', archived_at IS NULL) FROM courses WHERE id = UNHEX('00000000000070008000000000000021');"
    expect_rejected \
        "an owner reusing an archived course's code and term" \
        "INSERT INTO courses (id, owner_user_id, title, code, term, description) VALUES (UNHEX('00000000000070008000000000000079'), UNHEX('00000000000070008000000000000002'), 'Reuse', 'CSC101', 'Winter 2031', '');"
    assert_scalar \
        "memberships of a restored course" \
        "3" \
        "SELECT COUNT(*) FROM course_memberships WHERE course_id = UNHEX('00000000000070008000000000000021');"

    # Course memberships.
    expect_rejected \
        "a duplicate membership with the same role" \
        "INSERT INTO course_memberships (course_id, user_id, role) VALUES (UNHEX('00000000000070008000000000000021'), UNHEX('00000000000070008000000000000001'), 'STUDENT');"
    expect_rejected \
        "a second membership with a different role" \
        "INSERT INTO course_memberships (course_id, user_id, role) VALUES (UNHEX('00000000000070008000000000000021'), UNHEX('00000000000070008000000000000001'), 'INSTRUCTOR');"
    expect_rejected \
        "a membership of an unknown course" \
        "INSERT INTO course_memberships (course_id, user_id, role) VALUES (UNHEX('00000000000070008000000000000099'), UNHEX('00000000000070008000000000000001'), 'STUDENT');"
    expect_rejected \
        "a membership for an unknown user" \
        "INSERT INTO course_memberships (course_id, user_id, role) VALUES (UNHEX('00000000000070008000000000000021'), UNHEX('00000000000070008000000000000099'), 'STUDENT');"
    expect_rejected \
        "an unsupported course role" \
        "INSERT INTO course_memberships (course_id, user_id, role) VALUES (UNHEX('00000000000070008000000000000062'), UNHEX('00000000000070008000000000000001'), 'TA');"
    expect_rejected \
        "a non-canonical course role" \
        "INSERT INTO course_memberships (course_id, user_id, role) VALUES (UNHEX('00000000000070008000000000000062'), UNHEX('00000000000070008000000000000001'), 'student');"
    expect_rejected \
        "a global account role used as a course role" \
        "INSERT INTO course_memberships (course_id, user_id, role) VALUES (UNHEX('00000000000070008000000000000062'), UNHEX('00000000000070008000000000000001'), 'ADMIN');"
    expect_rejected \
        "a NULL course role" \
        "INSERT INTO course_memberships (course_id, user_id, role) VALUES (UNHEX('00000000000070008000000000000062'), UNHEX('00000000000070008000000000000001'), NULL);"
    expect_rejected \
        "a membership without a role" \
        "INSERT INTO course_memberships (course_id, user_id) VALUES (UNHEX('00000000000070008000000000000062'), UNHEX('00000000000070008000000000000001'));"
    expect_rejected \
        "moving a membership to an unknown course" \
        "UPDATE course_memberships SET course_id = UNHEX('00000000000070008000000000000099') WHERE course_id = UNHEX('00000000000070008000000000000021') AND user_id = UNHEX('00000000000070008000000000000001');"
    expect_rejected \
        "moving a membership to an unknown user" \
        "UPDATE course_memberships SET user_id = UNHEX('00000000000070008000000000000099') WHERE course_id = UNHEX('00000000000070008000000000000021') AND user_id = UNHEX('00000000000070008000000000000001');"
    expect_rejected \
        "changing a referenced course id" \
        "UPDATE courses SET id = UNHEX('00000000000070008000000000000098') WHERE id = UNHEX('00000000000070008000000000000066');"

    # Join codes: one per course, and one course per code.
    mysql_query "
        INSERT INTO course_join_codes (course_id, code_digest, nonce, ciphertext, created_by_user_id)
        VALUES (UNHEX('00000000000070008000000000000021'), REPEAT('a', 32), REPEAT('n', 12), REPEAT('c', 28), UNHEX('00000000000070008000000000000002'));
    "
    expect_rejected \
        "a second join code for one course" \
        "INSERT INTO course_join_codes (course_id, code_digest, nonce, ciphertext, created_by_user_id) VALUES (UNHEX('00000000000070008000000000000021'), REPEAT('b', 32), REPEAT('n', 12), REPEAT('c', 28), UNHEX('00000000000070008000000000000002'));"
    expect_rejected \
        "one join code for two courses" \
        "INSERT INTO course_join_codes (course_id, code_digest, nonce, ciphertext, created_by_user_id) VALUES (UNHEX('00000000000070008000000000000062'), REPEAT('a', 32), REPEAT('n', 12), REPEAT('c', 28), UNHEX('00000000000070008000000000000002'));"
    expect_rejected \
        "a join code for an unknown course" \
        "INSERT INTO course_join_codes (course_id, code_digest, nonce, ciphertext, created_by_user_id) VALUES (UNHEX('00000000000070008000000000000099'), REPEAT('b', 32), REPEAT('n', 12), REPEAT('c', 28), UNHEX('00000000000070008000000000000002'));"

    # Deletion and foreign-key integrity.
    expect_rejected \
        "hard deletion of a referenced student" \
        "DELETE FROM users WHERE id = UNHEX('00000000000070008000000000000001');"
    assert_scalar \
        "auth rows of a referenced student after a refused deletion" \
        "1:1" \
        "SELECT CONCAT((SELECT COUNT(*) FROM local_credentials WHERE user_id = UNHEX('00000000000070008000000000000001')), ':', (SELECT COUNT(*) FROM external_identities WHERE user_id = UNHEX('00000000000070008000000000000001')));"
    expect_rejected \
        "changing a referenced user id" \
        "UPDATE users SET id = UNHEX('00000000000070008000000000000098') WHERE id = UNHEX('00000000000070008000000000000007');"
    expect_rejected \
        "hard deletion of a user who owns a course" \
        "DELETE FROM users WHERE id = UNHEX('00000000000070008000000000000007');"
    assert_scalar \
        "identities of a course owner after a refused deletion" \
        "2" \
        "SELECT COUNT(*) FROM external_identities WHERE user_id = UNHEX('00000000000070008000000000000007');"
    expect_rejected \
        "changing a course owner to an unknown user" \
        "UPDATE courses SET owner_user_id = UNHEX('00000000000070008000000000000099') WHERE id = UNHEX('00000000000070008000000000000066');"
    expect_rejected \
        "hard deletion of a referenced course" \
        "DELETE FROM courses WHERE id = UNHEX('00000000000070008000000000000021');"
    expect_rejected \
        "hard deletion of a course whose only member is its owner" \
        "DELETE FROM courses WHERE id = UNHEX('00000000000070008000000000000062');"
    expect_rejected \
        "hard deletion of a tombstoned member" \
        "DELETE FROM users WHERE id = UNHEX('00000000000070008000000000000008');"

    # Account changes leave course memberships intact: anonymizing a member
    # (AUTH-12) keeps the row, and a global role change does not alter course roles.
    mysql_query "
        UPDATE users SET account_status = 'DELETED', deleted_at = CURRENT_TIMESTAMP(6), email = NULL, normalized_email = NULL, display_name = 'Deleted user' WHERE id = UNHEX('0000000000007000800000000000000A');
        UPDATE users SET role = 'ADMIN' WHERE id = UNHEX('00000000000070008000000000000007');
    "
    assert_scalar \
        "the membership of an anonymized member" \
        "DELETED:STUDENT" \
        "SELECT CONCAT(u.account_status, ':', m.role) FROM course_memberships m JOIN users u ON u.id = m.user_id WHERE m.course_id = UNHEX('00000000000070008000000000000064') AND m.user_id = UNHEX('0000000000007000800000000000000A');"
    assert_scalar \
        "the course role of a member whose global role changed" \
        "ADMIN:INSTRUCTOR" \
        "SELECT CONCAT(u.role, ':', m.role) FROM course_memberships m JOIN users u ON u.id = m.user_id WHERE m.course_id = UNHEX('00000000000070008000000000000066') AND m.user_id = UNHEX('00000000000070008000000000000007');"

    mysql_query "DELETE FROM users WHERE id = UNHEX('0000000000007000800000000000000B');"
    assert_scalar \
        "auth rows left after purging an unreferenced user" \
        "0:0" \
        "SELECT CONCAT((SELECT COUNT(*) FROM local_credentials WHERE user_id = UNHEX('0000000000007000800000000000000B')), ':', (SELECT COUNT(*) FROM external_identities WHERE user_id = UNHEX('0000000000007000800000000000000B')));"
    assert_content_contract
}

echo "Applying migrations to a clean database."
cargo run --locked -p migration -- up
cargo run --locked -p migration -- status

echo "Checking upgrade with a legacy file draft."
cargo run --locked -p migration -- down --num 1
mysql_query "SET @id=UUID_TO_BIN(UUID());
    INSERT INTO users (id,display_name,email,normalized_email) VALUES (@id,'Legacy','legacy@example.com','legacy@example.com');
    INSERT INTO courses (id,owner_user_id,title,description) VALUES (@id,@id,'Legacy','');
    INSERT INTO course_modules (id,course_id,title,position) VALUES (@id,@id,'Legacy',0);
    INSERT INTO course_materials (id,module_id,title,position,material_type,file_id) VALUES (@id,@id,'Legacy',0,'FILE',@id);"
cargo run --locked -p migration -- up
assert_scalar "unbound legacy draft" "1" "SELECT COUNT(*) FROM course_materials WHERE file_id=id AND file_course_id IS NULL AND visibility='DRAFT' AND version=0;"
expect_rejected "publishing a placeholder after upgrade" "UPDATE course_materials SET visibility='PUBLISHED' WHERE file_id=id;"
mysql_query "SET @id=(SELECT id FROM users WHERE email='legacy@example.com');
    DELETE FROM course_materials WHERE id=@id; DELETE FROM course_modules WHERE id=@id;
    DELETE FROM courses WHERE id=@id; DELETE FROM users WHERE id=@id;"

echo "Confirming that reapplying migrations is a no-op."
cargo run --locked -p migration -- up

echo "Checking schema and constraint behavior."
assert_schema_contract
assert_data_contract

echo "Rolling back the instructor role demotes instructors instead of failing."
mysql_query "UPDATE users SET role = 'INSTRUCTOR' WHERE id = UNHEX('00000000000070008000000000000001');"
INSTRUCTOR_MIGRATION_STEPS=5
cargo run --locked -p migration -- down --num "${INSTRUCTOR_MIGRATION_STEPS}"
assert_scalar \
    "the role of an instructor after rolling back" \
    "STUDENT" \
    "SELECT role FROM users WHERE id = UNHEX('00000000000070008000000000000001');"
expect_rejected \
    "the instructor role after rolling back" \
    "UPDATE users SET role = 'INSTRUCTOR' WHERE id = UNHEX('00000000000070008000000000000001');"

echo "Rolling back all domain migrations."
cargo run --locked -p migration -- reset
assert_scalar \
    "domain tables after rollback" \
    "0" \
    "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name IN (${DOMAIN_TABLES});"

echo "Reapplying migrations after rollback."
cargo run --locked -p migration -- up
assert_schema_contract
assert_data_contract

echo "Migration contract tests passed."
