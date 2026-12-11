//! Request and response bodies of the course endpoints.

use sea_orm::prelude::{ChronoDateTimeUtc, ChronoDateTimeWithTimeZone, DateTime, Uuid};
use serde::{Deserialize, Deserializer, Serialize};
use validator::{Validate, ValidationError};

use super::{
    CourseChanges, CourseModelError, CourseStatus, NewCourse,
    entities::course,
    membership::CourseRole,
    models::{now_utc, valid_code, valid_description, valid_term, valid_title},
    page::MAX_LIMIT,
    service::LiveJoinCode,
    store::{MyCourse, Redemption, RosterMember},
};
use crate::error::{AppError, FieldError};

/// Formats a stored UTC time as RFC 3339.
fn rfc3339(time: DateTime) -> String {
    time.and_utc().to_rfc3339()
}

/// Turns a rejected field into the validator's error, keeping the model's message.
fn field_rule<T>(result: Result<T, CourseModelError>) -> Result<(), ValidationError> {
    result.map(|_| ()).map_err(|error| {
        ValidationError::new("invalid").with_message(std::borrow::Cow::Owned(error.to_string()))
    })
}

/// Validates a title with the course model's own rule.
fn title_rule(title: &str) -> Result<(), ValidationError> {
    field_rule(valid_title(title))
}

/// Validates a catalogue code with the course model's own rule.
fn code_rule(code: &str) -> Result<(), ValidationError> {
    field_rule(valid_code(code))
}

/// Validates a term with the course model's own rule.
fn term_rule(term: &str) -> Result<(), ValidationError> {
    field_rule(valid_term(term))
}

/// Validates a description with the course model's own rule.
fn description_rule(description: &str) -> Result<(), ValidationError> {
    field_rule(valid_description(description.to_owned()))
}

/// Reads a field that may be omitted but not `null`.
fn not_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Reads a field where `null` clears the value and omission leaves it unchanged.
pub(super) fn clearable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Reports a model rule the request validation did not already catch.
fn rejected(error: CourseModelError) -> AppError {
    let field = match error {
        CourseModelError::InvalidTitle => "title",
        CourseModelError::InvalidCode => "code",
        CourseModelError::InvalidTerm => "term",
        CourseModelError::DescriptionTooLong => "description",
        CourseModelError::InvalidTransition { .. } => "status",
    };
    AppError::UnprocessableEntity(vec![FieldError {
        field: field.to_owned(),
        code: "invalid".to_owned(),
        message: error.to_string(),
    }])
}

/// Body of `POST /api/courses`.
///
/// Unknown fields, including `owner_user_id`, `status` and `id`, are rejected: the
/// owner is the caller and every course starts as a draft.
#[derive(Debug, Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct CreateCourseRequest {
    /// Display title, 1 to 200 characters; stored trimmed.
    #[validate(custom(function = "title_rule"))]
    pub title: String,
    /// Optional catalogue code, 1 to 32 characters.
    #[validate(custom(function = "code_rule"))]
    pub code: Option<String>,
    /// Optional academic term, 1 to 64 characters.
    #[validate(custom(function = "term_rule"))]
    pub term: Option<String>,
    /// Optional description, up to 10 000 characters.
    #[serde(default)]
    #[validate(custom(function = "description_rule"))]
    pub description: String,
}

impl CreateCourseRequest {
    /// Builds the validated insert for a course owned by `owner`.
    ///
    /// # Errors
    ///
    /// `422` when a field breaks a model rule.
    pub fn into_new_course(self, owner: Uuid) -> Result<NewCourse, AppError> {
        NewCourse::new(
            owner,
            &self.title,
            self.code.as_deref(),
            self.term.as_deref(),
            self.description,
        )
        .map_err(rejected)
    }
}

