//! Shared authorization guards for Axum handlers.
//!
//! Every protected route authorizes through one of these extractors, built on
//! the verified [`AuthenticatedPrincipal`], so no handler parses tokens itself
//! and identity never comes from a request body, query or path.
//!
//! | Guard | Checks | Use for |
//! | --- | --- | --- |
//! | [`AuthenticatedPrincipal`] | valid access token | any signed-in user |
//! | [`AdminPrincipal`], [`StudentPrincipal`] | token, plus the token's role | role-gated routes |
//! | [`ActiveAccount`] | token, plus the account's **current** MySQL state | sensitive operations |
//!
//! Status codes: missing or invalid authentication is `401`; a valid caller
//! without permission is `403`.
//!
//! **Token roles are snapshots.** [`RequireRole`] trusts the role signed into
//! the access token, so a demotion or a disabled account takes effect only
//! when the token expires (at most `JWT_ACCESS_TOKEN_TTL_SECONDS`). Mutations
//! and other sensitive operations must use [`ActiveAccount`], which reads the
//! account and its role from MySQL on every request, and check the role with
//! [`ActiveAccount::require_role`].
//!
//! Roles match exactly: an administrator does not pass a student guard. Routes
//! open to everyone use [`AuthenticatedPrincipal`], and routes open to several
//! roles use [`ActiveAccount::require_any_role`]. Course-scoped permissions
//! (instructor or student *of a course*) come from memberships, not from these
//! global roles (#117).

use std::{marker::PhantomData, sync::Arc};

use axum::{
    extract::{FromRef, FromRequestParts},
    http::request::Parts,
};

use super::{
    access_token::AuthenticatedPrincipal,
    identity::{Role, UserAccount},
};
use crate::{error::AppError, features::users::service::UserService};

/// A global role a [`RequireRole`] guard demands.
pub trait RoleRequirement: Send + Sync + 'static {
    /// The exact role required.
    const ROLE: Role;
}

/// Requirement marker for [`Role::Admin`].
#[derive(Debug)]
pub struct Admin;

impl RoleRequirement for Admin {
    const ROLE: Role = Role::Admin;
}

/// Requirement marker for [`Role::Student`].
#[derive(Debug)]
pub struct Student;

impl RoleRequirement for Student {
    const ROLE: Role = Role::Student;
}

/// Extractor admitting only callers whose access token carries `R::ROLE`.
///
/// Rejects with `401` when authentication is missing or invalid and `403`
/// when the role differs.
#[derive(Debug)]
pub struct RequireRole<R> {
    principal: AuthenticatedPrincipal,
    // `fn() -> R` keeps the guard `Send + Sync` whatever the marker is.
    _role: PhantomData<fn() -> R>,
}

/// A caller whose token carries the `ADMIN` role.
pub type AdminPrincipal = RequireRole<Admin>;
/// A caller whose token carries the `STUDENT` role.
pub type StudentPrincipal = RequireRole<Student>;

impl<R> RequireRole<R> {
    /// The verified caller.
    pub fn principal(&self) -> &AuthenticatedPrincipal {
        &self.principal
    }
}

impl<S, R> FromRequestParts<S> for RequireRole<R>
where
    S: Send + Sync,
    R: RoleRequirement,
    AuthenticatedPrincipal: FromRequestParts<S, Rejection = AppError>,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let principal = AuthenticatedPrincipal::from_request_parts(parts, state).await?;
        if principal.role() != R::ROLE {
            tracing::debug!(
                required = ?R::ROLE,
                actual = ?principal.role(),
                "request rejected: role not permitted"
            );
            return Err(AppError::Forbidden);
        }
        Ok(Self {
            principal,
            _role: PhantomData,
        })
    }
}

/// Extractor that re-reads the caller's account from MySQL.
///
/// Rejects with `401` when the token is invalid or the account no longer
/// exists or may not sign in (disabled, pending deletion, deleted), so a
/// still-valid token cannot act for a closed account. A MySQL outage is `503`.
#[derive(Debug)]
pub struct ActiveAccount {
    principal: AuthenticatedPrincipal,
    account: UserAccount,
}

impl ActiveAccount {
    /// The verified caller.
    pub fn principal(&self) -> &AuthenticatedPrincipal {
        &self.principal
    }

    /// The account's current state, including its current role.
    pub fn account(&self) -> &UserAccount {
        &self.account
    }

    /// Consumes the guard, returning the account.
    pub fn into_account(self) -> UserAccount {
        self.account
    }

