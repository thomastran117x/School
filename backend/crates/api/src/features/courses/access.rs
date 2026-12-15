//! Course-scoped authorization, shared by every feature that works inside a course.
//!
//! [`CourseAccess`] is an extractor for routes with a `{course_id}` path segment.
//! It re-reads the caller's account ([`ActiveAccount`]) and, in one query, the
//! course and the caller's membership. The role never comes from the request or
//! the access token.
//!
//! | Caller | Draft | Published or archived | Managing |
//! | --- | --- | --- | --- |
//! | Course instructor | visible | visible | allowed |
//! | Course student | `404` | visible | `403` |
//! | Anyone else, including a global instructor | `404` | `404` | `404` |
//! | Global administrator | visible (audited) | visible (audited) | allowed (audited) |
//!
//! A course the caller may not see gives the same `404` as one that does not
//! exist, so ids cannot be probed. Global and course roles never convert into
//! each other: a global `INSTRUCTOR` has no rights in other people's courses, and
//! a course instructor gains nothing outside the course. The only global override
//! is `ADMIN`, and each use of it emits an `audit` log event with ids only.
//!
//! The extractor decides visibility. Handlers then state what the operation needs
//! with one of the `require_*` predicates. Writes that depend on the course
//! status must check it again inside their transaction, because the course can
//! change after the guard has read it.

use std::sync::Arc;

use axum::{
    extract::{FromRef, FromRequestParts},
    http::request::Parts,
};
use sea_orm::prelude::Uuid;
use serde::Deserialize;
use validator::Validate;

use super::{
    CourseStatus,
    entities::course,
    membership::CourseRole,
    service::{CourseRecord, CourseService},
};
use crate::{
    error::AppError,
    extract::ValidatedPath,
    features::{
        auth::{
            access_token::AuthenticatedPrincipal,
            guard::ActiveAccount,
            identity::{Role, UserAccount},
        },
        users::service::UserService,
    },
    telemetry::AUDIT_TARGET,
};

/// The course segment of a route. Other path parameters are ignored, so nested
/// routes can extract theirs separately.
#[derive(Deserialize, Validate)]
struct CoursePath {
    /// The course named by the route.
    course_id: Uuid,
}

/// The conflict returned by every write to an archived course.
pub(crate) const COURSE_ARCHIVED: AppError = AppError::ConflictWith {
    code: "course_archived",
    message: "this course is archived and read-only",
};

/// A caller who may see the course named by the route's `{course_id}`.
#[derive(Debug)]
pub struct CourseAccess {
    account: UserAccount,
    course: course::Model,
    role: Option<CourseRole>,
}

impl CourseAccess {
    /// Applies the visibility rules to a looked-up course.
    ///
    /// # Errors
    ///
    /// [`AppError::NotFound`] when the course does not exist or the account may
    /// not know that it does.
    pub(crate) fn resolve(
        account: UserAccount,
        record: Option<CourseRecord>,
    ) -> Result<Self, AppError> {
        let CourseRecord { course, role } = record.ok_or(AppError::NotFound)?;
        let visible_to_member = match role {
            Some(CourseRole::Instructor) => true,
            Some(CourseRole::Student) => course.status != CourseStatus::Draft,
            None => false,
        };
        if !visible_to_member {
            if account.role != Role::Admin {
                tracing::debug!("request rejected: course not visible to the caller");
                return Err(AppError::NotFound);
            }
            audit("admin_course_access", account.id, course.id);
        }
        Ok(Self {
            account,
            course,
            role,
        })
    }

    /// Run the course guard against a store test fixture without an HTTP request.
    #[cfg(test)]
    pub(crate) fn for_test(account: UserAccount, record: CourseRecord) -> Result<Self, AppError> {
        Self::resolve(account, Some(record))
    }

    /// The caller's current account.
    pub fn account(&self) -> &UserAccount {
        &self.account
    }

    /// The course as read by the guard.
    pub fn course(&self) -> &course::Model {
        &self.course
    }