/// Body of `PATCH /api/courses/{course_id}`: the allow-list of editable fields.
///
/// An omitted field stays unchanged. `null` clears `code` and `term` and is
/// rejected for the other fields.
#[derive(Debug, Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct UpdateCourseRequest {
    /// The `version` of the course this edit is based on.
    pub version: u32,
    /// New title.
    #[serde(default, deserialize_with = "not_null")]
    pub title: Option<String>,
    /// New catalogue code, or `null` to remove it.
    #[serde(default, deserialize_with = "clearable")]
    pub code: Option<Option<String>>,
    /// New term, or `null` to remove it.
    #[serde(default, deserialize_with = "clearable")]
    pub term: Option<Option<String>>,
    /// New description.
    #[serde(default, deserialize_with = "not_null")]
    pub description: Option<String>,
}

impl UpdateCourseRequest {
    /// Builds the validated edit.
    ///
    /// # Errors
    ///
    /// `422` when a field breaks a model rule.
    pub fn into_changes(self) -> Result<CourseChanges, AppError> {
        CourseChanges::new(
            self.title.as_deref(),
            self.code.as_ref().map(|code| code.as_deref()),
            self.term.as_ref().map(|term| term.as_deref()),
            self.description,
        )
        .map_err(rejected)
    }
}

/// Days a join code works when the request names no expiry.
const DEFAULT_CODE_DAYS: i64 = 30;
/// Furthest accepted expiry of a join code, in days.
const MAX_CODE_DAYS: i64 = 365;

/// `time` moved by whole days.
fn plus_days(time: DateTime, days: i64) -> Option<DateTime> {
    let micros = days.checked_mul(24 * 60 * 60 * 1_000_000)?;
    let micros = time.and_utc().timestamp_micros().checked_add(micros)?;
    ChronoDateTimeUtc::from_timestamp_micros(micros).map(|at| at.naive_utc())
}

/// Body of `POST /api/courses/{course_id}/join-code`.
#[derive(Debug, Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct CreateJoinCodeRequest {
    /// RFC 3339 time at which the code stops working. 30 days from now when
    /// omitted; `null` for a code that does not expire.
    #[serde(default, deserialize_with = "clearable")]
    pub expires_at: Option<Option<String>>,
}

impl CreateJoinCodeRequest {
    /// Resolves the requested expiry relative to `now`.
    ///
    /// # Errors
    ///
    /// `422` unless the time is valid, in the future and at most a year away.
    pub fn expiry(&self, now: DateTime) -> Result<Option<DateTime>, AppError> {
        let requested = match &self.expires_at {
            None => return Ok(plus_days(now, DEFAULT_CODE_DAYS)),
            Some(None) => return Ok(None),
            Some(Some(raw)) => raw,
        };
        ChronoDateTimeWithTimeZone::parse_from_rfc3339(requested)
            .ok()
            .map(|at| at.naive_utc())
            .filter(|at| *at > now && plus_days(now, MAX_CODE_DAYS).is_some_and(|max| *at <= max))
            .map(Some)
            .ok_or_else(|| {
                AppError::UnprocessableEntity(vec![FieldError {
                    field: "expires_at".to_owned(),
                    code: "invalid".to_owned(),
                    message: "must be an RFC 3339 time in the future, at most 365 days away"
                        .to_owned(),
                }])
            })
    }
}

/// Whether a join code can be redeemed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinCodeState {
    /// The code works.
    Active,
    /// The code has passed its expiry.
    Expired,
    /// The server's secret changed since the code was created; create a new one.
    Unusable,
}

/// A join code, shown only to managers of its course.
#[derive(Serialize)]
pub struct JoinCodeResponse {
    /// The code, formatted `XXXX-XXXX-XXXX`; `null` when it is unusable.
    pub code: Option<String>,
    /// Whether it can be redeemed now.
    pub state: JoinCodeState,
    /// When it stops working, RFC 3339 in UTC; `null` when it does not expire.
    pub expires_at: Option<String>,
    /// When it was created, RFC 3339 in UTC.
    pub created_at: String,
}

