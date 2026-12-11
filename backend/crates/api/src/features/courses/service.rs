//! Course use cases behind the HTTP handlers and the course guard.
//!
//! Handlers and the [`CourseAccess`](super::access::CourseAccess) guard depend on
//! the [`CourseService`] contract so router tests can replace it;
//! [`DefaultCourseService`] implements it over the transactional
//! [`store`] through [`DatabaseClient::run`], which bounds every
//! query and sanitizes failures.

use std::{future::Future, pin::Pin, sync::Arc};

use async_trait::async_trait;
use sea_orm::{
    DatabaseConnection, DbErr, RuntimeErr,
    prelude::{DateTime, Uuid},
    sqlx,
};
use thiserror::Error;

use super::{
    CourseChanges, CourseStatus, NewCourse,
    access::COURSE_ARCHIVED,
    cache::CourseCache,
    entities::course,
    join_code::{JoinCode, JoinCodeCipher},
    membership::CourseRole,
    page::{Page, PageRequest},
    store::{
        self, MembershipError, MyCourse, MyCoursesFilter, Redemption, RosterMember, StoreResult,
    },
};
use crate::{
    error::AppError,
    infrastructure::{DatabaseClient, DatabaseError},
};

/// Attempts made to find an unused join code, and to finish a redemption that
/// MySQL chose as a deadlock victim.
const MAX_ATTEMPTS: u32 = 3;

/// Failures of a course use case.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum CourseError {
    /// MySQL is unavailable; retry later.
    #[error("course store is unavailable")]
    Unavailable,
    /// The course or its members do not allow the operation.
    #[error(transparent)]
    Refused(#[from] MembershipError),
}

impl From<CourseError> for AppError {
    fn from(error: CourseError) -> Self {
        match error {
            CourseError::Unavailable => Self::DependencyUnavailable,
            CourseError::Refused(refusal) => refusal.into(),
        }
    }
}

impl From<MembershipError> for AppError {
    fn from(refusal: MembershipError) -> Self {
        let (code, message) = match refusal {
            MembershipError::CourseNotFound
            | MembershipError::UnknownCourseOrUser
            | MembershipError::NotMember => return Self::NotFound,
            // The only user a request can name is its own caller.
            MembershipError::UnknownUser => return Self::Unauthorized,
            MembershipError::CourseArchived => return COURSE_ARCHIVED,
            MembershipError::InvalidJoinCode => return Self::InvalidJoinCode,
            // Every generated code collided, which a retry resolves.
            MembershipError::JoinCodeTaken => return Self::DependencyUnavailable,
            MembershipError::CourseNotPublished => (
                "course_not_published",
                "publish the course before creating a join code",
            ),
            MembershipError::DuplicateCourseCode => (
                "duplicate_course_code",
                "you already own a course with this code in this term",
            ),
            MembershipError::AlreadyMember => ("already_member", "already a member of this course"),
            MembershipError::OwnerMustRemainInstructor => (
                "owner_must_remain",
                "the course owner must remain an instructor of the course",
            ),
            MembershipError::StaleVersion => (
                "stale_version",
                "the course has changed since it was loaded; reload and try again",
            ),
            MembershipError::InvalidTransition => (
                "invalid_transition",
                "the course cannot move to this state from its current one",
            ),
        };
        Self::ConflictWith { code, message }
    }
}

/// A course and the asking user's role in it, before any visibility rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CourseRecord {
    /// The course.
    pub course: course::Model,
    /// The user's membership role; `None` when they are not a member.
    pub role: Option<CourseRole>,
}

/// The live join code of a course, as its managers see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveJoinCode {
    /// The code; `None` when it was stored under an earlier `COURSE_JOIN_CODE_KEY`
    /// and therefore no longer works.
    pub code: Option<JoinCode>,
    /// When it stops working (UTC); `None` means it does not expire.
    pub expires_at: Option<DateTime>,
    /// When it was created (UTC).
    pub created_at: DateTime,
}

