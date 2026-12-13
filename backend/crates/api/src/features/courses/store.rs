//! Transactional course and membership writes.
//!
//! These operations keep one invariant that the schema cannot express: **the
//! course owner always holds an `INSTRUCTOR` membership of the course.**
//!
//! - [`create_course`] inserts the course and the owner's membership in one
//!   transaction.
//! - [`update_course`] and [`change_status`] edit a course and move it through
//!   its lifecycle. Both increment `courses.version`.
//! - [`change_member_role`] and [`remove_member`] refuse to demote or remove the
//!   owner.
//! - [`put_join_code`], [`delete_join_code`] and [`redeem_join_code`] manage the
//!   one live join code of a course and the memberships it creates. Archiving a
//!   course deletes its code, so restoring it never reopens an old one.
//! - [`transfer_ownership`] makes the new owner an instructor before switching
//!   `courses.owner_user_id`; the previous owner stays an instructor.
//!
//! Every operation that reads the owner locks the course row (`SELECT … FOR
//! UPDATE`) first, so ownership changes and membership changes for the same
//! course are serialized. [`add_member`] needs no lock: the primary key
//! `(course_id, user_id)` decides concurrent duplicates, and exactly one insert
//! wins.
//!
//! Each function returns `Result<Result<T, MembershipError>, DbErr>` so callers
//! can run it through [`DatabaseClient::run`]: the outer error is an
//! infrastructure failure that keeps that method's deadline and sanitized error
//! contract, and the inner error is an expected domain outcome.
//!
//! [`DatabaseClient::run`]: crate::infrastructure::DatabaseClient::run

use std::fmt;

use sea_orm::{
    ActiveModelTrait,
    ActiveValue::Set,
    ColumnTrait, Condition, ConnectionTrait, DatabaseTransaction, DbErr, EntityTrait,
    FromQueryResult, IntoActiveModel, JoinType, QueryFilter, QueryOrder, QuerySelect,
    RelationTrait, SqlErr, TransactionTrait,
    prelude::{DateTime, Expr, Uuid},
    sea_query::IntoCondition,
};
use thiserror::Error;

use super::{
    CourseChanges, CourseStatus, NewCourse,
    entities::{course, course_join_code, course_membership},
    join_code::SealedCode,
    membership::{CourseRole, NewCourseMembership},
    models::now_utc,
    page::{Cursor, Page, PageRequest},
    transition_status,
};
use crate::features::auth::identity::{AccountStatus, entities::user};

/// Outer `DbErr` for infrastructure failures, inner [`MembershipError`] for
/// expected domain outcomes.
pub(crate) type StoreResult<T> = Result<Result<T, MembershipError>, DbErr>;

/// Expected, client-safe outcomes of a course or membership write.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum MembershipError {
    /// The course does not exist.
    #[error("course not found")]
    CourseNotFound,
    /// The referenced user does not exist.
    #[error("user not found")]
    UnknownUser,
    /// The referenced course or user does not exist.
    #[error("course or user not found")]
    UnknownCourseOrUser,
    /// The owner already has a course with this code in this term.
    #[error("the owner already has a course with this code and term")]
    DuplicateCourseCode,
    /// The user already holds a role in this course.
    #[error("user is already a member of this course")]
    AlreadyMember,
    /// The user holds no role in this course.
    #[error("user is not a member of this course")]
    NotMember,
    /// The change would leave the course owner without an instructor membership.
    #[error("the course owner must remain an instructor")]
    OwnerMustRemainInstructor,
    /// The edit was based on an earlier version of the course.
    #[error("the course has changed since it was read")]
    StaleVersion,
    /// The course is archived and therefore read-only.
    #[error("the course is archived")]
    CourseArchived,
    /// The course cannot move from its current state to the requested one.
    #[error("the course cannot move to the requested state")]
    InvalidTransition,
    /// Join codes exist only for published courses.
    #[error("the course is not published")]
    CourseNotPublished,
    /// Another course already uses the generated join code; generate another.
    #[error("the join code is already in use")]
    JoinCodeTaken,
    /// The join code is unknown, replaced, disabled or expired, or its course does
    /// not accept joins.
    #[error("the join code is not valid")]
    InvalidJoinCode,
}

/// Maps unique and foreign-key violations to domain errors; anything else stays a `DbErr`.
fn classify<T>(
    error: DbErr,
    on_unique: MembershipError,
    on_foreign_key: MembershipError,
) -> StoreResult<T> {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => Ok(Err(on_unique)),
        Some(SqlErr::ForeignKeyConstraintViolation(_)) => Ok(Err(on_foreign_key)),
        _ => Err(error),
    }
}

/// Rolls back `txn` and reports `outcome`.
async fn abort<T>(txn: DatabaseTransaction, outcome: StoreResult<T>) -> StoreResult<T> {
    txn.rollback().await?;
    outcome
}

/// Reads and exclusively locks a course row for the rest of the transaction.
async fn lock_course(
    txn: &DatabaseTransaction,
    course_id: Uuid,
) -> Result<Option<course::Model>, DbErr> {
    course::Entity::find_by_id(course_id)
        .lock_exclusive()
        .one(txn)
        .await
}

/// Reads and exclusively locks one membership row.
async fn lock_membership(
    txn: &DatabaseTransaction,
    course_id: Uuid,
    user_id: Uuid,
) -> Result<Option<course_membership::Model>, DbErr> {
    course_membership::Entity::find_by_id((course_id, user_id))
        .lock_exclusive()
        .one(txn)
        .await
}

/// Creates a draft course and makes its owner an `INSTRUCTOR` member, atomically.
///
/// # Errors
///
/// Domain: [`MembershipError::DuplicateCourseCode`] or
/// [`MembershipError::UnknownUser`]; nothing is written in either case.
pub async fn create_course<C>(db: &C, new_course: NewCourse) -> StoreResult<course::Model>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let course = match new_course.into_active_model().insert(&txn).await {
        Ok(course) => course,
        Err(error) => {
            let outcome = classify(
                error,
                MembershipError::DuplicateCourseCode,
                MembershipError::UnknownUser,
            );
            return abort(txn, outcome).await;
        }
    };
    let owner = NewCourseMembership::new(course.id, course.owner_user_id, CourseRole::Instructor);
    // The course was just created in this transaction, so no other membership
    // can exist yet and every failure here is an infrastructure error.
    if let Err(error) = course_membership::Entity::insert(owner.into_active_model())
        .exec_without_returning(&txn)
        .await
    {
        txn.rollback().await?;
        return Err(error);
    }
    txn.commit().await?;
    Ok(Ok(course))
}

/// Decides whether an edit based on `version` may be applied to `course` as it is
/// now.
///
/// # Errors
///
/// [`MembershipError::CourseArchived`] or [`MembershipError::StaleVersion`].
pub(super) fn check_editable(course: &course::Model, version: u32) -> Result<(), MembershipError> {
    if course.status == CourseStatus::Archived {
        Err(MembershipError::CourseArchived)
    } else if course.version != version {
        Err(MembershipError::StaleVersion)
    } else {
        Ok(())
    }
}

/// Edits a course that is still at `version`.
///
/// The check and the write share the course row lock, so of several concurrent
/// edits based on one version exactly one succeeds. An empty edit changes nothing,
/// not even the version.
///
/// # Errors
///
/// Domain: [`MembershipError::CourseNotFound`], [`MembershipError::CourseArchived`],
/// [`MembershipError::StaleVersion`] or [`MembershipError::DuplicateCourseCode`].
pub async fn update_course<C>(
    db: &C,
    course_id: Uuid,
    version: u32,
    changes: CourseChanges,
) -> StoreResult<course::Model>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let Some(course) = lock_course(&txn, course_id).await? else {
        return abort(txn, Ok(Err(MembershipError::CourseNotFound))).await;
    };
    if let Err(refusal) = check_editable(&course, version) {
        return abort(txn, Ok(Err(refusal))).await;
    }
    if changes.is_empty() {
        return abort(txn, Ok(Ok(course))).await;
    }
    match changes.apply_to(course).update(&txn).await {
        Ok(course) => {
            txn.commit().await?;
            Ok(Ok(course))
        }
        Err(error) => {
            // The owner is not edited, so no foreign key can fail here.
            let outcome = classify(
                error,
                MembershipError::DuplicateCourseCode,
                MembershipError::UnknownUser,
            );
            abort(txn, outcome).await
        }
    }
}

