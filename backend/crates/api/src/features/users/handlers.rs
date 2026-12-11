//! HTTP handlers for `/api/users`.
//!
//! Handlers extract the verified caller, call the
//! [`UserService`](super::service::UserService) and shape the response.

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use super::{
    models::{CurrentUser, DeleteAccountRequest, SignInMethodsResponse, UpdateProfileRequest},
    service::ProfileUpdate,
};
use crate::{
    error::AppError,
    extract::ValidatedJson,
    features::auth::{
        access_token::AuthenticatedPrincipal, cookie, guard::ActiveAccount, oidc::Provider,
    },
    state::AppState,
};

/// `GET /api/users/me`: the caller's own profile.
///
/// Returns `401` when the bearer token is missing, invalid or expired, and also
/// when the account no longer exists or may not sign in, so a still-valid token
/// cannot read a closed account. `503` when the identity store is down.
pub(super) async fn me(
    State(state): State<AppState>,
    principal: AuthenticatedPrincipal,
) -> Result<Response, AppError> {
    let account = state.users.current_user(principal.user_id()).await?;
    Ok(profile_response(account))
}

/// `PATCH /api/users/me`: updates the caller's own editable profile fields.
///
/// Requires a bearer token for an account that may sign in (re-checked in
/// MySQL). Returns `200` with the updated profile; `422` for invalid values or
/// any field outside the allow-list.
pub(super) async fn update_me(
    State(state): State<AppState>,
    caller: ActiveAccount,
    ValidatedJson(request): ValidatedJson<UpdateProfileRequest>,
) -> Result<Response, AppError> {
    let update = ProfileUpdate {
        display_name: request.display_name.map(|name| name.trim().to_owned()),
    };
    let account = state
        .users
        .update_profile(caller.account().id, update)
        .await?;
    Ok(profile_response(account))
}