/// Course use cases.
#[async_trait]
pub trait CourseService: Send + Sync {
    /// Reads `course_id` with the role `user_id` holds in it, or `None` when the
    /// course does not exist.
    ///
    /// This is the raw lookup for the course guard. Handlers take
    /// [`CourseAccess`](super::access::CourseAccess) instead, which decides
    /// whether the caller may know the course exists.
    async fn find_for(
        &self,
        course_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<CourseRecord>, CourseError>;

    /// Lists the courses `user_id` is a member of, most recently joined first.
    /// Drafts the user only takes are left out.
    async fn my_courses(
        &self,
        user_id: Uuid,
        filter: MyCoursesFilter,
        page: PageRequest,
    ) -> Result<Page<MyCourse>, CourseError>;

    /// Reads the display name of a course owner, which is "Deleted user" for a
    /// deleted account.
    async fn owner_name(&self, owner_user_id: Uuid) -> Result<String, CourseError>;

    /// Creates a draft course and makes its owner an instructor of it. Callers
    /// must have checked that the owner may create courses.
    async fn create(&self, new_course: NewCourse) -> Result<course::Model, CourseError>;

    /// Edits a course that is still at `version` and not archived. Callers must
    /// have authorized a manager of the course.
    async fn update(
        &self,
        course_id: Uuid,
        version: u32,
        changes: CourseChanges,
    ) -> Result<course::Model, CourseError>;

    /// Moves a course to `target`. Callers must have authorized a manager of the
    /// course.
    async fn change_status(
        &self,
        course_id: Uuid,
        target: CourseStatus,
    ) -> Result<course::Model, CourseError>;

    /// Reads the live join code of a course. Callers must have authorized a
    /// manager of the course.
    async fn join_code(&self, course_id: Uuid) -> Result<Option<LiveJoinCode>, CourseError>;

    /// Creates a new join code for a published course, replacing any other at
    /// once. Callers must have authorized `actor` as a manager of the course.
    async fn issue_join_code(
        &self,
        course_id: Uuid,
        actor: Uuid,
        expires_at: Option<DateTime>,
    ) -> Result<LiveJoinCode, CourseError>;

    /// Deletes the join code of a course, if any. Callers must have authorized a
    /// manager of the course.
    async fn disable_join_code(&self, course_id: Uuid) -> Result<(), CourseError>;

    /// Makes `user_id` a student of the course that `code` opens. Callers must
    /// have applied the join rate limit.
    ///
    /// Every unusable code fails with the same
    /// [`MembershipError::InvalidJoinCode`], whatever the reason.
    async fn redeem_join_code(&self, code: &str, user_id: Uuid) -> Result<Redemption, CourseError>;

    /// Lists the members of a course, instructors first. The rows include email
    /// addresses, which callers may show only to managers of the course.
    async fn roster(
        &self,
        course_id: Uuid,
        role: Option<CourseRole>,
        page: PageRequest,
    ) -> Result<Page<RosterMember>, CourseError>;

    /// Ends `user_id`'s own membership of a course. Refused for the owner and for
    /// an archived course.
    async fn leave(&self, course_id: Uuid, user_id: Uuid) -> Result<(), CourseError>;
}

/// [`CourseService`] backed by MySQL.
pub struct DefaultCourseService {
    database: DatabaseClient,
    cache: Arc<CourseCache>,
    codes: JoinCodeCipher,
}

/// One store write, as [`DatabaseClient::run`] expects it.
type StoreFuture<'a, T> = Pin<Box<dyn Future<Output = StoreResult<T>> + Send + 'a>>;

impl DefaultCourseService {
    /// Creates the service over the shared pool, the catalogue cache it
    /// invalidates and the cipher protecting join codes. Nothing connects until
    /// first use.
    pub(crate) fn new(
        database: DatabaseClient,
        cache: Arc<CourseCache>,
        codes: JoinCodeCipher,
    ) -> Self {
        Self {
            database,
            cache,
            codes,
        }
    }

