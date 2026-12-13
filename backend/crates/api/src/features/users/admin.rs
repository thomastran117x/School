//! Administration of global account roles, mounted below `/api/admin/users`.
//!
//! - `GET /?email=` finds one live account by its exact address.
//! - `PUT /{user_id}/instructor` grants the global instructor role.
//! - `DELETE /{user_id}/instructor` revokes it.
//!
//! Every route requires the caller's **current** role to be `ADMIN`, read from
//! MySQL, so a demoted administrator is refused even with an unexpired token.
//! This is the only HTTP path that changes a role, and it can neither create nor
//! change an administrator. Each change is recorded in `account_role_changes`
//! and as an `audit` log event.
//!
//! The instructor role only allows creating courses. Revoking it leaves existing
//! course memberships alone: the user keeps teaching the courses they are an
//! `INSTRUCTOR` member of.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use sea_orm::{ActiveEnum, prelude::Uuid};
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::{
    error::{AppError, FieldError},
    extract::{ValidatedPath, ValidatedQuery},
    features::auth::{
        guard::ActiveAccount,
        identity::{EmailAddress, Role, UserAccount},
    },
    state::AppState,
};

/// Builds the router mounted below `/api/admin/users`.
pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/", get(find_user)).route(
        "/{user_id}/instructor",
        put(grant_instructor).delete(revoke_instructor),
    )
}

/// Query of `GET /api/admin/users`.
#[derive(Deserialize, Validate)]
struct FindUserQuery {
    /// The exact address to look up, in any letter case.
    email: String,
}

/// Path of the role endpoints.
#[derive(Deserialize, Validate)]
struct UserPath {
    /// The account to change.
    user_id: Uuid,
}

/// Body of `GET /api/admin/users`: what an administrator needs to pick an account.
#[derive(Debug, Serialize)]
struct AdminUser {
    /// Account id.
    id: Uuid,
    /// Email address as entered.
    email: Option<String>,
    /// Display name.
    display_name: String,
    /// `STUDENT`, `INSTRUCTOR` or `ADMIN`.
    role: String,
    /// Whether the email address has been verified.
    email_verified: bool,
}

impl From<UserAccount> for AdminUser {
    fn from(account: UserAccount) -> Self {
        Self {
            id: account.id,
            email: account.email,
            display_name: account.display_name,
            role: account.role.to_value(),
            email_verified: account.email_verified,
        }
    }
}

/// `GET /api/admin/users?email=`: finds one live account by exact address.
///
/// `404` when no live account has it, `422` for an invalid address, `403` for
/// callers who are not administrators.
async fn find_user(
    State(state): State<AppState>,
    caller: ActiveAccount,
    ValidatedQuery(query): ValidatedQuery<FindUserQuery>,
) -> Result<Response, AppError> {
    caller.require_role(Role::Admin)?;
    let email = EmailAddress::parse(&query.email).map_err(|_| {
        AppError::UnprocessableEntity(vec![FieldError {
            field: "email".to_owned(),
            code: "email".to_owned(),
            message: "must be a valid email address".to_owned(),
        }])
    })?;
    let account = state.users.find_by_email(&email).await?;
    Ok(no_store(Json(AdminUser::from(account)).into_response()))
}

/// `PUT /api/admin/users/{user_id}/instructor`: lets the account create courses.
///
/// `204`, also when it already could; `404` for a missing or closed account;
/// `409 email_unverified` or `409 administrator_role` when it is not eligible.
async fn grant_instructor(
    State(state): State<AppState>,
    caller: ActiveAccount,
    ValidatedPath(path): ValidatedPath<UserPath>,
) -> Result<Response, AppError> {
    set_instructor(&state, &caller, path.user_id, true).await
}

/// `DELETE /api/admin/users/{user_id}/instructor`: stops the account from
/// creating courses. Existing course memberships are kept.
///
/// `204`, also when it already could not; `404` for a missing or closed account;
/// `409 administrator_role` for an administrator.
async fn revoke_instructor(
    State(state): State<AppState>,
    caller: ActiveAccount,
    ValidatedPath(path): ValidatedPath<UserPath>,
) -> Result<Response, AppError> {
    set_instructor(&state, &caller, path.user_id, false).await
}

/// Shared body of the grant and revoke handlers.
async fn set_instructor(
    state: &AppState,
    caller: &ActiveAccount,
    user_id: Uuid,
    granted: bool,
) -> Result<Response, AppError> {
    let actor = caller.require_role(Role::Admin)?.id;
    state.users.set_instructor(actor, user_id, granted).await?;
    Ok(no_store(StatusCode::NO_CONTENT.into_response()))
}

