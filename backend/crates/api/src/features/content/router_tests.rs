//! Router authorization and transport checks without external services.

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use sea_orm::prelude::Uuid;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

use super::{
    dto::Hierarchy,
    service::{Change, ContentService, Outcome, Scope},
};
use crate::{
    app,
    error::AppError,
    features::{
        auth::{
            identity::{AccountStatus, Role},
            service::tests::{FakeIdentityStore, FakeSessions},
            step_up::tests::FakeStepUps,
        },
        courses::{CourseRole, CourseStatus, access::CourseAccess, service::tests::FakeCourses},
        users::service::DefaultUserService,
    },
    state::{AppState, test_support},
};

struct Stub {
    course: Uuid,
    module: Uuid,
    teacher: Uuid,
}

#[async_trait]
impl ContentService for Stub {
    async fn list(&self, access: &CourseAccess) -> Result<Hierarchy, AppError> {
        Ok(Hierarchy::new(
            self.course,
            vec![],
            access.role() == Some(CourseRole::Instructor),
            access.can_manage(),
        ))
    }
    async fn parent(&self, id: Uuid) -> Result<(Uuid, bool), AppError> {
        Ok((self.course, id == self.module))
    }
    async fn apply(&self, scope: Scope, change: Change) -> Result<Outcome, AppError> {
        assert_eq!((scope.actor, scope.course), (self.teacher, self.course));
        if let Some(id) = scope.module {
            assert_eq!(id, self.module);
        }
        match change {
            Change::Reorder(order) => Ok(Outcome::Ordered(order)),
            Change::Delete(_) => Ok(Outcome::Deleted),
            _ => Err(AppError::DependencyUnavailable),
        }
    }
}

async fn call(
    state: &AppState,
    user: Option<Uuid>,
    method: &str,
    path: &str,
    body: Value,
) -> StatusCode {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(user) = user {
        let token = state.access_tokens.issue(user, Role::Admin).unwrap().token;
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app::router(state.clone())
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    if response.status() == StatusCode::OK {
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
    response.status()
}

#[tokio::test]
async fn both_collections_require_live_instructor_membership_before_parsing_writes() {
    let ids = FakeIdentityStore::default();
    let add = |role, status| {
        ids.insert(
            &format!("{}@example.com", Uuid::now_v7()),
            status,
            role,
            None,
        )
    };
    let teacher = add(Role::Student, AccountStatus::Active);
    let student = add(Role::Student, AccountStatus::Active);
    let admin = add(Role::Admin, AccountStatus::Active);
    let outsider = add(Role::Instructor, AccountStatus::Active);
    let disabled = add(Role::Instructor, AccountStatus::Disabled);
    let courses = FakeCourses::default();
    let course = courses.insert(teacher, CourseStatus::Published);
    courses.enrol(course, student, CourseRole::Student);
    courses.enrol(course, disabled, CourseRole::Instructor);
    let archive = courses.insert(teacher, CourseStatus::Archived);
    let module = Uuid::now_v7();
    let mut state = test_support::default_state().await;
    state.users = Arc::new(DefaultUserService::new(
        Arc::new(ids),
        Arc::new(FakeStepUps::default()),
        Arc::new(FakeSessions::default()),
    ));
    state.courses = Arc::new(courses);
    state.content = Arc::new(Stub {
        course,
        module,
        teacher,
    });
    let modules = format!("/api/courses/{course}/modules");
    let materials = format!("/api/modules/{module}/materials");
    for (caller, status) in [
        (None, 401),
        (Some(teacher), 200),
        (Some(student), 200),
        (Some(admin), 200),
        (Some(outsider), 404),
        (Some(disabled), 401),
    ] {
        assert_eq!(
            call(&state, caller, "GET", &modules, Value::Null).await,
            status
        );
    }
    for path in [&modules, &materials] {
        for method in ["POST", "PATCH", "DELETE"] {
            for (caller, status) in [
                (None, 401),
                (Some(student), 403),
                (Some(admin), 403),
                (Some(outsider), 404),
                (Some(disabled), 401),
            ] {
                assert_eq!(call(&state, caller, method, path, json!({})).await, status);
            }
        }
        let editor = Some(teacher);
        assert_eq!(
            call(&state, editor, "POST", path, json!({"title":"New"})).await,
            503
        );
        assert_eq!(
            call(
                &state,
                editor,
                "PATCH",
                path,
                json!({"ordered_ids":[],"order_token":"test"})
            )
            .await,
            200
        );
        assert_eq!(
            call(
                &state,
                editor,
                "DELETE",
                &format!("{path}?id={module}&version=0"),
                Value::Null
            )
            .await,
            204
        );
        for body in [
            json!({"id":module,"version":1}),
            json!({"id":module,"title":"missing version"}),
            json!({"id":module,"version":1,"title":null}),
            json!({"id":module,"version":1,"position":5}),
            json!({"id":module,"version":1,"ordered_ids":[],"order_token":"test"}),
            json!({"id":module,"version":1,"payload":{"material_type":"TEXT","body":"x","file_id":module}}),
        ] {
            assert_eq!(call(&state, editor, "PATCH", path, body).await, 422);
        }
    }
    assert_eq!(
        call(
            &state,
            Some(student),
            "POST",
            &format!("/api/modules/{teacher}/materials"),
            json!({})
        )
        .await,
        404
    );
    assert_eq!(
        call(
            &state,
            Some(teacher),
            "POST",
            &format!("/api/courses/{archive}/modules"),
            json!({})
        )
        .await,
        409
    );
    assert_eq!(
        call(
            &state,
            Some(teacher),
            "POST",
            "/api/modules/bad/materials",
            json!({})
        )
        .await,
        400
    );
}