    /// Runs a store write, separating outages from refusals.
    async fn write<T>(
        &self,
        operation: &'static str,
        write: impl for<'a> FnOnce(&'a DatabaseConnection) -> StoreFuture<'a, T>,
    ) -> Result<T, CourseError> {
        let outcome = self
            .database
            .run(write)
            .await
            .map_err(|error| unavailable(operation, &error))?;
        Ok(outcome?)
    }

    /// Drops cached catalogue data after a committed change. The change stands
    /// even when Redis is down: the cache logs the failure, and its TTLs bound how
    /// long the old data can live.
    async fn committed(&self, course: course::Model) -> course::Model {
        let _ = self.cache.invalidate_course(&course.id.to_string()).await;
        course
    }
}

#[async_trait]
impl CourseService for DefaultCourseService {
    async fn find_for(
        &self,
        course_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<CourseRecord>, CourseError> {
        self.database
            .run(move |db| Box::pin(store::course_with_role(db, course_id, user_id)))
            .await
            .map(|found| found.map(|(course, role)| CourseRecord { course, role }))
            .map_err(|error| unavailable("find_for", &error))
    }

    async fn my_courses(
        &self,
        user_id: Uuid,
        filter: MyCoursesFilter,
        page: PageRequest,
    ) -> Result<Page<MyCourse>, CourseError> {
        self.database
            .run(move |db| Box::pin(store::my_courses(db, user_id, filter, page)))
            .await
            .map_err(|error| unavailable("my_courses", &error))
    }

    async fn owner_name(&self, owner_user_id: Uuid) -> Result<String, CourseError> {
        self.database
            .run(move |db| Box::pin(store::display_name(db, owner_user_id)))
            .await
            .map_err(|error| unavailable("owner_name", &error))
    }

    async fn create(&self, new_course: NewCourse) -> Result<course::Model, CourseError> {
        let course = self
            .write("create", |db| {
                Box::pin(store::create_course(db, new_course))
            })
            .await?;
        Ok(self.committed(course).await)
    }

    async fn update(
        &self,
        course_id: Uuid,
        version: u32,
        changes: CourseChanges,
    ) -> Result<course::Model, CourseError> {
        let course = self
            .write("update", move |db| {
                Box::pin(store::update_course(db, course_id, version, changes))
            })
            .await?;
        Ok(self.committed(course).await)
    }

    async fn change_status(
        &self,
        course_id: Uuid,
        target: CourseStatus,
    ) -> Result<course::Model, CourseError> {
        let course = self
            .write("change_status", move |db| {
                Box::pin(store::change_status(db, course_id, target))
            })
            .await?;
        Ok(self.committed(course).await)
    }

    async fn join_code(&self, course_id: Uuid) -> Result<Option<LiveJoinCode>, CourseError> {
        let stored = self
            .database
            .run(move |db| Box::pin(store::join_code(db, course_id)))
            .await
            .map_err(|error| unavailable("join_code", &error))?;
        Ok(stored.map(|stored| LiveJoinCode {
            code: self
                .codes
                .open(course_id, &stored.nonce, &stored.ciphertext),
            expires_at: stored.expires_at,
            created_at: stored.created_at,
        }))
    }

    async fn issue_join_code(
        &self,
        course_id: Uuid,
        actor: Uuid,
        expires_at: Option<DateTime>,
    ) -> Result<LiveJoinCode, CourseError> {
        let mut attempt = 1;
        loop {
            let code = JoinCode::generate();
            let sealed = self.codes.seal(course_id, &code).map_err(|error| {
                tracing::error!(%error, "join code encryption failed");
                CourseError::Unavailable
            })?;
            let written = self
                .write("issue_join_code", move |db| {
                    Box::pin(store::put_join_code(
                        db, course_id, sealed, expires_at, actor,
                    ))
                })
                .await;
            match written {
                Err(CourseError::Refused(MembershipError::JoinCodeTaken))
                    if attempt < MAX_ATTEMPTS =>
                {
                    attempt += 1;
                }
                written => {
                    return written.map(|stored| LiveJoinCode {
                        code: Some(code),
                        expires_at: stored.expires_at,
                        created_at: stored.created_at,
                    });
                }
            }
        }
    }

    async fn disable_join_code(&self, course_id: Uuid) -> Result<(), CourseError> {
        self.write("disable_join_code", move |db| {
            Box::pin(store::delete_join_code(db, course_id))
        })
        .await
    }

    async fn redeem_join_code(&self, code: &str, user_id: Uuid) -> Result<Redemption, CourseError> {
        let code = JoinCode::parse(code).ok_or(MembershipError::InvalidJoinCode)?;
        let digest = self.codes.digest(&code);
        let mut attempt = 1;
        loop {
            let digest = digest.clone();
            let outcome = self
                .database
                .run(move |db| Box::pin(store::redeem_join_code(db, digest, user_id)))
                .await;
            match outcome {
                // The victim was rolled back completely, so trying again is safe.
                Err(error) if attempt < MAX_ATTEMPTS && is_deadlock(&error) => attempt += 1,
                Err(error) => return Err(unavailable("redeem_join_code", &error)),
                Ok(outcome) => return Ok(outcome?),
            }
        }
    }

    async fn roster(
        &self,
        course_id: Uuid,
        role: Option<CourseRole>,
        page: PageRequest,
    ) -> Result<Page<RosterMember>, CourseError> {
        self.database
            .run(move |db| Box::pin(store::roster(db, course_id, role, page)))
            .await
            .map_err(|error| unavailable("roster", &error))
    }

    async fn leave(&self, course_id: Uuid, user_id: Uuid) -> Result<(), CourseError> {
        self.write("leave", move |db| {
            Box::pin(store::remove_member(db, course_id, user_id))
        })
        .await
    }
}

/// Whether MySQL rolled the transaction back to resolve a deadlock (SQLSTATE
/// `40001`).
fn is_deadlock(error: &DatabaseError) -> bool {
    let DatabaseError::OperationFailed(
        DbErr::Exec(RuntimeErr::SqlxError(sqlx::Error::Database(error)))
        | DbErr::Query(RuntimeErr::SqlxError(sqlx::Error::Database(error))),
    ) = error
    else {
        return false;
    };
    error.code().is_some_and(|code| code == "40001")
}

/// Logs a sanitized datastore failure and maps it to the service error.
fn unavailable(operation: &'static str, error: &DatabaseError) -> CourseError {
    let kind = match error {
        DatabaseError::PoolExhausted => "pool_exhausted",
        DatabaseError::Unavailable => "unavailable",
        DatabaseError::QueryTimedOut => "timeout",
        DatabaseError::OperationFailed(_) => "operation_failed",
    };
    tracing::warn!(operation, error = kind, "course store operation failed");
    CourseError::Unavailable
}

/// Test doubles shared by the guard and handler tests.
#[cfg(test)]
pub(crate) mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use sea_orm::{TryIntoModel, prelude::DateTime};