impl JoinCodeResponse {
    /// Shapes a code as of `now`.
    pub fn new(live: &LiveJoinCode, now: DateTime) -> Self {
        let state = if live.code.is_none() {
            JoinCodeState::Unusable
        } else if live.expires_at.is_some_and(|expiry| expiry <= now) {
            JoinCodeState::Expired
        } else {
            JoinCodeState::Active
        };
        Self {
            code: live.code.as_ref().map(|code| code.display()),
            state,
            expires_at: live.expires_at.map(rfc3339),
            created_at: rfc3339(live.created_at),
        }
    }

    /// Shapes a code as of the current time.
    pub fn current(live: &LiveJoinCode) -> Self {
        Self::new(live, now_utc())
    }
}

/// Body of the join-code endpoints.
#[derive(Serialize)]
pub struct JoinCodeEnvelope {
    /// The live code; `null` when joining is disabled.
    pub join_code: Option<JoinCodeResponse>,
}

/// Body of `POST /api/courses/join`.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct JoinCourseRequest {
    /// The code as typed; case, spaces and hyphens do not matter.
    #[validate(length(min = 1, max = 64))]
    pub code: String,
}

/// Body of a successful `POST /api/courses/join`.
#[derive(Debug, Serialize)]
pub struct JoinCourseResponse {
    /// The course the caller now belongs to.
    pub course_id: Uuid,
    /// The caller's role in it.
    pub role: CourseRole,
    /// Whether the caller already was a member, in which case nothing changed.
    pub already_member: bool,
}

impl From<Redemption> for JoinCourseResponse {
    fn from(redemption: Redemption) -> Self {
        Self {
            course_id: redemption.course_id,
            role: redemption.role,
            already_member: !redemption.joined,
        }
    }
}

/// Query of `GET /api/courses/{course_id}/members`.
#[derive(Debug, Deserialize, Validate)]
pub struct RosterQuery {
    /// Only members with this role.
    pub role: Option<CourseRole>,
    /// Page size, 1 to 100; 20 when absent.
    #[validate(range(min = 1, max = MAX_LIMIT))]
    pub limit: Option<u64>,
    /// `next_cursor` of the previous page.
    pub cursor: Option<String>,
}

/// One entry of `GET /api/courses/{course_id}/members`.
#[derive(Serialize)]
pub struct MemberResponse {
    /// The member's account id.
    pub user_id: Uuid,
    /// Display name.
    pub display_name: String,
    /// Role in the course.
    pub role: CourseRole,
    /// When the member joined, RFC 3339 in UTC.
    pub joined_at: String,
    /// Email address. Absent unless the caller manages the course.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

impl MemberResponse {
    /// Shapes a roster row, dropping the email address unless `with_email`.
    pub fn new(member: RosterMember, with_email: bool) -> Self {
        Self {
            user_id: member.user_id,
            display_name: member.display_name,
            role: member.role,
            joined_at: rfc3339(member.joined_at),
            email: member.email.filter(|_| with_email),
        }
    }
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

/// One course, as returned by the detail and every mutation endpoint.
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
    /// Send this back as `version` when editing the course.
    pub version: u32,
    /// Creation time, RFC 3339 in UTC.
    pub created_at: String,
    /// Last change, RFC 3339 in UTC.
    pub updated_at: String,
}

impl CourseResponse {
    /// Shapes a course for a caller who was authorized to see it.
    pub fn new(
        course: course::Model,
        owner_name: String,
        role: Option<CourseRole>,
        can_manage: bool,
    ) -> Self {
        Self {
            id: course.id,
            title: course.title,
            code: course.code,
            term: course.term,
            description: course.description,
            status: course.status,
            owner: CourseOwner {
                id: course.owner_user_id,
                display_name: owner_name,
            },
            role,
            can_manage,
            published_at: course.published_at.map(rfc3339),
            archived_at: course.archived_at.map(rfc3339),
            version: course.version,
            created_at: rfc3339(course.created_at),
            updated_at: rfc3339(course.updated_at),
        }
    }
}