    /// Requires the account's **current** role to be `role`.
    ///
    /// # Errors
    ///
    /// [`AppError::Forbidden`] when the stored role differs, for example after
    /// a demotion that the caller's token predates.
    pub fn require_role(&self, role: Role) -> Result<&UserAccount, AppError> {
        self.require_any_role(&[role])
    }

    /// Requires the account's **current** role to be one of `roles`.
    ///
    /// # Errors
    ///
    /// [`AppError::Forbidden`] when the stored role is none of them.
    pub fn require_any_role(&self, roles: &[Role]) -> Result<&UserAccount, AppError> {
        if roles.contains(&self.account.role) {
            Ok(&self.account)
        } else {
            tracing::debug!(
                required = ?roles,
                actual = ?self.account.role,
                "request rejected: current role not permitted"
            );
            Err(AppError::Forbidden)
        }
    }
}

impl<S> FromRequestParts<S> for ActiveAccount
where
    S: Send + Sync,
    AuthenticatedPrincipal: FromRequestParts<S, Rejection = AppError>,
    Arc<dyn UserService>: FromRef<S>,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let principal = AuthenticatedPrincipal::from_request_parts(parts, state).await?;
        // The users feature owns the lookup and the account-lifecycle policy.
        let users = Arc::<dyn UserService>::from_ref(state);
        let account = users
            .current_user(principal.user_id())
            .await
            .inspect_err(|_| tracing::debug!("request rejected: account unavailable or closed"))?;
        Ok(Self { principal, account })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::{
        Json, Router,
        body::Body,
        http::{Method, Request, StatusCode, header},
        routing::{get, post},
    };
    use http_body_util::BodyExt;
    use sea_orm::prelude::Uuid;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::{
        config::JwtSettings,
        features::auth::{
            access_token::{AccessTokenService, test_keys},
            identity::AccountStatus,
            service::tests::{FakeIdentityStore, FakeSessions},
            step_up::tests::FakeStepUps,
        },
        features::users::service::DefaultUserService,
        state::{AppState, test_support},
    };

    /// A user service over `identities` and inert step-up and session fakes.
    fn users(identities: FakeIdentityStore) -> DefaultUserService {
        DefaultUserService::new(
            Arc::new(identities),
            Arc::new(FakeStepUps::default()),
            Arc::new(FakeSessions::default()),
        )
    }

    async fn admin_only(admin: AdminPrincipal) -> Json<Value> {
        Json(json!({"user_id": admin.principal().user_id()}))
    }

    async fn student_only(student: StudentPrincipal) -> Json<Value> {
        Json(json!({"user_id": student.principal().user_id()}))
    }

    async fn active(account: ActiveAccount) -> Json<Value> {
        Json(json!({"user_id": account.account().id}))
    }

    async fn sensitive_admin(account: ActiveAccount) -> Result<Json<Value>, AppError> {
        let admin = account.require_role(Role::Admin)?;
        Ok(Json(json!({"user_id": admin.id})))
    }

    /// Test-only routes exercising each guard on the real application state.
    fn app(state: AppState) -> Router {
        Router::new()
            .route("/admin", get(admin_only).post(admin_only))
            .route("/student", get(student_only))
            .route("/active", get(active).post(active))
            .route("/sensitive-admin", post(sensitive_admin))
            .with_state(state)
    }

    struct Fixture {
        state: AppState,
        student: Uuid,
        admin: Uuid,
        demoted: Uuid,
        disabled: Uuid,
    }

    async fn fixture() -> Fixture {
        let identities = FakeIdentityStore::default();
        let student =
            identities.insert("s@example.com", AccountStatus::Active, Role::Student, None);
        let admin = identities.insert("a@example.com", AccountStatus::Active, Role::Admin, None);
        // An administrator demoted after their token was issued.
        let demoted =
            identities.insert("d@example.com", AccountStatus::Active, Role::Student, None);
        let disabled =
            identities.insert("x@example.com", AccountStatus::Disabled, Role::Admin, None);
        let mut state = test_support::default_state().await;
        state.users = Arc::new(users(identities));
        Fixture {
            state,
            student,
            admin,
            demoted,
            disabled,
        }
    }

    fn token(state: &AppState, user: Uuid, role: Role) -> String {
        state.access_tokens.issue(user, role).unwrap().token
    }

    async fn call(
        state: &AppState,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = match body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = app(state.clone())
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn anonymous_requests_are_401_on_every_guard() {
        let f = fixture().await;
        for (method, path) in [
            (Method::GET, "/admin"),
            (Method::GET, "/student"),
            (Method::GET, "/active"),
            (Method::POST, "/sensitive-admin"),
        ] {
            let (status, body) = call(&f.state, method, path, None, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
            assert_eq!(body["error"]["code"], "unauthorized");
        }
    }

    #[tokio::test]
    async fn students_get_403_on_admin_routes_and_admins_pass() {
        let f = fixture().await;
        let student = token(&f.state, f.student, Role::Student);
        let admin = token(&f.state, f.admin, Role::Admin);

        let (status, body) = call(&f.state, Method::GET, "/admin", Some(&student), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "forbidden");
        let (status, _) = call(
            &f.state,
            Method::POST,
            "/sensitive-admin",
            Some(&student),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, body) = call(&f.state, Method::GET, "/admin", Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["user_id"], f.admin.to_string());
        let (status, _) = call(
            &f.state,
            Method::POST,
            "/sensitive-admin",
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn roles_match_exactly() {
        let f = fixture().await;
        let admin = token(&f.state, f.admin, Role::Admin);
        let student = token(&f.state, f.student, Role::Student);
        let (status, _) = call(&f.state, Method::GET, "/student", Some(&admin), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call(&f.state, Method::GET, "/student", Some(&student), None).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn roles_and_ids_in_the_body_are_ignored() {
        let f = fixture().await;
        let student = token(&f.state, f.student, Role::Student);
        let forged = json!({"role": "ADMIN", "user_id": f.admin, "sub": f.admin});

        let (status, _) = call(
            &f.state,
            Method::POST,
            "/admin",
            Some(&student),
            Some(forged.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, body) = call(
            &f.state,
            Method::POST,
            "/active",
            Some(&student),
            Some(forged),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["user_id"],
            f.student.to_string(),
            "identity comes from the token only"
        );
    }

    #[tokio::test]
    async fn expired_foreign_and_mis_addressed_tokens_are_401() {
        let f = fixture().await;
        let foreign_service = |pairs: &[(&str, &str)]| {
            let mut values = vec![
                ("JWT_SIGNING_KEY_ID", test_keys::PRIMARY_KID),
                ("JWT_SIGNING_KEY", test_keys::PRIMARY_PRIVATE),
            ];
            values.extend_from_slice(pairs);
            AccessTokenService::new(&JwtSettings::from_pairs(&values).unwrap())
        };
        let tokens = [
            (
                "expired",
                f.state
                    .access_tokens
                    .issue_expired(f.admin, Role::Admin)
                    .token,
            ),
            (
                "unknown signing key",
                foreign_service(&[
                    ("JWT_SIGNING_KEY_ID", test_keys::SECONDARY_KID),
                    ("JWT_SIGNING_KEY", test_keys::SECONDARY_PRIVATE),
                ])
                .issue(f.admin, Role::Admin)
                .unwrap()
                .token,
            ),
            (
                "wrong issuer",
                foreign_service(&[("JWT_ISSUER", "someone-else")])
                    .issue(f.admin, Role::Admin)
                    .unwrap()
                    .token,
            ),
            (
                "wrong audience",
                foreign_service(&[("JWT_AUDIENCE", "another-api")])
                    .issue(f.admin, Role::Admin)
                    .unwrap()
                    .token,
            ),
        ];
        for (label, token) in tokens {
            for path in ["/admin", "/active"] {
                let (status, _) = call(&f.state, Method::GET, path, Some(&token), None).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{label} on {path}");
            }
        }
    }

    #[tokio::test]
    async fn closed_accounts_cannot_use_a_still_valid_token_for_sensitive_operations() {
        let f = fixture().await;
        let disabled = token(&f.state, f.disabled, Role::Admin);

        for (method, path) in [(Method::GET, "/active"), (Method::POST, "/sensitive-admin")] {
            let (status, _) = call(&f.state, method, path, Some(&disabled), None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        }
        // The token-only guard cannot know; this is why mutations use ActiveAccount.
        let (status, _) = call(&f.state, Method::GET, "/admin", Some(&disabled), None).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn demoted_admins_lose_sensitive_access_immediately() {
        let f = fixture().await;
        let stale_admin_token = token(&f.state, f.demoted, Role::Admin);

        let (status, _) = call(
            &f.state,
            Method::POST,
            "/sensitive-admin",
            Some(&stale_admin_token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn identity_outage_is_503_for_active_account() {
        let mut f = fixture().await;
        f.state.users = Arc::new(users(FakeIdentityStore {
            unavailable: true,
            ..FakeIdentityStore::default()
        }));
        let student = token(&f.state, f.student, Role::Student);
        let (status, body) = call(&f.state, Method::GET, "/active", Some(&student), None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"]["code"], "service_unavailable");
    }
}