    use super::*;
    use crate::features::courses::transition_status;

    /// In-memory courses and memberships.
    #[derive(Default)]
    pub(crate) struct FakeCourses {
        /// Courses by id.
        pub courses: Mutex<HashMap<Uuid, course::Model>>,
        /// Roles by `(course, user)`.
        pub roles: Mutex<HashMap<(Uuid, Uuid), CourseRole>>,
        /// Arguments of every `my_courses` call.
        pub listed: Mutex<Vec<(Uuid, MyCoursesFilter, PageRequest)>>,
        /// A code that is already in use, so creating a course with it is refused.
        pub taken_code: Option<&'static str>,
        /// Live join codes by course.
        pub codes: Mutex<HashMap<Uuid, LiveJoinCode>>,
        /// When set, every call fails as unavailable.
        pub unavailable: bool,
    }

    impl FakeCourses {
        /// Adds a course in `status` whose owner is an instructor member.
        pub(crate) fn insert(&self, owner: Uuid, status: CourseStatus) -> Uuid {
            let course = course(owner, status);
            let id = course.id;
            self.courses.lock().unwrap().insert(id, course);
            self.enrol(id, owner, CourseRole::Instructor);
            id
        }

        /// Gives `user` a role in `course`.
        pub(crate) fn enrol(&self, course: Uuid, user: Uuid, role: CourseRole) {
            self.roles.lock().unwrap().insert((course, user), role);
        }
    }