    /// The caller's membership role; `None` for an administrator who is not a
    /// member.
    pub fn role(&self) -> Option<CourseRole> {
        self.role
    }

    /// Whether the caller may manage the course: a course instructor or a global
    /// administrator. Records nothing; use it to shape a response, and
    /// [`Self::require_manager`] to authorize an operation.
    pub fn can_manage(&self) -> bool {
        self.role == Some(CourseRole::Instructor) || self.account.role == Role::Admin
    }

    /// Requires a membership of any role, so an administrator who is only looking
    /// in does not pass.
    ///
    /// # Errors
    ///
    /// [`AppError::Forbidden`] when the caller is not a member.
    pub fn require_member(&self) -> Result<CourseRole, AppError> {
        self.role.ok_or(AppError::Forbidden)
    }

    /// Requires the caller to take the course, for example to submit work.
    /// Instructors and administrators do not pass.
    ///
    /// # Errors
    ///
    /// [`AppError::Forbidden`] for every other caller.
    pub fn require_student(&self) -> Result<(), AppError> {
        match self.role {
            Some(CourseRole::Student) => Ok(()),
            _ => Err(AppError::Forbidden),
        }
    }

    /// Requires the caller to teach the course or be a global administrator. An
    /// administrator who is not an instructor of the course is audited.
    ///
    /// # Errors
    ///
    /// [`AppError::Forbidden`] for students of the course.
    pub fn require_manager(&self) -> Result<(), AppError> {
        if self.role == Some(CourseRole::Instructor) {
            return Ok(());
        }
        if self.account.role == Role::Admin {
            audit("admin_course_manage", self.account.id, self.course.id);
            return Ok(());
        }
        Err(AppError::Forbidden)
    }

    /// Requires the course to accept changes, that is, not to be archived.
    ///
    /// # Errors
    ///
    /// `409 course_archived` for an archived course.
    pub fn require_writable(&self) -> Result<(), AppError> {
        if self.course.status == CourseStatus::Archived {
            Err(COURSE_ARCHIVED)
        } else {
            Ok(())
        }
    }
}

/// Records a security-relevant action on a course, with ids only.
pub(crate) fn audit(event: &'static str, actor: Uuid, course: Uuid) {
    tracing::info!(target: AUDIT_TARGET, event, actor_id = %actor, course_id = %course);
}

