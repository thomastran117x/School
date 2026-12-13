//! HTTP handlers for `/api/courses`.
//!
//! Handlers authorize through [`ActiveAccount`] or [`CourseAccess`], call the
//! [`CourseService`](super::service::CourseService) and shape the response.

use axum::{
    Json,
    extract::State,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

use super::{
    CourseRole, CourseStatus,
    access::{CourseAccess, audit},
    dto::{
        CourseResponse, CreateCourseRequest, CreateJoinCodeRequest, JoinCodeEnvelope,
        JoinCodeResponse, JoinCourseRequest, JoinCourseResponse, MemberResponse, MyCourseResponse,
        MyCoursesQuery, RosterQuery, UpdateCourseRequest,
    },
    models::now_utc,
    page::{PageRequest, PageResponse},
    service::CourseError,
    store::{MembershipError, MyCoursesFilter},
};
use crate::{
    error::AppError,
    extract::{ValidatedJson, ValidatedQuery},
    features::auth::{guard::ActiveAccount, identity::Role},
    state::AppState,
    telemetry::AUDIT_TARGET,
};

/// `GET /api/courses/mine`: the courses the caller teaches or takes.
///
/// Most recently joined first. Drafts are listed only for their instructors.
/// `422` for an out-of-range limit, `400` for an unknown role, status or cursor.
pub(super) async fn my_courses(
    State(state): State<AppState>,
    caller: ActiveAccount,
    ValidatedQuery(query): ValidatedQuery<MyCoursesQuery>,
) -> Result<Response, AppError> {
    let page = PageRequest::new(query.limit, query.cursor.as_deref())?;
    let filter = MyCoursesFilter {
        role: query.role,
        status: query.status,
    };
    let courses = state
        .courses
        .my_courses(caller.account().id, filter, page)
        .await?;
    Ok(no_store(PageResponse::new(courses, MyCourseResponse::from)))
}

/// `GET /api/courses/{course_id}`: one course the caller may see.
///
/// `404` for a missing course and for one hidden from the caller, alike.
pub(super) async fn course(
    State(state): State<AppState>,
    access: CourseAccess,
) -> Result<Response, AppError> {
    let owner = owner_name(&state, &access).await?;
    let course = access.course().clone();
    Ok(no_store(shape(&access, course, owner)))
}

/// `POST /api/courses`: creates a draft owned by the caller.
///
/// The caller's **current** global role must be `INSTRUCTOR` or `ADMIN`; they also
/// become an instructor member of the course. Returns `201` with `Location`; `403`
/// for students; `409 duplicate_course_code`; `422` for invalid or unknown fields.
pub(super) async fn create(
    State(state): State<AppState>,
    caller: ActiveAccount,
    ValidatedJson(request): ValidatedJson<CreateCourseRequest>,
) -> Result<Response, AppError> {
    let owner = caller.require_any_role(&[Role::Instructor, Role::Admin])?;
    let course = state
        .courses
        .create(request.into_new_course(owner.id)?)
        .await?;
    audit("course_created", owner.id, course.id);
    let location = HeaderValue::from_str(&format!("/api/courses/{}", course.id))
        .map_err(|_| AppError::internal("course location is not a valid header"))?;
    let body = CourseResponse::new(
        course,
        owner.display_name.clone(),
        Some(CourseRole::Instructor),
        true,
    );
    let mut response = no_store(body);
    *response.status_mut() = StatusCode::CREATED;
    response.headers_mut().insert(header::LOCATION, location);
    Ok(response)
}

/// `PATCH /api/courses/{course_id}`: edits title, code, term or description.
///
/// Requires a manager of the course and the `version` the edit is based on.
/// `409 stale_version` when the course has changed since, `409 course_archived`,
/// `409 duplicate_course_code`, `422` for invalid or unknown fields.
pub(super) async fn update(
    State(state): State<AppState>,
    access: CourseAccess,
    ValidatedJson(request): ValidatedJson<UpdateCourseRequest>,
) -> Result<Response, AppError> {
    access.require_manager()?;
    access.require_writable()?;
    let version = request.version;
    let changes = request.into_changes()?;
    // Read first, so a failure here cannot hide a committed change.
    let owner = owner_name(&state, &access).await?;
    let course = state
        .courses
        .update(access.course().id, version, changes)
        .await?;
    audit("course_updated", access.account().id, course.id);
    Ok(no_store(shape(&access, course, owner)))
}

/// `POST /api/courses/{course_id}/publish`: makes the course visible to members.
///
/// Publishes a draft or restores an archived course. `409 invalid_transition` when
/// it is already published.
pub(super) async fn publish(
    State(state): State<AppState>,
    access: CourseAccess,
) -> Result<Response, AppError> {
    change_status(&state, &access, CourseStatus::Published, "course_published").await
}

/// `POST /api/courses/{course_id}/archive`: makes the course read-only history.
///
/// Memberships and coursework are kept. `409 invalid_transition` when it is already
/// archived.
pub(super) async fn archive(
    State(state): State<AppState>,
    access: CourseAccess,
) -> Result<Response, AppError> {
    change_status(&state, &access, CourseStatus::Archived, "course_archived").await
}

/// Shared body of the lifecycle handlers.
async fn change_status(
    state: &AppState,
    access: &CourseAccess,
    target: CourseStatus,
    event: &'static str,
) -> Result<Response, AppError> {
    access.require_manager()?;
    let owner = owner_name(state, access).await?;
    let course = state
        .courses
        .change_status(access.course().id, target)
        .await?;
    audit(event, access.account().id, course.id);
    Ok(no_store(shape(access, course, owner)))
}

/// `GET /api/courses/{course_id}/join-code`: the live join code, for managers.
///
/// `{"join_code": null}` when joining is disabled.
pub(super) async fn join_code(
    State(state): State<AppState>,
    access: CourseAccess,
) -> Result<Response, AppError> {
    access.require_manager()?;
    let live = state.courses.join_code(access.course().id).await?;
    Ok(no_store(JoinCodeEnvelope {
        join_code: live.as_ref().map(JoinCodeResponse::current),
    }))
}

/// `POST /api/courses/{course_id}/join-code`: creates or replaces the join code.
///
/// The previous code stops working at once. Returns `201` with the new code;
/// `409 course_not_published`, `409 course_archived`, or `422` for a bad expiry.
pub(super) async fn create_join_code(
    State(state): State<AppState>,
    access: CourseAccess,
    ValidatedJson(request): ValidatedJson<CreateJoinCodeRequest>,
) -> Result<Response, AppError> {
    access.require_manager()?;
    access.require_writable()?;
    let expires_at = request.expiry(now_utc())?;
    let (course, actor) = (access.course().id, access.account().id);
    let live = state
        .courses
        .issue_join_code(course, actor, expires_at)
        .await?;
    audit("join_code_created", actor, course);
    let mut response = no_store(JoinCodeEnvelope {
        join_code: Some(JoinCodeResponse::current(&live)),
    });
    *response.status_mut() = StatusCode::CREATED;
    Ok(response)
}

/// `DELETE /api/courses/{course_id}/join-code`: disables joining.
///
/// `204`, also when there is no code. Existing members stay.
pub(super) async fn disable_join_code(
    State(state): State<AppState>,
    access: CourseAccess,
) -> Result<Response, AppError> {
    access.require_manager()?;
    let course = access.course().id;
    state.courses.disable_join_code(course).await?;
    audit("join_code_disabled", access.account().id, course);
    Ok(no_content())
}

/// `GET /api/courses/{course_id}/members`: who teaches and takes the course.
///
/// Every member may list it; only managers also see email addresses. Instructors
/// come first, then members by join time. Deleted accounts are left out.
pub(super) async fn members(
    State(state): State<AppState>,
    access: CourseAccess,
    ValidatedQuery(query): ValidatedQuery<RosterQuery>,
) -> Result<Response, AppError> {
    let page = PageRequest::new(query.limit, query.cursor.as_deref())?;
    let roster = state
        .courses
        .roster(access.course().id, query.role, page)
        .await?;
    let with_email = access.can_manage();
    Ok(no_store(PageResponse::new(roster, |member| {
        MemberResponse::new(member, with_email)
    })))
}

/// `POST /api/courses/{course_id}/leave`: ends the caller's own membership.
///
/// `204`. `409 owner_must_remain` for the owner, `409 course_archived` for an
/// archived course, `403` for an administrator who is not a member.
pub(super) async fn leave(
    State(state): State<AppState>,
    access: CourseAccess,
) -> Result<Response, AppError> {
    access.require_member()?;
    access.require_writable()?;
    let (course, user) = (access.course().id, access.account().id);
    state.courses.leave(course, user).await?;
    audit("course_left", user, course);
    Ok(no_content())
}

/// An empty `204` that must never be cached.
fn no_content() -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `POST /api/courses/join`: joins the course a code opens, as a student.
///
/// `201` with `Location` for a new member, `200` when the caller already was one.
/// Every unusable code is the same `404 invalid_join_code`. Attempts are limited
/// per user, whether or not they succeed, and the limit fails closed.
pub(super) async fn join(
    State(state): State<AppState>,
    caller: ActiveAccount,
    ValidatedJson(request): ValidatedJson<JoinCourseRequest>,
) -> Result<Response, AppError> {
    let user = caller.account().id;
    let limiter = &state.rate_limiter;
    limiter
        .enforce_account(&limiter.policies().course_join, &user.to_string())
        .await?;
    let redemption = state
        .courses
        .redeem_join_code(&request.code, user)
        .await
        .inspect_err(|error| {
            if *error == CourseError::Refused(MembershipError::InvalidJoinCode) {
                tracing::info!(target: AUDIT_TARGET, event = "join_code_rejected", actor_id = %user);
            }
        })?;
    let joined = redemption.joined;
    let location = HeaderValue::from_str(&format!("/api/courses/{}", redemption.course_id))
        .map_err(|_| AppError::internal("course location is not a valid header"))?;
    if joined {
        audit("course_joined", user, redemption.course_id);
    }
    let mut response = no_store(JoinCourseResponse::from(redemption));
    if joined {
        *response.status_mut() = StatusCode::CREATED;
        response.headers_mut().insert(header::LOCATION, location);
    }
    Ok(response)
}

/// Reads the display name of the course's owner.
async fn owner_name(state: &AppState, access: &CourseAccess) -> Result<String, AppError> {
    let owner = access.course().owner_user_id;
    Ok(state.courses.owner_name(owner).await?)
}

/// Shapes `course` with the caller's own role in it.
fn shape(
    access: &CourseAccess,
    course: super::entities::course::Model,
    owner: String,
) -> CourseResponse {
    CourseResponse::new(course, owner, access.role(), access.can_manage())
}

/// Serializes a private response that must never be cached.
fn no_store(body: impl Serialize) -> Response {
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::{
        body::Body,
        http::{Method, Request},
    };
    use http_body_util::BodyExt;
    use sea_orm::prelude::Uuid;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::{
        app,
        config::RateLimitSettings,
        features::{
            auth::{
                identity::AccountStatus,
                service::tests::{FakeIdentityStore, FakeSessions},
                step_up::tests::FakeStepUps,
            },
            courses::service::tests::FakeCourses,
            users::service::DefaultUserService,
        },
        middleware::rate_limit::limiter::tests::offline_limiter,
        state::test_support,
    };

    struct Fixture {
        state: AppState,
        courses: Arc<FakeCourses>,
        teacher: Uuid,
        learner: Uuid,
        outsider: Uuid,
        admin: Uuid,
    }

    async fn fixture() -> Fixture {
        let identities = FakeIdentityStore::default();
        let user = |email: &str, role| identities.insert(email, AccountStatus::Active, role, None);
        let teacher = user("t@example.com", Role::Instructor);
        let learner = user("l@example.com", Role::Student);
        let outsider = user("o@example.com", Role::Instructor);
        let admin = user("a@example.com", Role::Admin);
        let courses = Arc::new(FakeCourses::default());
        let mut state = test_support::default_state().await;
        state.users = Arc::new(DefaultUserService::new(
            Arc::new(identities),
            Arc::new(FakeStepUps::default()),
            Arc::new(FakeSessions::default()),
        ));
        state.courses = courses.clone();
        Fixture {
            state,
            courses,
            teacher,
            learner,
            outsider,
            admin,
        }
    }

    /// Calls the whole application as `user`, optionally with a JSON body.
    async fn call(
        f: &Fixture,
        method: Method,
        path: &str,
        user: Option<Uuid>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(id) = user {
            // The token role is irrelevant: the guards read the stored one.
            let issued = f.state.access_tokens.issue(id, Role::Student).unwrap();
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {}", issued.token));
        }
        let body = match body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = app::router(f.state.clone())
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        if status.is_success() {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(f: &Fixture, path: &str, user: Uuid) -> (StatusCode, Value) {
        call(f, Method::GET, path, Some(user), None).await
    }

    #[tokio::test]
    async fn my_courses_pass_the_caller_filter_and_page_to_the_service() {
        let f = fixture().await;
        let taught = f.courses.insert(f.teacher, CourseStatus::Draft);
        f.courses.insert(f.outsider, CourseStatus::Published);

        let (status, body) = get(&f, "/api/courses/mine", f.teacher).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        let item = &body["items"][0];
        assert_eq!(item["id"], taught.to_string());
        assert_eq!(item["role"], "INSTRUCTOR");
        assert_eq!(item["status"], "DRAFT");
        assert!(item.get("description").is_none());
        assert!(body["next_cursor"].is_null());

        let path = "/api/courses/mine?role=STUDENT&status=ARCHIVED&limit=5";
        get(&f, path, f.teacher).await;
        let requests = f.courses.listed.lock().unwrap();
        let (user, filter, page) = requests.last().unwrap();
        assert_eq!(*user, f.teacher);
        assert_eq!(filter.role, Some(CourseRole::Student));
        assert_eq!(filter.status, Some(CourseStatus::Archived));
        assert_eq!((page.limit, page.after), (5, None));
    }

    #[tokio::test]
    async fn my_courses_reject_bad_queries_and_anonymous_callers() {
        let f = fixture().await;
        for (query, expected) in [
            ("limit=0", StatusCode::UNPROCESSABLE_ENTITY),
            ("limit=101", StatusCode::UNPROCESSABLE_ENTITY),
            ("limit=x", StatusCode::BAD_REQUEST),
            ("role=ADMIN", StatusCode::BAD_REQUEST),
            ("status=draft", StatusCode::BAD_REQUEST),
            ("cursor=nope", StatusCode::BAD_REQUEST),
        ] {
            let path = format!("/api/courses/mine?{query}");
            let (status, _) = get(&f, &path, f.teacher).await;
            assert_eq!(status, expected, "{query}");
        }
        let (status, _) = call(&f, Method::GET, "/api/courses/mine", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(f.courses.listed.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn course_detail_shows_members_and_admins_their_own_view() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        f.courses.enrol(id, f.learner, CourseRole::Student);
        let path = format!("/api/courses/{id}");

        for (user, role, can_manage) in [
            (f.teacher, Value::from("INSTRUCTOR"), true),
            (f.learner, Value::from("STUDENT"), false),
            (f.admin, Value::Null, true),
        ] {
            let (status, body) = get(&f, &path, user).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["id"], id.to_string());
            assert_eq!(body["role"], role);
            assert_eq!(body["can_manage"], can_manage);
            assert_eq!(body["description"], "Foundations.");
            assert_eq!(body["owner"]["id"], f.teacher.to_string());
            assert_eq!(body["owner"]["display_name"], "Owner");
            assert!(body["owner"].get("email").is_none());
        }
    }

    #[tokio::test]
    async fn course_detail_hides_drafts_and_foreign_courses() {
        let f = fixture().await;
        let draft = f.courses.insert(f.teacher, CourseStatus::Draft);
        f.courses.enrol(draft, f.learner, CourseRole::Student);
        let published = f.courses.insert(f.teacher, CourseStatus::Published);

        for (course, user) in [
            (draft, f.learner),
            (published, f.learner),
            (published, f.outsider),
            (Uuid::now_v7(), f.teacher),
        ] {
            let (status, body) = get(&f, &format!("/api/courses/{course}"), user).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["error"]["code"], "not_found");
            assert!(!body.to_string().contains("Introduction"));
        }
    }

    async fn post(f: &Fixture, path: &str, user: Uuid, body: Option<Value>) -> (StatusCode, Value) {
        call(f, Method::POST, path, Some(user), body).await
    }

    async fn patch(f: &Fixture, course: Uuid, user: Uuid, body: Value) -> (StatusCode, Value) {
        let path = format!("/api/courses/{course}");
        call(f, Method::PATCH, &path, Some(user), Some(body)).await
    }

    #[tokio::test]
    async fn instructors_and_admins_create_drafts_they_own_and_teach() {
        let f = fixture().await;
        for user in [f.teacher, f.admin] {
            let body = json!({"title": "  Algorithms ", "code": "CSC201", "term": "Fall 2026"});
            let (status, body) = post(&f, "/api/courses", user, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED);
            assert_eq!(body["title"], "Algorithms");
            assert_eq!(body["status"], "DRAFT");
            assert_eq!(body["description"], "");
            assert_eq!(body["version"], 0);
            assert_eq!(body["owner"]["id"], user.to_string());
            assert_eq!(body["role"], "INSTRUCTOR");
            let path = format!("/api/courses/{}", body["id"].as_str().unwrap());
            assert_eq!(get(&f, &path, user).await.0, StatusCode::OK);
        }
    }

    #[tokio::test]
    async fn students_and_anonymous_callers_cannot_create_courses() {
        let f = fixture().await;
        let body = json!({"title": "Algorithms"});
        let (status, _) = post(&f, "/api/courses", f.learner, Some(body.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call(&f, Method::POST, "/api/courses", None, Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(f.courses.courses.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn creation_rejects_invalid_and_privileged_fields() {
        let f = fixture().await;
        for (body, field) in [
            (json!({}), "title"),
            (json!({"title": "   "}), "title"),
            (json!({"title": "x".repeat(201)}), "title"),
            (json!({"title": "a", "code": ""}), "code"),
            (json!({"title": "a", "term": "x".repeat(65)}), "term"),
            (
                json!({"title": "a", "description": "x".repeat(10_001)}),
                "description",
            ),
            (json!({"title": "a", "status": "PUBLISHED"}), "status"),
            (
                json!({"title": "a", "owner_user_id": f.admin}),
                "owner_user_id",
            ),
        ] {
            let (status, response) = post(&f, "/api/courses", f.teacher, Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
            assert_eq!(response["error"]["fields"][0]["field"], field);
        }
        assert!(f.courses.courses.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn duplicate_codes_are_a_distinct_conflict() {
        let mut f = fixture().await;
        f.state.courses = Arc::new(FakeCourses {
            taken_code: Some("CSC101"),
            ..FakeCourses::default()
        });
        let body = json!({"title": "Again", "code": "CSC101"});
        let (status, body) = post(&f, "/api/courses", f.teacher, Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "duplicate_course_code");
    }

    #[tokio::test]
    async fn managers_edit_whitelisted_fields_with_the_current_version() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Draft);

        let edit = json!({"version": 0, "title": "Renamed", "code": null});
        let (status, body) = patch(&f, id, f.teacher, edit.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["title"], "Renamed");
        assert!(body["code"].is_null());
        assert_eq!(body["term"], "Fall 2026", "omitted fields stay unchanged");
        assert_eq!(body["version"], 1);

        let (status, body) = patch(&f, id, f.teacher, edit).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "stale_version");

        let (status, body) = patch(&f, id, f.admin, json!({"version": 1, "term": "Winter"})).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["role"].is_null(), "an override is not a membership");
    }

    #[tokio::test]
    async fn edits_reject_missing_versions_nulls_and_privileged_fields() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Draft);
        for (body, field) in [
            (json!({"title": "No version"}), "version"),
            (json!({"version": 0, "title": null}), "title"),
            (json!({"version": 0, "title": " "}), "title"),
            (json!({"version": 0, "code": ""}), "code"),
            (json!({"version": 0, "status": "PUBLISHED"}), "status"),
            (
                json!({"version": 0, "owner_user_id": f.learner}),
                "owner_user_id",
            ),
            (json!({"version": 0, "role": "INSTRUCTOR"}), "role"),
        ] {
            let (status, response) = patch(&f, id, f.teacher, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
            assert_eq!(response["error"]["fields"][0]["field"], field);
        }
        assert_eq!(f.courses.courses.lock().unwrap()[&id].version, 0);
    }

    #[tokio::test]
    async fn only_managers_of_the_course_may_change_it() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        f.courses.enrol(id, f.learner, CourseRole::Student);
        for (user, expected) in [
            (f.learner, StatusCode::FORBIDDEN),
            // A global instructor has no rights in someone else's course.
            (f.outsider, StatusCode::NOT_FOUND),
        ] {
            let edit = json!({"version": 0, "title": "Taken over"});
            assert_eq!(patch(&f, id, user, edit).await.0, expected);
            for action in ["publish", "archive"] {
                let path = format!("/api/courses/{id}/{action}");
                assert_eq!(post(&f, &path, user, None).await.0, expected, "{action}");
            }
        }
        let course = f.courses.courses.lock().unwrap()[&id].clone();
        assert_eq!(
            (course.status, course.version),
            (CourseStatus::Published, 0)
        );
    }

    #[tokio::test]
    async fn the_lifecycle_refuses_invalid_moves_and_freezes_archived_courses() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Draft);
        for (action, expected, state) in [
            ("publish", StatusCode::OK, "PUBLISHED"),
            ("publish", StatusCode::CONFLICT, "invalid_transition"),
            ("archive", StatusCode::OK, "ARCHIVED"),
            ("archive", StatusCode::CONFLICT, "invalid_transition"),
        ] {
            let path = format!("/api/courses/{id}/{action}");
            let (status, body) = post(&f, &path, f.teacher, None).await;
            assert_eq!(status, expected, "{action}");
            if status == StatusCode::OK {
                assert_eq!(body["status"], state);
            } else {
                assert_eq!(body["error"]["code"], state);
            }
        }
        let edit = json!({"version": 2, "title": "Rewrite history"});
        let (status, body) = patch(&f, id, f.teacher, edit).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "course_archived");

        let path = format!("/api/courses/{id}/publish");
        let (status, body) = post(&f, &path, f.teacher, None).await;
        assert_eq!(status, StatusCode::OK, "an archived course can be restored");
        assert!(body["archived_at"].is_null());
    }

    #[tokio::test]
    async fn managers_create_read_replace_and_disable_the_join_code() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        let path = format!("/api/courses/{id}/join-code");

        let (status, body) = get(&f, &path, f.teacher).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["join_code"].is_null());

        let (status, first) = post(&f, &path, f.teacher, Some(json!({}))).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(first["join_code"]["state"], "active");
        assert!(first["join_code"]["expires_at"].is_string(), "30 days");
        let code = first["join_code"]["code"].as_str().unwrap().to_owned();
        assert_eq!(code.len(), 14);
        let (_, read) = get(&f, &path, f.teacher).await;
        assert_eq!(read["join_code"]["code"], code);

        let (_, second) = post(&f, &path, f.admin, Some(json!({"expires_at": null}))).await;
        assert_ne!(second["join_code"]["code"], code);
        assert!(second["join_code"]["expires_at"].is_null());

        for _ in 0..2 {
            let (status, _) = call(&f, Method::DELETE, &path, Some(f.teacher), None).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        let (_, body) = get(&f, &path, f.teacher).await;
        assert!(body["join_code"].is_null());
    }

    #[tokio::test]
    async fn join_codes_are_hidden_from_everyone_but_managers() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        f.courses.enrol(id, f.learner, CourseRole::Student);
        let path = format!("/api/courses/{id}/join-code");
        post(&f, &path, f.teacher, Some(json!({}))).await;
        for (user, expected) in [
            (f.learner, StatusCode::FORBIDDEN),
            (f.outsider, StatusCode::NOT_FOUND),
        ] {
            for (method, body) in [
                (Method::GET, None),
                (Method::POST, Some(json!({}))),
                (Method::DELETE, None),
            ] {
                let (status, body) = call(&f, method, &path, Some(user), body).await;
                assert_eq!(status, expected);
                assert!(body.get("join_code").is_none());
            }
        }
        assert_eq!(f.courses.codes.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn join_codes_need_a_published_course_and_a_sensible_expiry() {
        let f = fixture().await;
        for (status, code) in [
            (CourseStatus::Draft, "course_not_published"),
            (CourseStatus::Archived, "course_archived"),
        ] {
            let id = f.courses.insert(f.teacher, status);
            let path = format!("/api/courses/{id}/join-code");
            let (status, body) = post(&f, &path, f.teacher, Some(json!({}))).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(body["error"]["code"], code);
        }
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        let path = format!("/api/courses/{id}/join-code");
        for expires_at in ["2020-01-01T00:00:00Z", "2999-01-01T00:00:00Z", "tomorrow"] {
            let body = json!({"expires_at": expires_at});
            let (status, body) = post(&f, &path, f.teacher, Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{expires_at}");
            assert_eq!(body["error"]["fields"][0]["field"], "expires_at");
        }
    }

    #[tokio::test]
    async fn a_valid_code_enrols_a_student_once() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        let path = format!("/api/courses/{id}/join-code");
        let (_, body) = post(&f, &path, f.teacher, Some(json!({}))).await;
        let code = body["join_code"]["code"].as_str().unwrap().to_lowercase();

        for (status, already_member) in [(StatusCode::CREATED, false), (StatusCode::OK, true)] {
            let body = json!({"code": code.replace('-', " ")});
            let (actual, body) = post(&f, "/api/courses/join", f.learner, Some(body)).await;
            assert_eq!(actual, status);
            assert_eq!(body["course_id"], id.to_string());
            assert_eq!(body["role"], "STUDENT");
            assert_eq!(body["already_member"], already_member);
        }
        // Redeeming their own code does not demote an instructor.
        let (status, body) = post(
            &f,
            "/api/courses/join",
            f.teacher,
            Some(json!({"code": code})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["role"], "INSTRUCTOR");
    }

    #[tokio::test]
    async fn unusable_codes_share_one_answer_and_need_a_signed_in_user() {
        let f = fixture().await;
        for code in ["0000-0000-0000", "short", "not a code at all"] {
            let body = json!({"code": code});
            let (status, body) = post(&f, "/api/courses/join", f.learner, Some(body)).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["error"]["code"], "invalid_join_code");
        }
        for body in [
            json!({"code": ""}),
            json!({"code": "x".repeat(65)}),
            json!({"code": "0000-0000-0000", "role": "INSTRUCTOR"}),
            json!({"code": "0000-0000-0000", "user_id": f.teacher}),
        ] {
            let (status, _) = post(&f, "/api/courses/join", f.learner, Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        }
        let body = Some(json!({"code": "0000-0000-0000"}));
        let (status, _) = call(&f, Method::POST, "/api/courses/join", None, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn joining_fails_closed_when_the_rate_limiter_is_down() {
        let mut f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        let path = format!("/api/courses/{id}/join-code");
        let (_, body) = post(&f, &path, f.teacher, Some(json!({}))).await;
        let code = body["join_code"]["code"].clone();
        f.state.rate_limiter = offline_limiter(&RateLimitSettings::default()).await.0;

        let body = json!({"code": code});
        let (status, body) = post(&f, "/api/courses/join", f.learner, Some(body)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"]["code"], "rate_limit_unavailable");
        assert_eq!(f.courses.roles.lock().unwrap().len(), 1, "nobody joined");
    }

    #[tokio::test]
    async fn rosters_show_email_addresses_only_to_managers() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        f.courses.enrol(id, f.learner, CourseRole::Student);
        let path = format!("/api/courses/{id}/members");
        for (user, sees_email) in [(f.teacher, true), (f.admin, true), (f.learner, false)] {
            let (status, body) = get(&f, &path, user).await;
            assert_eq!(status, StatusCode::OK);
            let items = body["items"].as_array().unwrap();
            assert_eq!(items.len(), 2);
            for item in items {
                assert_eq!(item["display_name"], "Member");
                assert_eq!(item.get("email").is_some(), sees_email);
                assert!(item.get("status").is_none());
            }
        }
        let (_, body) = get(&f, &format!("{path}?role=STUDENT"), f.learner).await;
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        assert_eq!(body["items"][0]["user_id"], f.learner.to_string());
    }

    #[tokio::test]
    async fn rosters_are_hidden_from_nonmembers_and_validate_queries() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        let path = format!("/api/courses/{id}/members");
        for user in [f.outsider, f.learner] {
            let (status, body) = get(&f, &path, user).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert!(body.get("items").is_none());
        }
        let (status, _) = call(&f, Method::GET, &path, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        for (query, expected) in [
            ("limit=500", StatusCode::UNPROCESSABLE_ENTITY),
            ("role=OWNER", StatusCode::BAD_REQUEST),
            ("cursor=x", StatusCode::BAD_REQUEST),
        ] {
            let (status, _) = get(&f, &format!("{path}?{query}"), f.teacher).await;
            assert_eq!(status, expected, "{query}");
        }
    }

    #[tokio::test]
    async fn students_leave_once_and_lose_access() {
        let f = fixture().await;
        let id = f.courses.insert(f.teacher, CourseStatus::Published);
        f.courses.enrol(id, f.learner, CourseRole::Student);
        let path = format!("/api/courses/{id}/leave");
        let (status, _) = post(&f, &path, f.learner, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        for (method, path) in [
            (Method::POST, path),
            (Method::GET, format!("/api/courses/{id}")),
        ] {
            let (status, _) = call(&f, method, &path, Some(f.learner), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn owners_admins_and_members_of_archived_courses_cannot_leave() {
        let f = fixture().await;
        let open = f.courses.insert(f.teacher, CourseStatus::Published);
        let archived = f.courses.insert(f.teacher, CourseStatus::Archived);
        f.courses.enrol(archived, f.learner, CourseRole::Student);
        for (course, user, expected, code) in [
            (open, f.teacher, StatusCode::CONFLICT, "owner_must_remain"),
            (open, f.admin, StatusCode::FORBIDDEN, "forbidden"),
            (archived, f.learner, StatusCode::CONFLICT, "course_archived"),
        ] {
            let path = format!("/api/courses/{course}/leave");
            let (status, body) = post(&f, &path, user, None).await;
            assert_eq!(status, expected);
            assert_eq!(body["error"]["code"], code);
        }
        assert_eq!(f.courses.roles.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn course_store_outages_are_503() {
        let mut f = fixture().await;
        f.state.courses = Arc::new(FakeCourses {
            unavailable: true,
            ..FakeCourses::default()
        });
        for path in [
            "/api/courses/mine".to_owned(),
            format!("/api/courses/{}", Uuid::now_v7()),
        ] {
            let (status, body) = get(&f, &path, f.teacher).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["error"]["code"], "service_unavailable");
        }
    }
}
