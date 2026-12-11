//! Course feature.
//!
//! Contains the MySQL course and membership model (the `courses` and
//! `course_memberships` tables owned by the `migration` crate), the
//! transactional store that keeps them consistent, the course service and the
//! guard that authorizes every course-scoped route, and the Redis cache-aside
//! helpers for catalogue reads.
//!
//! - [`access`] holds [`CourseAccess`], the extractor other features use to work
//!   inside a course.
//! - [`service`] is the contract handlers and the guard depend on.
//!
//! - [`entities::course`] maps the table; it does not derive `Serialize`.
//! - [`NewCourse`] validates and bounds input and always inserts a
//!   [`CourseStatus::Draft`] with a fresh UUIDv7, so callers cannot choose an
//!   ID or skip the lifecycle.
//! - [`transition_status`] performs lifecycle moves and keeps `published_at`
//!   and `archived_at` consistent with the database checks.
//!
//! [`entities::course`]: crate::features::courses::entities::course
//! [`NewCourse`]: crate::features::courses::NewCourse
//! [`CourseStatus::Draft`]: crate::features::courses::CourseStatus::Draft
//! - [`CourseRole`] (`INSTRUCTOR`/`STUDENT`) is granted per course by a
//!   membership and is unrelated to the global account role.
//! - [`store`] creates a course together with its owner's `INSTRUCTOR`
//!   membership and never lets the owner lose that membership.
//!
//! [`transition_status`]: crate::features::courses::transition_status
//! [`CourseRole`]: crate::features::courses::CourseRole
//! [`store`]: crate::features::courses::store
//! [`access`]: crate::features::courses::access
//! [`CourseAccess`]: crate::features::courses::access::CourseAccess
//! [`service`]: crate::features::courses::service
//!
//! Courses are learning courses, not application-only offerings: there is no
//! deadline or seat capacity (see "Course schema" in `backend/README.md`).

// The guard's first production routes are the course read APIs (#12).
#[allow(dead_code)]
pub(crate) mod access;
// The cache is the contract for the catalogue read service and has no callers yet.
#[allow(dead_code, unused_imports)]
pub(crate) mod cache;
#[allow(dead_code, unused_imports)]
pub(crate) mod entities;
#[allow(dead_code, unused_imports)]
mod membership;
#[allow(dead_code, unused_imports)]
mod models;
pub(crate) mod service;
// Most store operations get their callers with the mutation and membership APIs.
#[allow(dead_code)]
pub(crate) mod store;

#[allow(unused_imports)]
pub(crate) use membership::{CourseRole, NewCourseMembership};
#[allow(unused_imports)]
pub(crate) use models::{
    CourseModelError, CourseStatus, MAX_CODE_CHARS, MAX_DESCRIPTION_CHARS, MAX_TERM_CHARS,
    MAX_TITLE_CHARS, NewCourse, transition_status,
};
