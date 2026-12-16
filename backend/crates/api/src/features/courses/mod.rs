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
//!
//! # Routes
//!
//! Mounted below `/api/courses`:
//!
//! - `GET /mine` lists the courses the caller teaches or takes (COURSE-BE-02).
//! - `GET /{course_id}` returns one course the caller may see (COURSE-BE-02).
//! - `POST /` creates a draft course (COURSE-BE-03).
//! - `PATCH /{course_id}`, `POST /{course_id}/publish` and
//!   `POST /{course_id}/archive` edit a course and move it through its lifecycle
//!   (COURSE-BE-03).
//! - `GET`, `POST` and `DELETE /{course_id}/join-code` read, replace and disable
//!   the [join code](crate::features::courses::join_code) (ENROL-BE-03).
//! - `POST /join` redeems a join code (ENROL-BE-03).
//! - `GET /{course_id}/members` lists the roster and `POST /{course_id}/leave`
//!   ends the caller's own membership (ENROL-BE-02).

// `require_student` waits for the submission features.
#[allow(dead_code)]
pub(crate) mod access;
// The cache is the contract for the catalogue read service and has no callers yet.
#[allow(dead_code, unused_imports)]
pub(crate) mod cache;
mod dto;
#[cfg(test)]
pub(crate) mod e2e_tests;
#[allow(dead_code, unused_imports)]
pub(crate) mod entities;
mod handlers;
pub(crate) mod join_code;
#[allow(dead_code, unused_imports)]
mod membership;
#[allow(dead_code, unused_imports)]
mod models;
pub(crate) mod page;
pub(crate) mod service;
// Role changes and ownership transfer have no endpoints yet.
#[allow(dead_code)]
pub(crate) mod store;

#[allow(unused_imports)]
pub(crate) use membership::{CourseRole, NewCourseMembership};
#[allow(unused_imports)]
pub(crate) use models::{
    CourseChanges, CourseModelError, CourseStatus, MAX_CODE_CHARS, MAX_DESCRIPTION_CHARS,
    MAX_TERM_CHARS, MAX_TITLE_CHARS, NewCourse, transition_status,
};

use axum::{
    Router,
    routing::{get, post},
};

use crate::state::AppState;

/// Builds the course router mounted below `/api/courses`.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/", post(handlers::create))
        .route("/mine", get(handlers::my_courses))
        .route("/join", post(handlers::join))
        .route(
            "/{course_id}",
            get(handlers::course).patch(handlers::update),
        )
        .route("/{course_id}/publish", post(handlers::publish))
        .route("/{course_id}/archive", post(handlers::archive))
        .route("/{course_id}/members", get(handlers::members))
        .route("/{course_id}/leave", post(handlers::leave))
        .route(
            "/{course_id}/join-code",
            get(handlers::join_code)
                .post(handlers::create_join_code)
                .delete(handlers::disable_join_code),
        )
}