/// Moves a course to `target`, keeping memberships and coursework.
///
/// Transitions of one course are serialized by its row lock, so of several
/// concurrent identical requests one succeeds and the rest are refused.
///
/// # Errors
///
/// Domain: [`MembershipError::CourseNotFound`] or
/// [`MembershipError::InvalidTransition`].
pub async fn change_status<C>(
    db: &C,
    course_id: Uuid,
    target: CourseStatus,
) -> StoreResult<course::Model>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let Some(course) = lock_course(&txn, course_id).await? else {
        return abort(txn, Ok(Err(MembershipError::CourseNotFound))).await;
    };
    let Ok(update) = transition_status(&course, target, now_utc()) else {
        return abort(txn, Ok(Err(MembershipError::InvalidTransition))).await;
    };
    let course = update.update(&txn).await?;
    if target == CourseStatus::Archived {
        clear_join_code(&txn, course_id).await?;
    }
    txn.commit().await?;
    Ok(Ok(course))
}

/// Deletes the join code of a course whose row the transaction has locked.
///
/// Looks before deleting: in InnoDB, deleting a missing row would lock the gap
/// around it and could block or deadlock writes for other courses.
async fn clear_join_code(txn: &DatabaseTransaction, course_id: Uuid) -> Result<(), DbErr> {
    let code = course_join_code::Entity::find_by_id(course_id)
        .one(txn)
        .await?;
    if code.is_some() {
        course_join_code::Entity::delete_by_id(course_id)
            .exec(txn)
            .await?;
    }
    Ok(())
}

/// Reads the live join code of a course, if any.
///
/// # Errors
///
/// Returns the `DbErr` when the query fails.
pub async fn join_code<C>(db: &C, course_id: Uuid) -> Result<Option<course_join_code::Model>, DbErr>
where
    C: ConnectionTrait,
{
    course_join_code::Entity::find_by_id(course_id)
        .one(db)
        .await
}

/// Makes `sealed` the only join code of a published course, replacing any other.
///
/// # Errors
///
/// Domain: [`MembershipError::CourseNotFound`],
/// [`MembershipError::CourseNotPublished`], [`MembershipError::CourseArchived`], or
/// [`MembershipError::JoinCodeTaken`] when another course has this code.
pub async fn put_join_code<C>(
    db: &C,
    course_id: Uuid,
    sealed: SealedCode,
    expires_at: Option<DateTime>,
    actor: Uuid,
) -> StoreResult<course_join_code::Model>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let Some(course) = lock_course(&txn, course_id).await? else {
        return abort(txn, Ok(Err(MembershipError::CourseNotFound))).await;
    };
    match course.status {
        CourseStatus::Published => {}
        CourseStatus::Draft => {
            return abort(txn, Ok(Err(MembershipError::CourseNotPublished))).await;
        }
        CourseStatus::Archived => {
            return abort(txn, Ok(Err(MembershipError::CourseArchived))).await;
        }
    }
    let exists = course_join_code::Entity::find_by_id(course_id)
        .one(&txn)
        .await?
        .is_some();
    let code = course_join_code::ActiveModel {
        course_id: Set(course_id),
        code_digest: Set(sealed.digest),
        nonce: Set(sealed.nonce),
        ciphertext: Set(sealed.ciphertext),
        expires_at: Set(expires_at),
        created_by_user_id: Set(actor),
        created_at: Set(now_utc()),
    };
    let written = if exists {
        code.update(&txn).await
    } else {
        code.insert(&txn).await
    };
    match written {
        Ok(code) => {
            txn.commit().await?;
            Ok(Ok(code))
        }
        Err(error) => {
            let outcome = classify(
                error,
                MembershipError::JoinCodeTaken,
                MembershipError::UnknownUser,
            );
            abort(txn, outcome).await
        }
    }
}

/// Deletes the join code of a course. Succeeds when there is none.
///
/// # Errors
///
/// Domain: [`MembershipError::CourseNotFound`].
pub async fn delete_join_code<C>(db: &C, course_id: Uuid) -> StoreResult<()>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    if lock_course(&txn, course_id).await?.is_none() {
        return abort(txn, Ok(Err(MembershipError::CourseNotFound))).await;
    }
    clear_join_code(&txn, course_id).await?;
    txn.commit().await?;
    Ok(Ok(()))
}

/// Result of redeeming a valid join code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Redemption {
    /// The course the code opens.
    pub course_id: Uuid,
    /// The user's role: `STUDENT` for a new member, unchanged for an existing one.
    pub role: CourseRole,
    /// Whether this call created the membership.
    pub joined: bool,
}

/// Makes `user_id` a student of the course whose live join code has `digest`.
///
/// A user who is already a member keeps their role. The course row is locked
/// shared and the code is then read again with a lock, so a redemption cannot slip
/// past a concurrent replacement, disabling or archiving of the code. The
/// membership primary key decides concurrent redemptions by one user.
///
/// # Errors
///
/// Domain: [`MembershipError::InvalidJoinCode`] whatever the reason.
pub async fn redeem_join_code<C>(db: &C, digest: Vec<u8>, user_id: Uuid) -> StoreResult<Redemption>
where
    C: ConnectionTrait + TransactionTrait,
{
    let found = course_join_code::Entity::find()
        .filter(course_join_code::Column::CodeDigest.eq(digest.clone()))
        .one(db)
        .await?;
    let Some(course_id) = found.map(|code| code.course_id) else {
        return Ok(Err(MembershipError::InvalidJoinCode));
    };

    let txn = db.begin().await?;
    let course = course::Entity::find_by_id(course_id)
        .lock_shared()
        .one(&txn)
        .await?;
    let code = course_join_code::Entity::find_by_id(course_id)
        .lock_shared()
        .one(&txn)
        .await?;
    let now = now_utc();
    let accepted = course.is_some_and(|course| course.status == CourseStatus::Published)
        && code.is_some_and(|code| {
            code.code_digest == digest && code.expires_at.is_none_or(|expiry| expiry > now)
        });
    if !accepted {
        return abort(txn, Ok(Err(MembershipError::InvalidJoinCode))).await;
    }
    if let Some(role) = member_role(&txn, course_id, user_id).await? {
        return abort(
            txn,
            Ok(Ok(Redemption {
                course_id,
                role,
                joined: false,
            })),
        )
        .await;
    }
    match add_member(&txn, course_id, user_id, CourseRole::Student).await? {
        Ok(membership) => {
            txn.commit().await?;
            Ok(Ok(Redemption {
                course_id,
                role: membership.role,
                joined: true,
            }))
        }
        Err(MembershipError::AlreadyMember) => {
            // A concurrent redemption by the same user won.
            txn.rollback().await?;
            let role = member_role(db, course_id, user_id).await?;
            Ok(Ok(Redemption {
                course_id,
                role: role.unwrap_or(CourseRole::Student),
                joined: false,
            }))
        }
        Err(refusal) => abort(txn, Ok(Err(refusal))).await,
    }
}