/// Marks a response as never cacheable.
fn no_store(mut response: Response) -> Response {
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
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;
    use crate::{
        app,
        features::{
            auth::{
                identity::AccountStatus,
                service::tests::{FakeIdentityStore, FakeSessions},
                step_up::tests::FakeStepUps,
            },
            users::service::DefaultUserService,
        },
        state::test_support,
    };

    struct Fixture {
        state: AppState,
        admin: Uuid,
        student: Uuid,
        instructor: Uuid,
        unverified: Uuid,
        disabled: Uuid,
    }

    async fn fixture() -> Fixture {
        use AccountStatus::{Active, Disabled, Unverified};
        let identities = FakeIdentityStore::default();
        let admin = identities.insert("admin@example.com", Active, Role::Admin, None);
        let student = identities.insert("student@example.com", Active, Role::Student, None);
        let instructor = identities.insert("teacher@example.com", Active, Role::Instructor, None);
        let unverified = identities.insert("new@example.com", Unverified, Role::Student, None);
        let disabled = identities.insert("off@example.com", Disabled, Role::Student, None);
        let mut state = test_support::default_state().await;
        state.users = Arc::new(DefaultUserService::new(
            Arc::new(identities),
            Arc::new(FakeStepUps::default()),
            Arc::new(FakeSessions::default()),
        ));
        Fixture {
            state,
            admin,
            student,
            instructor,
            unverified,
            disabled,
        }
    }

    /// Calls the application as `caller` with a token claiming `claimed`.
    async fn call(
        state: &AppState,
        method: Method,
        path: &str,
        caller: Option<(Uuid, Role)>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some((id, claimed)) = caller {
            let token = state.access_tokens.issue(id, claimed).unwrap().token;
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = app::router(state.clone())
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

    async fn role_of(state: &AppState, id: Uuid) -> Role {
        state.users.current_user(id).await.unwrap().role
    }

    #[tokio::test]
    async fn an_admin_finds_grants_and_revokes_idempotently() {
        let f = fixture().await;
        let admin = Some((f.admin, Role::Admin));
        let (status, body) = call(
            &f.state,
            Method::GET,
            "/api/admin/users?email=Student%40Example.com",
            admin,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["id"], f.student.to_string());
        assert_eq!(body["role"], "STUDENT");

        let path = format!("/api/admin/users/{}/instructor", f.student);
        for (method, role) in [
            (Method::PUT, Role::Instructor),
            (Method::PUT, Role::Instructor),
            (Method::DELETE, Role::Student),
            (Method::DELETE, Role::Student),
        ] {
            let (status, _) = call(&f.state, method, &path, admin).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            assert_eq!(role_of(&f.state, f.student).await, role);
        }
    }

    #[tokio::test]
    async fn only_current_admins_may_look_up_or_change_roles() {
        let f = fixture().await;
        let own = format!("/api/admin/users/{}/instructor", f.student);
        // The last two present a token that still claims ADMIN.
        for (caller, expected) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some((f.student, Role::Student)), StatusCode::FORBIDDEN),
            (
                Some((f.instructor, Role::Instructor)),
                StatusCode::FORBIDDEN,
            ),
            (Some((f.student, Role::Admin)), StatusCode::FORBIDDEN),
            (Some((f.disabled, Role::Admin)), StatusCode::UNAUTHORIZED),
        ] {
            for (method, path) in [
                (Method::PUT, own.as_str()),
                (Method::DELETE, own.as_str()),
                (Method::GET, "/api/admin/users?email=admin%40example.com"),
            ] {
                let (status, body) = call(&f.state, method, path, caller).await;
                assert_eq!(status, expected, "{caller:?} {path}");
                assert!(body.get("id").is_none());
            }
        }
        assert_eq!(role_of(&f.state, f.student).await, Role::Student);
    }

    #[tokio::test]
    async fn ineligible_accounts_are_refused_with_distinct_codes() {
        let f = fixture().await;
        for (id, method, status, code) in [
            (
                f.unverified,
                Method::PUT,
                StatusCode::CONFLICT,
                "email_unverified",
            ),
            (
                f.admin,
                Method::PUT,
                StatusCode::CONFLICT,
                "administrator_role",
            ),
            (
                f.admin,
                Method::DELETE,
                StatusCode::CONFLICT,
                "administrator_role",
            ),
            (f.disabled, Method::PUT, StatusCode::NOT_FOUND, "not_found"),
            (
                Uuid::now_v7(),
                Method::PUT,
                StatusCode::NOT_FOUND,
                "not_found",
            ),
        ] {
            let path = format!("/api/admin/users/{id}/instructor");
            let (actual, body) = call(&f.state, method, &path, Some((f.admin, Role::Admin))).await;
            assert_eq!(actual, status, "{code}");
            assert_eq!(body["error"]["code"], code);
        }
        assert_eq!(role_of(&f.state, f.admin).await, Role::Admin);
    }

    #[tokio::test]
    async fn lookups_validate_the_address_and_hide_closed_accounts() {
        let f = fixture().await;
        for (query, expected) in [
            ("email=nobody%40example.com", StatusCode::NOT_FOUND),
            ("email=off%40example.com", StatusCode::NOT_FOUND),
            ("email=not-an-address", StatusCode::UNPROCESSABLE_ENTITY),
            ("", StatusCode::BAD_REQUEST),
        ] {
            let path = format!("/api/admin/users?{query}");
            let admin = Some((f.admin, Role::Admin));
            let (status, _) = call(&f.state, Method::GET, &path, admin).await;
            assert_eq!(status, expected, "{query}");
        }
        let (status, _) = call(
            &f.state,
            Method::PUT,
            "/api/admin/users/not-a-uuid/instructor",
            Some((f.admin, Role::Admin)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
