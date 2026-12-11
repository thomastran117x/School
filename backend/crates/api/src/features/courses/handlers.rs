//! HTTP handlers for `/api/courses`.
//!
//! Handlers authorize through [`ActiveAccount`] or [`CourseAccess`], call the
//! [`CourseService`](super::service::CourseService) and shape the response.

use axum::{
    Json,
    extract::State,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

use super::{
    access::CourseAccess,
    dto::{CourseResponse, MyCourseResponse, MyCoursesQuery},
    page::{PageRequest, PageResponse},
    store::MyCoursesFilter,
};
use crate::{
    error::AppError, extract::ValidatedQuery, features::auth::guard::ActiveAccount, state::AppState,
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
    let owner = state
        .courses
        .owner_name(access.course().owner_user_id)
        .await?;
    Ok(no_store(CourseResponse::new(&access, owner)))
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
        http::{Method, Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use sea_orm::prelude::Uuid;
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;
    use crate::{
        app,
        features::{
            auth::{
                identity::{AccountStatus, Role},
                service::tests::{FakeIdentityStore, FakeSessions},
                step_up::tests::FakeStepUps,
            },
            courses::{CourseRole, CourseStatus, service::tests::FakeCourses},
            users::service::DefaultUserService,
        },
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