    /// A course whose lifecycle times are consistent with `status`.
    pub(crate) fn course(owner: Uuid, status: CourseStatus) -> course::Model {
        let time = DateTime::default();
        course::Model {
            id: Uuid::now_v7(),
            owner_user_id: owner,
            title: "Introduction to Computing".to_owned(),
            code: Some("CSC101".to_owned()),
            term: Some("Fall 2026".to_owned()),
            description: "Foundations.".to_owned(),
            status,
            published_at: (status != CourseStatus::Draft).then_some(time),
            archived_at: (status == CourseStatus::Archived).then_some(time),
            version: 0,
            created_at: time,
            updated_at: time,
        }
    }

    #[async_trait]
    impl CourseService for FakeCourses {
        async fn find_for(
            &self,
            course_id: Uuid,
            user_id: Uuid,
        ) -> Result<Option<CourseRecord>, CourseError> {
            if self.unavailable {
                return Err(CourseError::Unavailable);
            }
            let role = self
                .roles
                .lock()
                .unwrap()
                .get(&(course_id, user_id))
                .copied();
            let courses = self.courses.lock().unwrap();
            Ok(courses
                .get(&course_id)
                .cloned()
                .map(|course| CourseRecord { course, role }))
        }

        /// Returns every membership of the user on one page; the real filtering
        /// and paging are covered by the MySQL store tests.
        async fn my_courses(
            &self,
            user_id: Uuid,
            filter: MyCoursesFilter,
            page: PageRequest,
        ) -> Result<Page<MyCourse>, CourseError> {
            if self.unavailable {
                return Err(CourseError::Unavailable);
            }
            self.listed.lock().unwrap().push((user_id, filter, page));
            let courses = self.courses.lock().unwrap();
            let items = self
                .roles
                .lock()
                .unwrap()
                .iter()
                .filter(|((_, member), _)| *member == user_id)
                .map(|((course, _), role)| {
                    let course = courses[course].clone();
                    MyCourse {
                        id: course.id,
                        title: course.title,
                        code: course.code,
                        term: course.term,
                        status: course.status,
                        role: *role,
                        joined_at: course.created_at,
                    }
                })
                .collect();
            Ok(Page { items, next: None })
        }

        async fn owner_name(&self, _owner_user_id: Uuid) -> Result<String, CourseError> {
            Ok("Owner".to_owned())
        }

        async fn create(&self, new_course: NewCourse) -> Result<course::Model, CourseError> {
            let mut active = new_course.into_active_model();
            let time = sea_orm::ActiveValue::Set(DateTime::default());
            active.version = sea_orm::ActiveValue::Set(0);
            active.published_at = sea_orm::ActiveValue::Set(None);
            active.archived_at = sea_orm::ActiveValue::Set(None);
            active.created_at = time.clone();
            active.updated_at = time;
            let course = active.try_into_model().unwrap();
            if course.code.is_some() && course.code.as_deref() == self.taken_code {
                return Err(MembershipError::DuplicateCourseCode.into());
            }
            self.enrol(course.id, course.owner_user_id, CourseRole::Instructor);
            let mut courses = self.courses.lock().unwrap();
            courses.insert(course.id, course.clone());
            Ok(course)
        }