/// Adds `user_id` to `course_id` with `role`.
///
/// Concurrent calls for the same pair are safe: exactly one succeeds and the
/// others report [`MembershipError::AlreadyMember`].
///
/// # Errors
///
/// Domain: [`MembershipError::AlreadyMember`] whatever the requested role, or
/// [`MembershipError::UnknownCourseOrUser`].
pub async fn add_member<C>(
    db: &C,
    course_id: Uuid,
    user_id: Uuid,
    role: CourseRole,
) -> StoreResult<course_membership::Model>
where
    C: ConnectionTrait,
{
    match NewCourseMembership::new(course_id, user_id, role)
        .into_active_model()
        .insert(db)
        .await
    {
        Ok(membership) => Ok(Ok(membership)),
        Err(error) => classify(
            error,
            MembershipError::AlreadyMember,
            MembershipError::UnknownCourseOrUser,
        ),
    }
}

/// Reads a course together with `user_id`'s role in it, in one query.
///
/// Returns `None` when the course does not exist, and a `None` role when the user
/// is not a member. This is the lookup behind the course guard, so it applies no
/// visibility rule itself.
///
/// # Errors
///
/// Returns the `DbErr` when the query fails.
pub async fn course_with_role<C>(
    db: &C,
    course_id: Uuid,
    user_id: Uuid,
) -> Result<Option<(course::Model, Option<CourseRole>)>, DbErr>
where
    C: ConnectionTrait,
{
    let membership_of_user =
        course::Relation::Memberships
            .def()
            .on_condition(move |_course, membership| {
                Expr::col((membership, course_membership::Column::UserId))
                    .eq(user_id)
                    .into_condition()
            });
    Ok(course::Entity::find_by_id(course_id)
        .join(JoinType::LeftJoin, membership_of_user)
        .select_also(course_membership::Entity)
        .one(db)
        .await?
        .map(|(course, membership)| (course, membership.map(|membership| membership.role))))
}

/// Optional filters of a My Courses listing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MyCoursesFilter {
    /// Only courses in which the user holds this role.
    pub role: Option<CourseRole>,
    /// Only courses in this state.
    pub status: Option<CourseStatus>,
}

/// One row of a My Courses listing. The description is left out on purpose, so a
/// page stays small.
#[derive(Clone, Debug, PartialEq, Eq, FromQueryResult)]
pub struct MyCourse {
    /// Course id.
    pub id: Uuid,
    /// Display title.
    pub title: String,
    /// Optional catalogue code.
    pub code: Option<String>,
    /// Optional academic term.
    pub term: Option<String>,
    /// Lifecycle state.
    pub status: CourseStatus,
    /// The user's role in the course.
    pub role: CourseRole,
    /// When the membership was created (UTC).
    pub joined_at: DateTime,
}

/// Lists the courses `user_id` is a member of, most recently joined first.
///
/// Ordered by `(membership.created_at, course_id)` descending, which is unique per
/// user and therefore stable. A draft is returned only to its instructors.
///
/// # Errors
///
/// Returns the `DbErr` when the query fails.
pub async fn my_courses<C>(
    db: &C,
    user_id: Uuid,
    filter: MyCoursesFilter,
    page: PageRequest,
) -> Result<Page<MyCourse>, DbErr>
where
    C: ConnectionTrait,
{
    use course_membership::Column as Membership;
    let mut query = course_membership::Entity::find()
        .select_only()
        .columns([
            course::Column::Id,
            course::Column::Title,
            course::Column::Code,
            course::Column::Term,
            course::Column::Status,
        ])
        .column(Membership::Role)
        .column_as(Membership::CreatedAt, "joined_at")
        .join(
            JoinType::InnerJoin,
            course_membership::Relation::Course.def(),
        )
        .filter(Membership::UserId.eq(user_id))
        .filter(
            Condition::any()
                .add(Membership::Role.eq(CourseRole::Instructor))
                .add(course::Column::Status.ne(CourseStatus::Draft)),
        );
    if let Some(role) = filter.role {
        query = query.filter(Membership::Role.eq(role));
    }
    if let Some(status) = filter.status {
        query = query.filter(course::Column::Status.eq(status));
    }
    if let Some(after) = page.after {
        query = query.filter(
            Condition::any()
                .add(Membership::CreatedAt.lt(after.at))
                .add(
                    Condition::all()
                        .add(Membership::CreatedAt.eq(after.at))
                        .add(Membership::CourseId.lt(after.id)),
                ),
        );
    }
    let rows = query
        .order_by_desc(Membership::CreatedAt)
        .order_by_desc(Membership::CourseId)
        .limit(page.fetch())
        .into_model::<MyCourse>()
        .all(db)
        .await?;
    Ok(page.finish(rows, |row| Cursor {
        group: 0,
        at: row.joined_at,
        id: row.id,
    }))
}

/// Reads a user's display name, including that of a deleted tombstone.
///
/// # Errors
///
/// Returns the `DbErr` when the query fails or the user does not exist.
pub async fn display_name<C>(db: &C, user_id: Uuid) -> Result<String, DbErr>
where
    C: ConnectionTrait,
{
    user::Entity::find_by_id(user_id)
        .select_only()
        .column(user::Column::DisplayName)
        .into_tuple()
        .one(db)
        .await?
        .ok_or_else(|| DbErr::RecordNotFound("course owner".to_owned()))
}

/// Returns the user's role in the course, or `None` when they are not a member.
///
/// This is the membership-authorization lookup: a primary-key point read.
///
/// # Errors
///
/// Returns the `DbErr` when the query fails.
pub async fn member_role<C>(
    db: &C,
    course_id: Uuid,
    user_id: Uuid,
) -> Result<Option<CourseRole>, DbErr>
where
    C: ConnectionTrait,
{
    Ok(course_membership::Entity::find_by_id((course_id, user_id))
        .one(db)
        .await?
        .map(|membership| membership.role))
}

/// Changes a member's role. Setting the current role is a no-op.
///
/// # Errors
///
/// Domain: [`MembershipError::CourseNotFound`], [`MembershipError::NotMember`],
/// or [`MembershipError::OwnerMustRemainInstructor`] when demoting the owner.
pub async fn change_member_role<C>(
    db: &C,
    course_id: Uuid,
    user_id: Uuid,
    role: CourseRole,
) -> StoreResult<()>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let Some(course) = lock_course(&txn, course_id).await? else {
        return abort(txn, Ok(Err(MembershipError::CourseNotFound))).await;
    };
    if course.owner_user_id == user_id && role != CourseRole::Instructor {
        return abort(txn, Ok(Err(MembershipError::OwnerMustRemainInstructor))).await;
    }
    let Some(membership) = lock_membership(&txn, course_id, user_id).await? else {
        return abort(txn, Ok(Err(MembershipError::NotMember))).await;
    };
    if membership.role != role {
        let mut update = membership.into_active_model();
        update.role = Set(role);
        update.update(&txn).await?;
    }
    txn.commit().await?;
    Ok(Ok(()))
}

/// One row of a course roster.
///
/// `Debug` omits the name and email address, which are personal data.
#[derive(Clone, PartialEq, Eq, FromQueryResult)]
pub struct RosterMember {
    /// The member's account id.
    pub user_id: Uuid,
    /// Display name.
    pub display_name: String,
    /// Email address; only managers may be shown it.
    pub email: Option<String>,
    /// Role in the course.
    pub role: CourseRole,
    /// When the membership was created (UTC).
    pub joined_at: DateTime,
}

