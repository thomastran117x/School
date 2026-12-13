//! Request and response bodies of the course endpoints.

use sea_orm::prelude::{DateTime, Uuid};
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::{
    CourseStatus, access::CourseAccess, membership::CourseRole, page::MAX_LIMIT, store::MyCourse,
};

/// Formats a stored UTC time as RFC 3339.
fn rfc3339(time: DateTime) -> String {
    time.and_utc().to_rfc3339()
}

/// Query of `GET /api/courses/mine`.
#[derive(Debug, Deserialize, Validate)]
pub struct MyCoursesQuery {
    /// Only courses in which the caller holds this role.
    pub role: Option<CourseRole>,
    /// Only courses in this state.
    pub status: Option<CourseStatus>,
    /// Page size, 1 to 100; 20 when absent.
    #[validate(range(min = 1, max = MAX_LIMIT))]
    pub limit: Option<u64>,
    /// `next_cursor` of the previous page.
    pub cursor: Option<String>,
}

/// One entry of `GET /api/courses/mine`.
#[derive(Debug, Serialize)]
pub struct MyCourseResponse {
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
    /// The caller's role in this course.
    pub role: CourseRole,
    /// When the caller became a member, RFC 3339 in UTC.
    pub joined_at: String,
}

impl From<MyCourse> for MyCourseResponse {
    fn from(course: MyCourse) -> Self {
        Self {
            id: course.id,
            title: course.title,
            code: course.code,
            term: course.term,
            status: course.status,
            role: course.role,
            joined_at: rfc3339(course.joined_at),
        }
    }
}

/// The owner of a course, as shown to anyone who may see the course.
#[derive(Debug, Serialize)]
pub struct CourseOwner {
    /// Account id.
    pub id: Uuid,
    /// Display name.
    pub display_name: String,
}

/// Body of `GET /api/courses/{course_id}`.
#[derive(Debug, Serialize)]
pub struct CourseResponse {
    /// Course id.
    pub id: Uuid,
    /// Display title.
    pub title: String,
    /// Optional catalogue code.
    pub code: Option<String>,
    /// Optional academic term.
    pub term: Option<String>,
    /// Course description, possibly empty.
    pub description: String,
    /// Lifecycle state.
    pub status: CourseStatus,
    /// The owner.
    pub owner: CourseOwner,
    /// The caller's role; `null` for an administrator who is not a member.
    pub role: Option<CourseRole>,
    /// Whether the caller may manage the course. For display only: every
    /// operation is authorized again.
    pub can_manage: bool,
    /// First publication, RFC 3339 in UTC.
    pub published_at: Option<String>,
    /// When the course was archived, RFC 3339 in UTC.
    pub archived_at: Option<String>,
    /// Creation time, RFC 3339 in UTC.
    pub created_at: String,
    /// Last change, RFC 3339 in UTC.
    pub updated_at: String,
}

impl CourseResponse {
    /// Shapes the course an authorized caller asked for.
    pub fn new(access: &CourseAccess, owner_name: String) -> Self {
        let course = access.course();
        Self {
            id: course.id,
            title: course.title.clone(),
            code: course.code.clone(),
            term: course.term.clone(),
            description: course.description.clone(),
            status: course.status,
            owner: CourseOwner {
                id: course.owner_user_id,
                display_name: owner_name,
            },
            role: access.role(),
            can_manage: access.can_manage(),
            published_at: course.published_at.map(rfc3339),
            archived_at: course.archived_at.map(rfc3339),
            created_at: rfc3339(course.created_at),
            updated_at: rfc3339(course.updated_at),
        }
    }
}