        async fn update(
            &self,
            course_id: Uuid,
            version: u32,
            changes: CourseChanges,
        ) -> Result<course::Model, CourseError> {
            let mut courses = self.courses.lock().unwrap();
            let course = courses
                .get_mut(&course_id)
                .ok_or(MembershipError::CourseNotFound)?;
            store::check_editable(course, version)?;
            if !changes.is_empty() {
                *course = changes.apply_to(course.clone()).try_into_model().unwrap();
            }
            Ok(course.clone())
        }

        async fn change_status(
            &self,
            course_id: Uuid,
            target: CourseStatus,
        ) -> Result<course::Model, CourseError> {
            let mut courses = self.courses.lock().unwrap();
            let course = courses
                .get_mut(&course_id)
                .ok_or(MembershipError::CourseNotFound)?;
            let update = transition_status(course, target, DateTime::default())
                .map_err(|_| MembershipError::InvalidTransition)?;
            *course = update.try_into_model().unwrap();
            Ok(course.clone())
        }

        async fn join_code(&self, course_id: Uuid) -> Result<Option<LiveJoinCode>, CourseError> {
            Ok(self.codes.lock().unwrap().get(&course_id).cloned())
        }

        async fn issue_join_code(
            &self,
            course_id: Uuid,
            _actor: Uuid,
            expires_at: Option<DateTime>,
        ) -> Result<LiveJoinCode, CourseError> {
            if self.courses.lock().unwrap()[&course_id].status != CourseStatus::Published {
                return Err(MembershipError::CourseNotPublished.into());
            }
            let code = LiveJoinCode {
                code: Some(JoinCode::generate()),
                expires_at,
                created_at: DateTime::default(),
            };
            let mut codes = self.codes.lock().unwrap();
            codes.insert(course_id, code.clone());
            Ok(code)
        }

        async fn disable_join_code(&self, course_id: Uuid) -> Result<(), CourseError> {
            self.codes.lock().unwrap().remove(&course_id);
            Ok(())
        }

        /// Returns every member on one page; ordering and paging are covered by the
        /// MySQL store tests.
        async fn roster(
            &self,
            course_id: Uuid,
            role: Option<CourseRole>,
            _page: PageRequest,
        ) -> Result<Page<RosterMember>, CourseError> {
            let items = self
                .roles
                .lock()
                .unwrap()
                .iter()
                .filter(|((course, _), held)| {
                    *course == course_id && role.is_none_or(|role| role == **held)
                })
                .map(|((_, user), role)| RosterMember {
                    user_id: *user,
                    display_name: "Member".to_owned(),
                    email: Some("member@example.com".to_owned()),
                    role: *role,
                    joined_at: DateTime::default(),
                })
                .collect();
            Ok(Page { items, next: None })
        }

        async fn leave(&self, course_id: Uuid, user_id: Uuid) -> Result<(), CourseError> {
            let course = self.courses.lock().unwrap()[&course_id].clone();
            if course.owner_user_id == user_id {
                return Err(MembershipError::OwnerMustRemainInstructor.into());
            }
            self.roles.lock().unwrap().remove(&(course_id, user_id));
            Ok(())
        }

        /// Knows only whether a code is live; expiry and course state are covered
        /// by the MySQL store tests.
        async fn redeem_join_code(
            &self,
            code: &str,
            user_id: Uuid,
        ) -> Result<Redemption, CourseError> {
            let code = JoinCode::parse(code).ok_or(MembershipError::InvalidJoinCode)?;
            let course_id = self
                .codes
                .lock()
                .unwrap()
                .iter()
                .find(|(_, live)| live.code.as_ref() == Some(&code))
                .map(|(course, _)| *course)
                .ok_or(MembershipError::InvalidJoinCode)?;
            let mut roles = self.roles.lock().unwrap();
            let existing = roles.get(&(course_id, user_id)).copied();
            let role = *roles
                .entry((course_id, user_id))
                .or_insert(CourseRole::Student);
            Ok(Redemption {
                course_id,
                role,
                joined: existing.is_none(),
            })
        }
    }
}