impl fmt::Debug for RosterMember {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RosterMember")
            .field("user_id", &self.user_id)
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

/// Position of a role in the roster, which lists instructors first.
///
/// Must agree with the byte order of the stored role names, because the listing
/// orders by that indexed column.
fn roster_group(role: CourseRole) -> u8 {
    match role {
        CourseRole::Instructor => 0,
        CourseRole::Student => 1,
    }
}

/// Lists the members of a course: instructors first, then by join time.
///
/// Accounts that are deleted or awaiting deletion are left out, although their
/// memberships are kept. Ordered by `(role, created_at, user_id)`, which is unique
/// per course and served by `idx_course_memberships_course_role_created`.
///
/// # Errors
///
/// Returns the `DbErr` when the query fails.
pub async fn roster<C>(
    db: &C,
    course_id: Uuid,
    role: Option<CourseRole>,
    page: PageRequest,
) -> Result<Page<RosterMember>, DbErr>
where
    C: ConnectionTrait,
{
    use course_membership::Column as Membership;
    let mut query = course_membership::Entity::find()
        .select_only()
        .columns([Membership::UserId, Membership::Role])
        .columns([user::Column::DisplayName, user::Column::Email])
        .column_as(Membership::CreatedAt, "joined_at")
        .join(JoinType::InnerJoin, course_membership::Relation::User.def())
        .filter(Membership::CourseId.eq(course_id))
        .filter(
            user::Column::AccountStatus
                .is_not_in([AccountStatus::Deleted, AccountStatus::PendingDeletion]),
        );
    if let Some(role) = role {
        query = query.filter(Membership::Role.eq(role));
    }
    if let Some(after) = page.after {
        let same_role = if after.group == roster_group(CourseRole::Instructor) {
            CourseRole::Instructor
        } else {
            CourseRole::Student
        };
        let later_in_role = Condition::all().add(Membership::Role.eq(same_role)).add(
            Condition::any()
                .add(Membership::CreatedAt.gt(after.at))
                .add(
                    Condition::all()
                        .add(Membership::CreatedAt.eq(after.at))
                        .add(Membership::UserId.gt(after.id)),
                ),
        );
        query = query.filter(
            Condition::any()
                .add(Membership::Role.gt(same_role))
                .add(later_in_role),
        );
    }
    let rows = query
        .order_by_asc(Membership::Role)
        .order_by_asc(Membership::CreatedAt)
        .order_by_asc(Membership::UserId)
        .limit(page.fetch())
        .into_model::<RosterMember>()
        .all(db)
        .await?;
    Ok(page.finish(rows, |row| Cursor {
        group: roster_group(row.role),
        at: row.joined_at,
        id: row.user_id,
    }))
}

/// Removes a member from a course that is not archived.
///
/// An archived course is read-only history, so its memberships are frozen. The
/// owner can never be removed, which also guarantees that every course keeps at
/// least one instructor.
///
/// # Errors
///
/// Domain: [`MembershipError::CourseNotFound`], [`MembershipError::NotMember`],
/// [`MembershipError::CourseArchived`], or
/// [`MembershipError::OwnerMustRemainInstructor`] when removing the owner.
pub async fn remove_member<C>(db: &C, course_id: Uuid, user_id: Uuid) -> StoreResult<()>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let Some(course) = lock_course(&txn, course_id).await? else {
        return abort(txn, Ok(Err(MembershipError::CourseNotFound))).await;
    };
    if course.owner_user_id == user_id {
        return abort(txn, Ok(Err(MembershipError::OwnerMustRemainInstructor))).await;
    }
    if course.status == CourseStatus::Archived {
        return abort(txn, Ok(Err(MembershipError::CourseArchived))).await;
    }
    let deleted = course_membership::Entity::delete_by_id((course_id, user_id))
        .exec(&txn)
        .await?;
    if deleted.rows_affected == 0 {
        return abort(txn, Ok(Err(MembershipError::NotMember))).await;
    }
    txn.commit().await?;
    Ok(Ok(()))
}

/// Makes `new_owner_user_id` the owner of the course.
///
/// The new owner is made an `INSTRUCTOR` first: a new membership is added, or
/// an existing `STUDENT` membership is promoted. The previous owner keeps their
/// `INSTRUCTOR` membership and can then be removed separately. Transferring to
/// the current owner is a no-op.
///
/// # Errors
///
/// Domain: [`MembershipError::CourseNotFound`] or [`MembershipError::UnknownUser`].
pub async fn transfer_ownership<C>(
    db: &C,
    course_id: Uuid,
    new_owner_user_id: Uuid,
) -> StoreResult<course::Model>
where
    C: TransactionTrait,
{
    let txn = db.begin().await?;
    let Some(course) = lock_course(&txn, course_id).await? else {
        return abort(txn, Ok(Err(MembershipError::CourseNotFound))).await;
    };
    if course.owner_user_id == new_owner_user_id {
        txn.commit().await?;
        return Ok(Ok(course));
    }
    match lock_membership(&txn, course_id, new_owner_user_id).await? {
        Some(membership) if membership.role == CourseRole::Instructor => {}
        Some(membership) => {
            let mut update = membership.into_active_model();
            update.role = Set(CourseRole::Instructor);
            update.update(&txn).await?;
        }
        None => {
            let instructor =
                NewCourseMembership::new(course_id, new_owner_user_id, CourseRole::Instructor);
            if let Err(error) = course_membership::Entity::insert(instructor.into_active_model())
                .exec_without_returning(&txn)
                .await
            {
                // The course row is locked and the membership was absent, so a
                // foreign-key failure can only mean the user does not exist.
                let outcome = classify(
                    error,
                    MembershipError::AlreadyMember,
                    MembershipError::UnknownUser,
                );
                return abort(txn, outcome).await;
            }
        }
    }
    let mut update = course.into_active_model();
    update.owner_user_id = Set(new_owner_user_id);
    let course = update.update(&txn).await?;
    txn.commit().await?;
    Ok(Ok(course))
}

#[cfg(test)]
mod tests {
    mod integration {
        use std::{env, time::Duration};

        use sea_orm::{DatabaseConnection, PaginatorTrait};

        use super::super::*;
        use crate::{
            config::{DatabaseSettings, DatabaseTlsMode},
            features::auth::identity::{EmailAddress, NewStudentAccount},
            infrastructure::DatabaseClient,
        };

        async fn client() -> DatabaseClient {
            DatabaseClient::initialize(&DatabaseSettings {
                url: env::var("DATABASE_URL").expect("integration DATABASE_URL should be set"),
                min_connections: 0,
                max_connections: 24,
                connect_timeout: Duration::from_secs(2),
                acquire_timeout: Duration::from_secs(5),
                query_timeout: Duration::from_secs(15),
                tls_mode: DatabaseTlsMode::Disabled,
                tls_ca_path: None,
            })
            .await
            .expect("integration database client should initialize")
        }

        /// Runs one store operation, failing the test on an infrastructure error.
        async fn run<T, F>(client: &DatabaseClient, operation: F) -> T
        where
            T: Send,
            F: for<'a> FnOnce(
                &'a DatabaseConnection,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<T, DbErr>> + Send + 'a>,
            >,
        {
            client
                .run(operation)
                .await
                .expect("database operation should succeed")
        }

        async fn new_user(client: &DatabaseClient) -> Uuid {
            let email = format!("member-{}@example.com", Uuid::now_v7().simple());
            let email = EmailAddress::parse(&email).expect("generated email is valid");
            let user = NewStudentAccount::new(&email, "Member".to_owned()).into_active_model();
            run(client, |db| {
                Box::pin(async move { user.insert(db).await.map(|user| user.id) })
            })
            .await
        }

        async fn new_course(client: &DatabaseClient, owner: Uuid) -> course::Model {
            let new = NewCourse::new(owner, "Course", None, None, String::new()).unwrap();
            run(client, |db| Box::pin(create_course(db, new)))
                .await
                .expect("course should be created")
        }

        async fn role_of(
            client: &DatabaseClient,
            course_id: Uuid,
            user_id: Uuid,
        ) -> Option<CourseRole> {
            run(client, move |db| {
                Box::pin(member_role(db, course_id, user_id))
            })
            .await
        }