/// `DELETE /api/users/me`: deletes the caller's own account.
///
/// Requires a bearer token, `{"acknowledged": true}` and a reauthentication
/// within the last five minutes. Returns `204` and clears the refresh cookie;
/// `403 reauthentication_required` without a fresh reauthentication; `401` for
/// an unknown account; `503` when Redis or MySQL is down before anything
/// changed. A retry after a successful deletion also returns `204`.
pub(super) async fn delete_me(
    State(state): State<AppState>,
    principal: AuthenticatedPrincipal,
    ValidatedJson(_request): ValidatedJson<DeleteAccountRequest>,
) -> Result<Response, AppError> {
    state.users.delete_account(principal.user_id()).await?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::SET_COOKIE,
        cookie::clear_refresh(state.config.auth.refresh_cookie_secure),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// `GET /api/users/me/sign-in-methods`: how the caller can sign in.
///
/// Returns `{"password": bool, "identities": [{"provider", "linked_at"}]}`.
pub(super) async fn sign_in_methods(
    State(state): State<AppState>,
    caller: ActiveAccount,
) -> Result<Response, AppError> {
    let methods = state.users.sign_in_methods(caller.account().id).await?;
    let mut response = Json(SignInMethodsResponse::from(methods)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// `DELETE /api/users/me/sign-in-methods/{provider}`: unlinks a provider.
///
/// Requires a recent reauthentication. Returns `204`; `403
/// reauthentication_required`; `404` for an unknown or unlinked provider; `409
/// last_sign_in_method` when it is the account's only way to sign in.
pub(super) async fn unlink(
    State(state): State<AppState>,
    caller: ActiveAccount,
    Path(slug): Path<String>,
) -> Result<Response, AppError> {
    let provider = Provider::from_slug(&slug).ok_or(AppError::NotFound)?;
    state
        .users
        .unlink(caller.account().id, provider.identity_provider())
        .await?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Shapes a profile response; profiles are never cached.
fn profile_response(account: crate::features::auth::identity::UserAccount) -> Response {
    let mut response = Json(CurrentUser::from(account)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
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
                identity::{
                    AccountStatus, EmailAddress, IdentityProvider, LinkedIdentity, Role,
                    SignInMethods, UserAccount,
                },
                service::tests::account,
            },
            users::service::{UserError, UserService},
        },
        state::test_support,
    };

    /// Returns a configured outcome and records the ids it was asked for.
    struct StubUsers {
        outcome: Result<UserAccount, UserError>,
        requested: Mutex<Vec<Uuid>>,
        updates: Mutex<Vec<(Uuid, ProfileUpdate)>>,
        deletions: Mutex<Vec<Uuid>>,
        unlinks: Mutex<Vec<(Uuid, IdentityProvider)>>,
        unlink_outcome: Option<UserError>,
    }

    impl StubUsers {
        fn returning(outcome: Result<UserAccount, UserError>) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                requested: Mutex::new(Vec::new()),
                updates: Mutex::new(Vec::new()),
                deletions: Mutex::new(Vec::new()),
                unlinks: Mutex::new(Vec::new()),
                unlink_outcome: None,
            })
        }
    }

    #[async_trait]
    impl UserService for StubUsers {
        async fn current_user(&self, user_id: Uuid) -> Result<UserAccount, UserError> {
            self.requested.lock().unwrap().push(user_id);
            self.outcome.clone()
        }

        async fn update_profile(
            &self,
            user_id: Uuid,
            update: ProfileUpdate,
        ) -> Result<UserAccount, UserError> {
            self.updates.lock().unwrap().push((user_id, update.clone()));
            self.outcome.clone().map(|mut account| {
                if let Some(name) = update.display_name {
                    account.display_name = name;
                }
                account
            })
        }

        async fn delete_account(&self, user_id: Uuid) -> Result<(), UserError> {
            self.deletions.lock().unwrap().push(user_id);
            self.outcome.clone().map(|_| ())
        }

        async fn sign_in_methods(&self, _user_id: Uuid) -> Result<SignInMethods, UserError> {
            self.outcome.clone().map(|_| SignInMethods {
                has_password: false,
                identities: vec![LinkedIdentity {
                    provider: IdentityProvider::Microsoft,
                    linked_at: sea_orm::prelude::DateTime::default(),
                }],
            })
        }

        async fn unlink(&self, user_id: Uuid, provider: IdentityProvider) -> Result<(), UserError> {
            self.unlinks.lock().unwrap().push((user_id, provider));
            self.unlink_outcome.map_or(Ok(()), Err)
        }

        async fn find_by_email(&self, _email: &EmailAddress) -> Result<UserAccount, UserError> {
            self.outcome.clone()
        }

        async fn set_instructor(&self, _: Uuid, _: Uuid, _: bool) -> Result<(), UserError> {
            self.outcome.clone().map(|_| ())
        }
    }

    async fn get_me(users: Arc<StubUsers>, authorization: Option<String>) -> Response {
        let mut state = test_support::default_state().await;
        state.users = users;
        let mut builder = Request::builder().uri("/api/users/me");
        if let Some(value) = authorization {
            builder = builder.header(header::AUTHORIZATION, value);
        }
        app::router(state)
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn bearer(user_id: Uuid, role: Role) -> Option<String> {
        let state = test_support::default_state().await;
        let token = state.access_tokens.issue(user_id, role).unwrap();
        Some(format!("Bearer {}", token.token))
    }

    async fn json(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn returns_only_the_public_profile_of_the_token_subject() {
        let account = account(AccountStatus::Unverified, Role::Student);
        let id = account.id;
        let users = StubUsers::returning(Ok(account));

        let response = get_me(users.clone(), bearer(id, Role::Student).await).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(*users.requested.lock().unwrap(), [id]);
        let body = json(response).await;
        assert_eq!(body["id"], id.to_string());
        assert_eq!(body["role"], "STUDENT");
        assert_eq!(body["email_verified"], false);
        assert_eq!(body["display_name"], "Ada");
        let mut keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "created_at",
                "display_name",
                "email",
                "email_verified",
                "id",
                "role"
            ]
        );
    }

    #[tokio::test]
    async fn role_comes_from_the_service_not_the_token() {
        let account = account(AccountStatus::Active, Role::Student);
        let id = account.id;
        // A token claiming ADMIN for a user the service reports as a student.
        let response = get_me(
            StubUsers::returning(Ok(account)),
            bearer(id, Role::Admin).await,
        )
        .await;
        assert_eq!(json(response).await["role"], "STUDENT");
    }

    #[tokio::test]
    async fn missing_invalid_and_expired_tokens_are_401_without_a_lookup() {
        let state = test_support::default_state().await;
        let id = Uuid::now_v7();
        let expired = state.access_tokens.issue_expired(id, Role::Student).token;

        for authorization in [
            None,
            Some("Bearer not-a-jwt".to_owned()),
            Some(format!("Bearer {expired}")),
            Some(format!("Basic {expired}")),
        ] {
            let users = StubUsers::returning(Ok(account(AccountStatus::Active, Role::Student)));
            let response = get_me(users.clone(), authorization.clone()).await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{authorization:?}"
            );
            assert_eq!(json(response).await["error"]["code"], "unauthorized");
            assert!(users.requested.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn closed_or_missing_accounts_are_401_even_with_a_valid_token() {
        let id = Uuid::now_v7();
        let response = get_me(
            StubUsers::returning(Err(UserError::NotFound)),
            bearer(id, Role::Student).await,
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(json(response).await["error"]["code"], "unauthorized");
    }

    #[tokio::test]
    async fn user_store_outage_is_503() {
        let response = get_me(
            StubUsers::returning(Err(UserError::Unavailable)),
            bearer(Uuid::now_v7(), Role::Student).await,
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(json(response).await["error"]["code"], "service_unavailable");
    }

    async fn patch_me(
        users: Arc<StubUsers>,
        authorization: Option<String>,
        body: &str,
    ) -> Response {
        let mut state = test_support::default_state().await;
        state.users = users;
        let mut builder = Request::builder()
            .method("PATCH")
            .uri("/api/users/me")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(value) = authorization {
            builder = builder.header(header::AUTHORIZATION, value);
        }
        app::router(state)
            .oneshot(builder.body(Body::from(body.to_owned())).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn patch_updates_the_token_subjects_display_name_trimmed() {
        let account = account(AccountStatus::Active, Role::Student);
        let id = account.id;
        let users = StubUsers::returning(Ok(account));
        let response = patch_me(
            users.clone(),
            bearer(id, Role::Student).await,
            r#"{"display_name":"  Ada Lovelace  "}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(json(response).await["display_name"], "Ada Lovelace");
        let updates = users.updates.lock().unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0, id, "the id comes only from the token");
        assert_eq!(updates[0].1.display_name.as_deref(), Some("Ada Lovelace"));
    }

    #[tokio::test]
    async fn privileged_and_invalid_fields_are_rejected_without_an_update() {
        let account = account(AccountStatus::Active, Role::Student);
        let id = account.id;
        for body in [
            r#"{"role":"ADMIN"}"#,
            r#"{"display_name":"Ada","role":"ADMIN"}"#,
            r#"{"email":"evil@example.com"}"#,
            r#"{"account_status":"ACTIVE"}"#,
            r#"{"password":"a new long password"}"#,
            r#"{"id":"00000000-0000-0000-0000-000000000000"}"#,
            r#"{"display_name":"   "}"#,
            r#"{"display_name":""}"#,
        ] {
            let users = StubUsers::returning(Ok(account.clone()));
            let response = patch_me(users.clone(), bearer(id, Role::Student).await, body).await;
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{body}"
            );
            assert!(users.updates.lock().unwrap().is_empty(), "{body}");
        }
        let long = format!(r#"{{"display_name":"{}"}}"#, "x".repeat(121));
        let users = StubUsers::returning(Ok(account));
        let response = patch_me(users, bearer(id, Role::Student).await, &long).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn patch_requires_a_live_account_and_a_token() {
        let response = patch_me(
            StubUsers::returning(Ok(account(AccountStatus::Active, Role::Student))),
            None,
            r#"{"display_name":"Ada"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let closed = StubUsers::returning(Err(UserError::NotFound));
        let response = patch_me(
            closed.clone(),
            bearer(Uuid::now_v7(), Role::Student).await,
            r#"{"display_name":"Ada"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(closed.updates.lock().unwrap().is_empty());

        let down = StubUsers::returning(Err(UserError::Unavailable));
        let response = patch_me(
            down,
            bearer(Uuid::now_v7(), Role::Student).await,
            r#"{"display_name":"Ada"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    async fn delete_me_request(
        users: Arc<StubUsers>,
        authorization: Option<String>,
        body: &str,
    ) -> Response {
        let mut state = test_support::default_state().await;
        state.users = users;
        let mut builder = Request::builder()
            .method("DELETE")
            .uri("/api/users/me")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(value) = authorization {
            builder = builder.header(header::AUTHORIZATION, value);
        }
        app::router(state)
            .oneshot(builder.body(Body::from(body.to_owned())).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn delete_removes_only_the_token_subject_and_clears_the_cookie() {
        let account = account(AccountStatus::Active, Role::Student);
        let id = account.id;
        let users = StubUsers::returning(Ok(account));
        let response = delete_me_request(
            users.clone(),
            bearer(id, Role::Student).await,
            r#"{"acknowledged":true}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.starts_with("school_refresh=;") && cookie.contains("Max-Age=0"));
        assert_eq!(*users.deletions.lock().unwrap(), [id]);
    }

    #[tokio::test]
    async fn delete_needs_an_acknowledgement_and_nothing_else() {
        let account = account(AccountStatus::Active, Role::Student);
        let id = account.id;
        for body in [
            r#"{"acknowledged":false}"#,
            r#"{}"#,
            r#"{"acknowledged":true,"user_id":"00000000-0000-0000-0000-000000000000"}"#,
        ] {
            let users = StubUsers::returning(Ok(account.clone()));
            let response =
                delete_me_request(users.clone(), bearer(id, Role::Student).await, body).await;
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{body}"
            );
            assert!(users.deletions.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn delete_reports_missing_reauthentication_and_auth_failures() {
        let id = Uuid::now_v7();
        let response = delete_me_request(
            StubUsers::returning(Err(UserError::ReauthenticationRequired)),
            bearer(id, Role::Student).await,
            r#"{"acknowledged":true}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            json(response).await["error"]["code"],
            "reauthentication_required"
        );

        let users = StubUsers::returning(Ok(account(AccountStatus::Active, Role::Student)));
        let response = delete_me_request(users.clone(), None, r#"{"acknowledged":true}"#).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(users.deletions.lock().unwrap().is_empty());
    }

    /// Sends `request` with `users` and a live account behind the guard.
    async fn send_as(users: Arc<StubUsers>, request: Request<Body>) -> Response {
        let mut state = test_support::default_state().await;
        state.users = users;
        app::router(state).oneshot(request).await.unwrap()
    }

    #[tokio::test]
    async fn sign_in_methods_list_providers_without_subjects() {
        let account = account(AccountStatus::Active, Role::Student);
        let id = account.id;
        let request = Request::builder()
            .uri("/api/users/me/sign-in-methods")
            .header(
                header::AUTHORIZATION,
                bearer(id, Role::Student).await.unwrap(),
            )
            .body(Body::empty())
            .unwrap();
        let response = send_as(StubUsers::returning(Ok(account)), request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = json(response).await;
        assert_eq!(body["password"], false);
        assert_eq!(body["identities"][0]["provider"], "microsoft");
        assert!(body["identities"][0].get("subject").is_none());
    }

    #[tokio::test]
    async fn unlink_maps_outcomes_and_validates_the_provider() {
        let account = account(AccountStatus::Active, Role::Student);
        let id = account.id;
        for (slug, outcome, status) in [
            ("google", None, StatusCode::NO_CONTENT),
            (
                "google",
                Some(UserError::ReauthenticationRequired),
                StatusCode::FORBIDDEN,
            ),
            (
                "microsoft",
                Some(UserError::LastSignInMethod),
                StatusCode::CONFLICT,
            ),
            ("google", Some(UserError::NotLinked), StatusCode::NOT_FOUND),
            ("github", None, StatusCode::NOT_FOUND),
        ] {
            let users = Arc::new(StubUsers {
                outcome: Ok(account.clone()),
                requested: Mutex::new(Vec::new()),
                updates: Mutex::new(Vec::new()),
                deletions: Mutex::new(Vec::new()),
                unlinks: Mutex::new(Vec::new()),
                unlink_outcome: outcome,
            });
            let request = Request::builder()
                .method("DELETE")
                .uri(format!("/api/users/me/sign-in-methods/{slug}"))
                .header(
                    header::AUTHORIZATION,
                    bearer(id, Role::Student).await.unwrap(),
                )
                .body(Body::empty())
                .unwrap();
            let response = send_as(users.clone(), request).await;
            assert_eq!(response.status(), status, "{slug} {outcome:?}");
            if status == StatusCode::CONFLICT {
                assert_eq!(json(response).await["error"]["code"], "last_sign_in_method");
            }
            if slug == "github" {
                assert!(users.unlinks.lock().unwrap().is_empty());
            }
        }
    }
}
