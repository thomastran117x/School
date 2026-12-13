//! Course use cases behind the HTTP handlers and the course guard.
//!
//! Handlers and the [`CourseAccess`](super::access::CourseAccess) guard depend on
//! the [`CourseService`] contract so router tests can replace it;
//! [`DefaultCourseService`] implements it over the transactional
//! [`store`] through [`DatabaseClient::run`], which bounds every
//! query and sanitizes failures.

use async_trait::async_trait;
use sea_orm::prelude::Uuid;
use thiserror::Error;

use super::{
    entities::course,
    membership::CourseRole,
    page::{Page, PageRequest},
    store::{self, MyCourse, MyCoursesFilter},
};
use crate::{
    error::AppError,
    infrastructure::{DatabaseClient, DatabaseError},
};

/// Failures of a course use case.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum CourseError {
    /// MySQL is unavailable; retry later.
    #[error("course store is unavailable")]
    Unavailable,
}

impl From<CourseError> for AppError {
    fn from(error: CourseError) -> Self {
        match error {
            CourseError::Unavailable => Self::DependencyUnavailable,
        }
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
}

/// [`CourseService`] backed by MySQL.
pub struct DefaultCourseService {
    database: DatabaseClient,
}

impl DefaultCourseService {
    /// Creates the service over the shared pool. Nothing connects until first use.
    pub fn new(database: DatabaseClient) -> Self {
        Self { database }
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

    use sea_orm::prelude::DateTime;

    use super::*;
    use crate::features::courses::CourseStatus;

    /// In-memory courses and memberships.
    #[derive(Default)]
    pub(crate) struct FakeCourses {
        /// Courses by id.
        pub courses: Mutex<HashMap<Uuid, course::Model>>,
        /// Roles by `(course, user)`.
        pub roles: Mutex<HashMap<(Uuid, Uuid), CourseRole>>,
        /// Arguments of every `my_courses` call.
        pub listed: Mutex<Vec<(Uuid, MyCoursesFilter, PageRequest)>>,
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
    }
}