        async fn memberships_of(client: &DatabaseClient, course_id: Uuid) -> u64 {
            run(client, move |db| {
                Box::pin(
                    course_membership::Entity::find()
                        .filter(course_membership::Column::CourseId.eq(course_id))
                        .count(db),
                )
            })
            .await
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn creating_a_course_makes_the_owner_an_instructor() {
            let client = client().await;
            let owner = new_user(&client).await;

            let course = new_course(&client, owner).await;

            assert_eq!(course.owner_user_id, owner);
            assert_eq!(
                role_of(&client, course.id, owner).await,
                Some(CourseRole::Instructor)
            );
            assert_eq!(memberships_of(&client, course.id).await, 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn a_refused_course_leaves_no_course_or_membership() {
            let client = client().await;
            let owner = new_user(&client).await;
            let code = Uuid::now_v7().simple().to_string();
            let new = || {
                NewCourse::new(
                    owner,
                    "Coded",
                    Some(&code),
                    Some("Fall 2030"),
                    String::new(),
                )
                .unwrap()
            };

            let first = new();
            run(&client, |db| Box::pin(create_course(db, first)))
                .await
                .expect("first course should be created");
            let duplicate = new();
            assert_eq!(
                run(&client, |db| Box::pin(create_course(db, duplicate))).await,
                Err(MembershipError::DuplicateCourseCode)
            );
            let owned = run(&client, move |db| {
                Box::pin(
                    course::Entity::find()
                        .filter(course::Column::OwnerUserId.eq(owner))
                        .count(db),
                )
            })
            .await;
            let memberships = run(&client, move |db| {
                Box::pin(
                    course_membership::Entity::find()
                        .filter(course_membership::Column::UserId.eq(owner))
                        .count(db),
                )
            })
            .await;
            assert_eq!((owned, memberships), (1, 1));

            let orphan =
                NewCourse::new(Uuid::now_v7(), "Orphan", None, None, String::new()).unwrap();
            assert_eq!(
                run(&client, |db| Box::pin(create_course(db, orphan))).await,
                Err(MembershipError::UnknownUser)
            );
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn duplicate_and_dangling_memberships_are_refused() {
            let client = client().await;
            let owner = new_user(&client).await;
            let student = new_user(&client).await;
            let course = new_course(&client, owner).await;
            let id = course.id;

            let added = run(&client, move |db| {
                Box::pin(add_member(db, id, student, CourseRole::Student))
            })
            .await
            .expect("student should be added");
            assert_eq!(
                (added.course_id, added.user_id, added.role),
                (id, student, CourseRole::Student)
            );

            for role in [CourseRole::Student, CourseRole::Instructor] {
                assert_eq!(
                    run(&client, move |db| Box::pin(add_member(
                        db, id, student, role
                    )))
                    .await,
                    Err(MembershipError::AlreadyMember)
                );
            }
            assert_eq!(
                run(&client, move |db| Box::pin(add_member(
                    db,
                    id,
                    owner,
                    CourseRole::Student
                )))
                .await,
                Err(MembershipError::AlreadyMember)
            );
            assert_eq!(
                role_of(&client, id, owner).await,
                Some(CourseRole::Instructor)
            );

            let unknown = Uuid::now_v7();
            assert_eq!(
                run(&client, move |db| Box::pin(add_member(
                    db,
                    unknown,
                    student,
                    CourseRole::Student
                )))
                .await,
                Err(MembershipError::UnknownCourseOrUser)
            );
            assert_eq!(
                run(&client, move |db| Box::pin(add_member(
                    db,
                    id,
                    unknown,
                    CourseRole::Student
                )))
                .await,
                Err(MembershipError::UnknownCourseOrUser)
            );
            assert_eq!(role_of(&client, id, unknown).await, None);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn course_lookups_return_only_the_asking_users_role() {
            let client = client().await;
            let owner = new_user(&client).await;
            let student = new_user(&client).await;
            let stranger = new_user(&client).await;
            let id = new_course(&client, owner).await.id;
            // The student teaches another course, which must not leak into this one.
            let other = new_course(&client, student).await.id;
            run(&client, move |db| {
                Box::pin(add_member(db, id, student, CourseRole::Student))
            })
            .await
            .expect("student should be added");

            for (course_id, user_id, role) in [
                (id, owner, Some(CourseRole::Instructor)),
                (id, student, Some(CourseRole::Student)),
                (id, stranger, None),
                (other, student, Some(CourseRole::Instructor)),
                (other, owner, None),
            ] {
                let (course, found) = run(&client, move |db| {
                    Box::pin(course_with_role(db, course_id, user_id))
                })
                .await
                .expect("the course exists");
                assert_eq!((course.id, found), (course_id, role));
            }
            let unknown = Uuid::now_v7();
            assert_eq!(
                run(&client, move |db| Box::pin(course_with_role(
                    db, unknown, owner
                )))
                .await,
                None
            );
        }

        async fn set_status(
            client: &DatabaseClient,
            id: Uuid,
            status: CourseStatus,
        ) -> Result<course::Model, MembershipError> {
            run(client, move |db| Box::pin(change_status(db, id, status))).await
        }

        async fn edit(
            client: &DatabaseClient,
            id: Uuid,
            version: u32,
            changes: CourseChanges,
        ) -> Result<course::Model, MembershipError> {
            run(client, move |db| {
                Box::pin(update_course(db, id, version, changes))
            })
            .await
        }

        fn rename(title: &str) -> CourseChanges {
            CourseChanges::new(Some(title), None, None, None).unwrap()
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn edits_need_the_current_version_and_a_writable_course() {
            let client = client().await;
            let owner = new_user(&client).await;
            let id = new_course(&client, owner).await.id;

            let edited = edit(&client, id, 0, rename("Renamed")).await.unwrap();
            assert_eq!((edited.title.as_str(), edited.version), ("Renamed", 1));
            assert_eq!(
                edit(&client, id, 0, rename("Lost")).await,
                Err(MembershipError::StaleVersion)
            );
            let same = edit(&client, id, 1, CourseChanges::default()).await;
            assert_eq!(same.unwrap().version, 1, "an empty edit changes nothing");

            let archived = set_status(&client, id, CourseStatus::Archived).await;
            assert_eq!(archived.unwrap().version, 2);
            assert_eq!(
                edit(&client, id, 2, rename("History")).await,
                Err(MembershipError::CourseArchived)
            );
            assert_eq!(
                edit(&client, Uuid::now_v7(), 0, rename("Ghost")).await,
                Err(MembershipError::CourseNotFound)
            );
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn edits_cannot_reuse_the_owners_code_and_term() {
            let client = client().await;
            let owner = new_user(&client).await;
            let coded = NewCourse::new(owner, "Taken", Some("CSC101"), None, String::new());
            run(&client, |db| Box::pin(create_course(db, coded.unwrap())))
                .await
                .unwrap();
            let id = new_course(&client, owner).await.id;

            let code =
                |code| CourseChanges::new(None, Some(code), None, None).expect("valid code edit");
            assert_eq!(
                edit(&client, id, 0, code(Some("csc101"))).await,
                Err(MembershipError::DuplicateCourseCode)
            );
            let edited = edit(&client, id, 0, code(Some("CSC102"))).await.unwrap();
            assert_eq!(edited.code.as_deref(), Some("CSC102"));
            let cleared = edit(&client, id, 1, code(None)).await.unwrap();
            assert_eq!(cleared.code, None);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn concurrent_edits_of_one_version_have_exactly_one_winner() {
            let client = client().await;
            let owner = new_user(&client).await;
            let id = new_course(&client, owner).await.id;

            let attempts: Vec<_> = (0..8)
                .map(|n| {
                    let client = client.clone();
                    tokio::spawn(
                        async move { edit(&client, id, 0, rename(&format!("Edit {n}"))).await },
                    )
                })
                .collect();
            let mut winners = Vec::new();
            for attempt in attempts {
                match attempt.await.expect("task should not panic") {
                    Ok(course) => winners.push(course.title),
                    Err(error) => assert_eq!(error, MembershipError::StaleVersion),
                }
            }
            assert_eq!(winners.len(), 1);
            let (stored, _) = run(&client, move |db| Box::pin(course_with_role(db, id, owner)))
                .await
                .unwrap();
            assert_eq!((stored.title, stored.version), (winners.remove(0), 1));
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn concurrent_publications_have_exactly_one_winner_and_keep_members() {
            let client = client().await;
            let owner = new_user(&client).await;
            let student = new_user(&client).await;
            let id = new_course(&client, owner).await.id;
            run(&client, move |db| {
                Box::pin(add_member(db, id, student, CourseRole::Student))
            })
            .await
            .unwrap();

            let attempts: Vec<_> = (0..8)
                .map(|_| {
                    let client = client.clone();
                    tokio::spawn(
                        async move { set_status(&client, id, CourseStatus::Published).await },
                    )
                })
                .collect();
            let mut published = Vec::new();
            for attempt in attempts {
                match attempt.await.expect("task should not panic") {
                    Ok(course) => published.push(course),
                    Err(error) => assert_eq!(error, MembershipError::InvalidTransition),
                }
            }
            assert_eq!(published.len(), 1);
            let first_publication = published[0].published_at;
            assert!(first_publication.is_some());

            let archived = set_status(&client, id, CourseStatus::Archived).await;
            assert!(archived.unwrap().archived_at.is_some());
            let restored = set_status(&client, id, CourseStatus::Published)
                .await
                .unwrap();
            assert_eq!(restored.published_at, first_publication);
            assert_eq!(restored.archived_at, None);
            assert_eq!(
                set_status(&client, id, CourseStatus::Draft).await,
                Err(MembershipError::InvalidTransition)
            );
            assert_eq!(memberships_of(&client, id).await, 2);
        }

        async fn list(
            client: &DatabaseClient,
            user: Uuid,
            filter: MyCoursesFilter,
            page: PageRequest,
        ) -> Page<MyCourse> {
            run(client, move |db| {
                Box::pin(my_courses(db, user, filter, page))
            })
            .await
        }

        /// A sealed code whose digest is random, which is all the store looks at.
        fn sealed() -> SealedCode {
            SealedCode {
                digest: [
                    Uuid::new_v4().as_bytes().as_slice(),
                    Uuid::new_v4().as_bytes(),
                ]
                .concat(),
                nonce: vec![1; 12],
                ciphertext: vec![2; 28],
            }
        }

        /// Stores a new code for `course` and returns its digest.
        async fn issue(
            client: &DatabaseClient,
            course: Uuid,
            actor: Uuid,
            expires_at: Option<DateTime>,
        ) -> Result<Vec<u8>, MembershipError> {
            let code = sealed();
            run(client, move |db| {
                Box::pin(put_join_code(db, course, code, expires_at, actor))
            })
            .await
            .map(|code| code.code_digest)
        }

        async fn redeem(
            client: &DatabaseClient,
            digest: &[u8],
            user: Uuid,
        ) -> Result<Redemption, MembershipError> {
            let digest = digest.to_vec();
            run(client, move |db| {
                Box::pin(redeem_join_code(db, digest, user))
            })
            .await
        }

        /// A published course and its owner.
        async fn published_course(client: &DatabaseClient) -> (Uuid, Uuid) {
            let owner = new_user(client).await;
            let id = new_course(client, owner).await.id;
            set_status(client, id, CourseStatus::Published)
                .await
                .unwrap();
            (id, owner)
        }

        fn in_seconds(seconds: i64) -> Option<DateTime> {
            let at = now_utc().and_utc().timestamp() + seconds;
            sea_orm::prelude::ChronoDateTimeUtc::from_timestamp(at, 0).map(|at| at.naive_utc())
        }

        async fn members(
            client: &DatabaseClient,
            course: Uuid,
            role: Option<CourseRole>,
            page: PageRequest,
        ) -> Page<RosterMember> {
            run(client, move |db| Box::pin(roster(db, course, role, page))).await
        }

        async fn enrol(client: &DatabaseClient, course: Uuid, user: Uuid, role: CourseRole) {
            run(client, move |db| {
                Box::pin(add_member(db, course, user, role))
            })
            .await
            .expect("the user should be added");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn rosters_never_mix_courses_and_leave_out_deleted_accounts() {
            let client = client().await;
            let (id, owner) = published_course(&client).await;
            let (other, other_owner) = published_course(&client).await;
            let student = new_user(&client).await;
            let leaver = new_user(&client).await;
            let elsewhere = new_user(&client).await;
            enrol(&client, id, student, CourseRole::Student).await;
            enrol(&client, id, leaver, CourseRole::Student).await;
            enrol(&client, other, elsewhere, CourseRole::Student).await;
            // The same student teaches the other course.
            enrol(&client, other, student, CourseRole::Instructor).await;
            run(&client, move |db| {
                Box::pin(crate::features::auth::identity::delete_account(db, leaver))
            })
            .await;

            let all = PageRequest::new(None, None).unwrap();
            for (course, role, expected) in [
                (
                    id,
                    None,
                    vec![
                        (owner, CourseRole::Instructor),
                        (student, CourseRole::Student),
                    ],
                ),
                (
                    id,
                    Some(CourseRole::Student),
                    vec![(student, CourseRole::Student)],
                ),
                (
                    other,
                    None,
                    vec![
                        (other_owner, CourseRole::Instructor),
                        (student, CourseRole::Instructor),
                        (elsewhere, CourseRole::Student),
                    ],
                ),
                (Uuid::now_v7(), None, vec![]),
            ] {
                let page = members(&client, course, role, all).await;
                let found: Vec<_> = page.items.iter().map(|m| (m.user_id, m.role)).collect();
                assert_eq!(found, expected);
            }
            assert_eq!(
                role_of(&client, id, leaver).await,
                Some(CourseRole::Student),
                "the membership itself is kept"
            );
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn rosters_page_across_roles_without_gaps_or_repeats() {
            let client = client().await;
            let (id, owner) = published_course(&client).await;
            let mut instructors = vec![owner];
            let mut students = Vec::new();
            for n in 0..6 {
                let user = new_user(&client).await;
                let role = if n % 3 == 0 {
                    instructors.push(user);
                    CourseRole::Instructor
                } else {
                    students.push(user);
                    CourseRole::Student
                };
                enrol(&client, id, user, role).await;
            }
            // Identical join times leave role and id to order by.
            let time = DateTime::default();
            run(&client, move |db| {
                Box::pin(
                    course_membership::Entity::update_many()
                        .col_expr(course_membership::Column::CreatedAt, Expr::value(time))
                        .filter(course_membership::Column::CourseId.eq(id))
                        .exec(db),
                )
            })
            .await;
            instructors.sort();
            students.sort();
            let expected = [instructors, students].concat();

            for limit in [1, 2, 3, 7] {
                let mut found = Vec::new();
                let mut after = None;
                loop {
                    let page = members(&client, id, None, PageRequest { limit, after }).await;
                    found.extend(page.items.iter().map(|member| member.user_id));
                    after = page.next;
                    if after.is_none() {
                        break;
                    }
                }
                assert_eq!(found, expected, "limit {limit}");
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn members_leave_open_courses_but_not_archived_ones() {
            let client = client().await;
            let (id, owner) = published_course(&client).await;
            let (stays, leaves) = (new_user(&client).await, new_user(&client).await);
            enrol(&client, id, stays, CourseRole::Student).await;
            enrol(&client, id, leaves, CourseRole::Student).await;
            let leave = |user| run(&client, move |db| Box::pin(remove_member(db, id, user)));

            assert_eq!(leave(leaves).await, Ok(()));
            assert_eq!(leave(leaves).await, Err(MembershipError::NotMember));
            assert_eq!(
                leave(owner).await,
                Err(MembershipError::OwnerMustRemainInstructor)
            );
            set_status(&client, id, CourseStatus::Archived)
                .await
                .unwrap();
            assert_eq!(leave(stays).await, Err(MembershipError::CourseArchived));
            assert_eq!(memberships_of(&client, id).await, 2);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn redeeming_a_code_enrols_once_and_keeps_existing_roles() {
            let client = client().await;
            let (id, owner) = published_course(&client).await;
            let student = new_user(&client).await;
            let code = issue(&client, id, owner, in_seconds(60)).await.unwrap();

            let first = redeem(&client, &code, student).await.unwrap();
            let expected = Redemption {
                course_id: id,
                role: CourseRole::Student,
                joined: true,
            };
            assert_eq!(first, expected);
            let again = redeem(&client, &code, student).await.unwrap();
            assert_eq!(
                again,
                Redemption {
                    joined: false,
                    ..expected
                }
            );
            let by_owner = redeem(&client, &code, owner).await.unwrap();
            assert_eq!(
                (by_owner.role, by_owner.joined),
                (CourseRole::Instructor, false),
                "an instructor is never demoted by a join code"
            );
            assert_eq!(memberships_of(&client, id).await, 2);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn replaced_disabled_expired_and_unknown_codes_are_refused() {
            let client = client().await;
            let (id, owner) = published_course(&client).await;
            let student = new_user(&client).await;
            let refused = Err(MembershipError::InvalidJoinCode);

            let old = issue(&client, id, owner, None).await.unwrap();
            let new = issue(&client, id, owner, None).await.unwrap();
            assert_eq!(redeem(&client, &old, student).await, refused);
            assert_eq!(redeem(&client, &[0; 32], student).await, refused);

            let expired = issue(&client, id, owner, in_seconds(-1)).await.unwrap();
            assert_eq!(redeem(&client, &expired, student).await, refused);
            assert_eq!(redeem(&client, &new, student).await, refused);

            let disabled = issue(&client, id, owner, None).await.unwrap();
            for _ in 0..2 {
                run(&client, move |db| Box::pin(delete_join_code(db, id)))
                    .await
                    .expect("disabling is idempotent");
            }
            assert_eq!(redeem(&client, &disabled, student).await, refused);
            assert_eq!(memberships_of(&client, id).await, 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn codes_exist_only_while_the_course_is_published() {
            let client = client().await;
            let owner = new_user(&client).await;
            let student = new_user(&client).await;
            let id = new_course(&client, owner).await.id;
            assert_eq!(
                issue(&client, id, owner, None).await,
                Err(MembershipError::CourseNotPublished)
            );
            set_status(&client, id, CourseStatus::Published)
                .await
                .unwrap();
            let code = issue(&client, id, owner, None).await.unwrap();

            set_status(&client, id, CourseStatus::Archived)
                .await
                .unwrap();
            assert_eq!(
                issue(&client, id, owner, None).await,
                Err(MembershipError::CourseArchived)
            );
            let refused = Err(MembershipError::InvalidJoinCode);
            assert_eq!(redeem(&client, &code, student).await, refused);
            set_status(&client, id, CourseStatus::Published)
                .await
                .unwrap();
            assert_eq!(
                redeem(&client, &code, student).await,
                refused,
                "restoring a course does not reopen an old code"
            );
            let stored = run(&client, move |db| Box::pin(join_code(db, id))).await;
            assert_eq!(stored, None);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn a_code_belongs_to_one_course() {
            let client = client().await;
            let (first, owner) = published_course(&client).await;
            let (second, other) = published_course(&client).await;
            let code = sealed();
            for (course, actor, expected) in [
                (first, owner, Ok(())),
                (second, other, Err(MembershipError::JoinCodeTaken)),
            ] {
                let code = code.clone();
                let outcome = run(&client, move |db| {
                    Box::pin(put_join_code(db, course, code, None, actor))
                })
                .await;
                assert_eq!(outcome.map(|_| ()), expected);
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn concurrent_redemptions_create_one_membership_per_user() {
            let client = client().await;
            let (id, owner) = published_course(&client).await;
            let code = issue(&client, id, owner, None).await.unwrap();
            let mut users = Vec::new();
            for _ in 0..4 {
                users.push(new_user(&client).await);
            }

            let attempts: Vec<_> = (0..16)
                .map(|n| {
                    let (client, code, user) = (client.clone(), code.clone(), users[n % 4]);
                    tokio::spawn(async move { redeem(&client, &code, user).await })
                })
                .collect();
            let mut joined = 0;
            for attempt in attempts {
                let redemption = attempt
                    .await
                    .expect("task should not panic")
                    .expect("the code is valid");
                assert_eq!(redemption.role, CourseRole::Student);
                joined += u32::from(redemption.joined);
            }
            assert_eq!(joined, 4);
            assert_eq!(memberships_of(&client, id).await, 5);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn nobody_joins_after_a_racing_archive_commits() {
            let client = client().await;
            for _ in 0..10 {
                let (id, owner) = published_course(&client).await;
                let student = new_user(&client).await;
                let code = issue(&client, id, owner, None).await.unwrap();
                let join = {
                    let (client, code) = (client.clone(), code.clone());
                    tokio::spawn(async move { redeem(&client, &code, student).await })
                };
                let archive = {
                    let client = client.clone();
                    tokio::spawn(
                        async move { set_status(&client, id, CourseStatus::Archived).await },
                    )
                };
                let joined = join.await.expect("task should not panic");
                archive.await.expect("task should not panic").unwrap();

                // The race may go either way, but the outcome and the row agree.
                let role = role_of(&client, id, student).await;
                match joined {
                    Ok(_) => assert_eq!(role, Some(CourseRole::Student)),
                    Err(refusal) => {
                        assert_eq!(refusal, MembershipError::InvalidJoinCode);
                        assert_eq!(role, None);
                    }
                }
                let late = new_user(&client).await;
                assert_eq!(
                    redeem(&client, &code, late).await,
                    Err(MembershipError::InvalidJoinCode)
                );
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn my_courses_are_scoped_filtered_and_hide_drafts_from_students() {
            let client = client().await;
            let teacher = new_user(&client).await;
            let learner = new_user(&client).await;
            let stranger = new_user(&client).await;
            let mut ids = Vec::new();
            for status in [
                CourseStatus::Draft,
                CourseStatus::Published,
                CourseStatus::Archived,
            ] {
                let id = new_course(&client, teacher).await.id;
                if status != CourseStatus::Draft {
                    set_status(&client, id, status).await.unwrap();
                }
                run(&client, move |db| {
                    Box::pin(add_member(db, id, learner, CourseRole::Student))
                })
                .await
                .expect("student should be added");
                ids.push(id);
            }
            let [draft, published, archived] = ids[..] else {
                panic!("three courses were created");
            };
            // The learner also teaches a draft of their own.
            let own = new_course(&client, learner).await.id;

            let all = PageRequest::new(None, None).unwrap();
            let none = MyCoursesFilter::default();
            let role = |role| MyCoursesFilter {
                role: Some(role),
                status: None,
            };
            let status = |status| MyCoursesFilter {
                role: None,
                status: Some(status),
            };
            for (user, filter, expected) in [
                (teacher, none, vec![archived, published, draft]),
                (learner, none, vec![own, archived, published]),
                (learner, role(CourseRole::Instructor), vec![own]),
                (
                    learner,
                    role(CourseRole::Student),
                    vec![archived, published],
                ),
                (learner, status(CourseStatus::Draft), vec![own]),
                (teacher, status(CourseStatus::Archived), vec![archived]),
                (stranger, none, vec![]),
            ] {
                let page = list(&client, user, filter, all).await;
                let found: Vec<_> = page.items.iter().map(|course| course.id).collect();
                assert_eq!(found, expected, "{filter:?}");
                assert_eq!(page.next, None);
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn my_courses_page_without_gaps_or_repeats_when_join_times_tie() {
            let client = client().await;
            let user = new_user(&client).await;
            let mut expected = Vec::new();
            for _ in 0..5 {
                expected.push(new_course(&client, user).await.id);
            }
            // Identical join times leave only the id to order by.
            let time = DateTime::default();
            run(&client, move |db| {
                Box::pin(
                    course_membership::Entity::update_many()
                        .col_expr(course_membership::Column::CreatedAt, Expr::value(time))
                        .filter(course_membership::Column::UserId.eq(user))
                        .exec(db),
                )
            })
            .await;
            expected.sort();
            expected.reverse();

            let mut found = Vec::new();
            let mut cursor = None;
            let mut pages = 0;
            loop {
                let page = PageRequest {
                    limit: 2,
                    after: cursor,
                };
                let result = list(&client, user, MyCoursesFilter::default(), page).await;
                found.extend(result.items.iter().map(|course| course.id));
                pages += 1;
                cursor = result.next;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(found, expected);
            assert_eq!(pages, 3);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn owner_names_are_read_by_id() {
            let client = client().await;
            let owner = new_user(&client).await;
            let name = run(&client, move |db| Box::pin(display_name(db, owner))).await;
            assert_eq!(name, "Member");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn concurrent_duplicate_memberships_have_exactly_one_winner() {
            let client = client().await;
            let owner = new_user(&client).await;
            let student = new_user(&client).await;
            let id = new_course(&client, owner).await.id;

            let attempts: Vec<_> = (0..16)
                .map(|attempt| {
                    let client = client.clone();
                    let role = if attempt % 2 == 0 {
                        CourseRole::Student
                    } else {
                        CourseRole::Instructor
                    };
                    tokio::spawn(async move {
                        run(&client, move |db| {
                            Box::pin(add_member(db, id, student, role))
                        })
                        .await
                    })
                })
                .collect();
            let mut winners = 0;
            for attempt in attempts {
                match attempt.await.expect("task should not panic") {
                    Ok(_) => winners += 1,
                    Err(error) => assert_eq!(error, MembershipError::AlreadyMember),
                }
            }

            assert_eq!(winners, 1);
            assert_eq!(memberships_of(&client, id).await, 2);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn concurrent_distinct_members_are_all_added() {
            let client = client().await;
            let owner = new_user(&client).await;
            let id = new_course(&client, owner).await.id;
            let mut students = Vec::new();
            for _ in 0..12 {
                students.push(new_user(&client).await);
            }

            let attempts: Vec<_> = students
                .iter()
                .map(|&student| {
                    let client = client.clone();
                    tokio::spawn(async move {
                        run(&client, move |db| {
                            Box::pin(add_member(db, id, student, CourseRole::Student))
                        })
                        .await
                    })
                })
                .collect();
            for attempt in attempts {
                attempt
                    .await
                    .expect("task should not panic")
                    .expect("each distinct member should be added");
            }

            assert_eq!(memberships_of(&client, id).await, 13);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn the_owner_cannot_be_demoted_or_removed() {
            let client = client().await;
            let owner = new_user(&client).await;
            let other = new_user(&client).await;
            let id = new_course(&client, owner).await.id;
            run(&client, move |db| {
                Box::pin(add_member(db, id, other, CourseRole::Instructor))
            })
            .await
            .expect("co-instructor should be added");

            assert_eq!(
                run(&client, move |db| Box::pin(change_member_role(
                    db,
                    id,
                    owner,
                    CourseRole::Student
                )))
                .await,
                Err(MembershipError::OwnerMustRemainInstructor)
            );
            assert_eq!(
                run(&client, move |db| Box::pin(remove_member(db, id, owner))).await,
                Err(MembershipError::OwnerMustRemainInstructor)
            );
            assert_eq!(
                role_of(&client, id, owner).await,
                Some(CourseRole::Instructor)
            );

            run(&client, move |db| {
                Box::pin(change_member_role(db, id, other, CourseRole::Student))
            })
            .await
            .expect("a co-instructor may be demoted");
            assert_eq!(role_of(&client, id, other).await, Some(CourseRole::Student));
            run(&client, move |db| Box::pin(remove_member(db, id, other)))
                .await
                .expect("a non-owner may be removed");
            assert_eq!(role_of(&client, id, other).await, None);

            assert_eq!(
                run(&client, move |db| Box::pin(remove_member(db, id, other))).await,
                Err(MembershipError::NotMember)
            );
            assert_eq!(
                run(&client, move |db| Box::pin(change_member_role(
                    db,
                    id,
                    other,
                    CourseRole::Student
                )))
                .await,
                Err(MembershipError::NotMember)
            );
            let unknown = Uuid::now_v7();
            assert_eq!(
                run(&client, move |db| Box::pin(remove_member(
                    db, unknown, other
                )))
                .await,
                Err(MembershipError::CourseNotFound)
            );
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn transferring_ownership_keeps_both_owners_instructors() {
            let client = client().await;
            let previous = new_user(&client).await;
            let next = new_user(&client).await;
            let id = new_course(&client, previous).await.id;
            run(&client, move |db| {
                Box::pin(add_member(db, id, next, CourseRole::Student))
            })
            .await
            .expect("student should be added");

            let course = run(&client, move |db| {
                Box::pin(transfer_ownership(db, id, next))
            })
            .await
            .expect("ownership should transfer");

            assert_eq!(course.owner_user_id, next);
            assert_eq!(
                role_of(&client, id, next).await,
                Some(CourseRole::Instructor)
            );
            assert_eq!(
                role_of(&client, id, previous).await,
                Some(CourseRole::Instructor)
            );
            run(&client, move |db| Box::pin(remove_member(db, id, previous)))
                .await
                .expect("the previous owner may now be removed");

            let stranger = Uuid::now_v7();
            assert_eq!(
                run(&client, move |db| Box::pin(transfer_ownership(
                    db, id, stranger
                )))
                .await,
                Err(MembershipError::UnknownUser)
            );
            assert_eq!(
                run(&client, move |db| Box::pin(transfer_ownership(
                    db, stranger, next
                )))
                .await,
                Err(MembershipError::CourseNotFound)
            );
            assert_eq!(memberships_of(&client, id).await, 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "requires the integration-test MySQL service"]
        async fn racing_transfer_and_removal_never_strands_the_owner() {
            let client = client().await;
            for _ in 0..10 {
                let previous = new_user(&client).await;
                let next = new_user(&client).await;
                let id = new_course(&client, previous).await.id;
                run(&client, move |db| {
                    Box::pin(add_member(db, id, next, CourseRole::Student))
                })
                .await
                .expect("student should be added");

                let transfer = {
                    let client = client.clone();
                    tokio::spawn(async move {
                        run(&client, move |db| {
                            Box::pin(transfer_ownership(db, id, next))
                        })
                        .await
                    })
                };
                let removal = {
                    let client = client.clone();
                    tokio::spawn(async move {
                        run(&client, move |db| Box::pin(remove_member(db, id, next))).await
                    })
                };
                let transferred = transfer.await.expect("task should not panic");
                let removed = removal.await.expect("task should not panic");

                assert_eq!(transferred.map(|course| course.owner_user_id), Ok(next));
                assert!(
                    matches!(
                        removed,
                        Ok(()) | Err(MembershipError::OwnerMustRemainInstructor)
                    ),
                    "{removed:?}"
                );
                assert_eq!(
                    role_of(&client, id, next).await,
                    Some(CourseRole::Instructor)
                );
                assert_eq!(
                    role_of(&client, id, previous).await,
                    Some(CourseRole::Instructor)
                );
            }
        }
    }
}