impl<S> FromRequestParts<S> for CourseAccess
where
    S: Send + Sync,
    AuthenticatedPrincipal: FromRequestParts<S, Rejection = AppError>,
    Arc<dyn UserService>: FromRef<S>,
    Arc<dyn CourseService>: FromRef<S>,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        // Authentication first, so anonymous callers learn nothing about the path.
        let account = ActiveAccount::from_request_parts(parts, state)
            .await?
            .into_account();
        let ValidatedPath(path) =
            ValidatedPath::<CoursePath>::from_request_parts(parts, state).await?;
        let courses = Arc::<dyn CourseService>::from_ref(state);
        let record = courses.find_for(path.course_id, account.id).await?;
        Self::resolve(account, record)
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        Json, Router,
        body::Body,
        http::{Request, StatusCode, header},
        routing::get,
    };
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::{
        features::{
            auth::{
                identity::AccountStatus,
                service::tests::{FakeIdentityStore, FakeSessions},
                step_up::tests::FakeStepUps,
            },
            courses::service::tests::FakeCourses,
            users::service::DefaultUserService,
        },
        state::{AppState, test_support},
    };

    async fn view(access: CourseAccess) -> Json<Value> {
        Json(json!({"course": access.course().id, "role": format!("{:?}", access.role())}))
    }

    async fn member(access: CourseAccess) -> Result<StatusCode, AppError> {
        access.require_member().map(|_| StatusCode::NO_CONTENT)
    }

    async fn student(access: CourseAccess) -> Result<StatusCode, AppError> {
        access.require_student().map(|()| StatusCode::NO_CONTENT)
    }

    async fn manager(access: CourseAccess) -> Result<StatusCode, AppError> {
        access.require_manager().map(|()| StatusCode::NO_CONTENT)
    }

    async fn writable(access: CourseAccess) -> Result<StatusCode, AppError> {
        access.require_writable().map(|()| StatusCode::NO_CONTENT)
    }

    /// Test-only routes with one predicate each, on the real application state.
    fn app(state: AppState) -> Router {
        Router::new()
            .route("/c/{course_id}", get(view))
            .route("/c/{course_id}/member", get(member))
            .route("/c/{course_id}/student", get(student))
            .route("/c/{course_id}/manager", get(manager))
            .route("/c/{course_id}/writable", get(writable))
            .route("/c/{course_id}/nested/{item_id}", get(view))
            .with_state(state)
    }

    struct Fixture {
        state: AppState,
        /// Instructor member of every course except `foreign`; globally a student.
        teacher: Uuid,
        /// Student member of every course except `foreign`, and instructor of `foreign`.
        learner: Uuid,
        /// Globally an instructor, member of nothing.
        outsider: Uuid,
        admin: Uuid,
        demoted: Uuid,
        disabled: Uuid,
        draft: Uuid,
        published: Uuid,
        archived: Uuid,
        foreign: Uuid,
    }

    async fn fixture() -> Fixture {
        let identities = FakeIdentityStore::default();
        let user = |email: &str, status, role| identities.insert(email, status, role, None);
        let teacher = user("t@example.com", AccountStatus::Active, Role::Student);
        let learner = user("l@example.com", AccountStatus::Active, Role::Student);
        let outsider = user("o@example.com", AccountStatus::Active, Role::Instructor);
        let admin = user("a@example.com", AccountStatus::Active, Role::Admin);
        // An administrator demoted after their token was issued.
        let demoted = user("d@example.com", AccountStatus::Active, Role::Student);
        let disabled = user("x@example.com", AccountStatus::Disabled, Role::Student);

        let courses = FakeCourses::default();
        let [draft, published, archived] = [
            CourseStatus::Draft,
            CourseStatus::Published,
            CourseStatus::Archived,
        ]
        .map(|status| {
            let id = courses.insert(teacher, status);
            courses.enrol(id, learner, CourseRole::Student);
            courses.enrol(id, disabled, CourseRole::Instructor);
            id
        });
        let foreign = courses.insert(learner, CourseStatus::Published);

        let mut state = test_support::default_state().await;
        state.users = Arc::new(DefaultUserService::new(
            Arc::new(identities),
            Arc::new(FakeStepUps::default()),
            Arc::new(FakeSessions::default()),
        ));
        state.courses = Arc::new(courses);
        Fixture {
            state,
            teacher,
            learner,
            outsider,
            admin,
            demoted,
            disabled,
            draft,
            published,
            archived,
            foreign,
        }
    }

    /// Requests `path` as `user`, whose token claims `claimed`.
    async fn call(state: &AppState, path: &str, user: Option<(Uuid, Role)>) -> (StatusCode, Value) {
        let mut builder = Request::builder().uri(path);
        if let Some((id, claimed)) = user {
            let token = state.access_tokens.issue(id, claimed).unwrap().token;
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = app(state.clone())
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn status(f: &Fixture, course: Uuid, predicate: &str, user: Uuid, claimed: Role) -> u16 {
        let path = format!("/c/{course}{predicate}");
        call(&f.state, &path, Some((user, claimed)))
            .await
            .0
            .as_u16()
    }

    #[tokio::test]
    async fn visibility_follows_membership_and_course_status() {
        let f = fixture().await;
        for (name, user, role, expected) in [
            ("teacher", f.teacher, Role::Student, [200, 200, 200, 404]),
            ("learner", f.learner, Role::Student, [404, 200, 200, 200]),
            ("outsider", f.outsider, Role::Instructor, [404; 4]),
            ("admin", f.admin, Role::Admin, [200; 4]),
            ("demoted admin", f.demoted, Role::Admin, [404; 4]),
            ("disabled teacher", f.disabled, Role::Student, [401; 4]),
        ] {
            for (course, expected) in [f.draft, f.published, f.archived, f.foreign]
                .into_iter()
                .zip(expected)
            {
                assert_eq!(status(&f, course, "", user, role).await, expected, "{name}");
            }
        }
    }

    #[tokio::test]
    async fn predicates_use_the_role_held_in_that_course() {
        let f = fixture().await;
        // [member, student, manager] on the published and then the foreign course.
        for (name, user, role, published, foreign) in [
            (
                "teacher",
                f.teacher,
                Role::Student,
                [204, 403, 204],
                [404; 3],
            ),
            (
                "learner",
                f.learner,
                Role::Student,
                [204, 204, 403],
                [204, 403, 204],
            ),
            ("outsider", f.outsider, Role::Instructor, [404; 3], [404; 3]),
            (
                "admin",
                f.admin,
                Role::Admin,
                [403, 403, 204],
                [403, 403, 204],
            ),
            // The token still claims ADMIN; only the stored role counts.
            ("demoted admin", f.demoted, Role::Admin, [404; 3], [404; 3]),
            ("disabled", f.disabled, Role::Student, [401; 3], [401; 3]),
        ] {
            for (course, expected) in [(f.published, published), (f.foreign, foreign)] {
                for (predicate, expected) in ["/member", "/student", "/manager"]
                    .into_iter()
                    .zip(expected)
                {
                    assert_eq!(
                        status(&f, course, predicate, user, role).await,
                        expected,
                        "{name} {predicate}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn a_course_role_gives_no_global_administrator_access() {
        let f = fixture().await;
        // Teaching three courses and claiming ADMIN opens nothing elsewhere.
        for predicate in ["", "/member", "/manager"] {
            assert_eq!(
                status(&f, f.foreign, predicate, f.teacher, Role::Admin).await,
                404
            );
        }
    }

    #[tokio::test]
    async fn archived_courses_are_not_writable() {
        let f = fixture().await;
        for (course, expected) in [(f.draft, 204), (f.published, 204), (f.archived, 409)] {
            let actual = status(&f, course, "/writable", f.teacher, Role::Student).await;
            assert_eq!(actual, expected);
        }
        let path = format!("/c/{}/writable", f.archived);
        let (_, body) = call(&f.state, &path, Some((f.teacher, Role::Student))).await;
        assert_eq!(body["error"]["code"], "course_archived");
    }

    #[tokio::test]
    async fn hidden_and_missing_courses_are_indistinguishable() {
        let f = fixture().await;
        let caller = Some((f.outsider, Role::Instructor));
        let missing = Uuid::now_v7();
        let mut bodies = Vec::new();
        for course in [f.draft, f.published, f.archived, missing] {
            let (status, mut body) = call(&f.state, &format!("/c/{course}"), caller).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            body["error"]["request_id"] = Value::Null;
            bodies.push(body);
        }
        assert!(bodies.windows(2).all(|pair| pair[0] == pair[1]));
    }

    #[tokio::test]
    async fn anonymous_callers_are_401_before_the_path_is_read() {
        let f = fixture().await;
        for course in [f.published.to_string(), "not-a-uuid".to_owned()] {
            let (status, _) = call(&f.state, &format!("/c/{course}"), None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let caller = Some((f.teacher, Role::Student));
        let (status, _) = call(&f.state, "/c/not-a-uuid", caller).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn nested_routes_resolve_the_course_and_outages_are_503() {
        let mut f = fixture().await;
        let caller = Some((f.learner, Role::Student));
        let path = format!("/c/{}/nested/42", f.published);
        let (status, body) = call(&f.state, &path, caller).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["course"], f.published.to_string());
        assert_eq!(body["role"], "Some(Student)");

        f.state.courses = Arc::new(FakeCourses {
            unavailable: true,
            ..FakeCourses::default()
        });
        let (status, body) = call(&f.state, &path, caller).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"]["code"], "service_unavailable");
    }
}
