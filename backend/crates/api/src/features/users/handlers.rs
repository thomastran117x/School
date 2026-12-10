//! HTTP handlers for `/api/users`.
//!
//! Handlers extract the verified caller, call the
//! [`UserService`](super::service::UserService) and shape the response.

use axum::{
    Json,
    extract::State,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};

use super::models::CurrentUser;
use crate::{
    error::AppError, features::auth::access_token::AuthenticatedPrincipal, state::AppState,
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
    let mut response = Json(CurrentUser::from(account)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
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
                identity::{AccountStatus, Role, UserAccount},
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
    }

    impl StubUsers {
        fn returning(outcome: Result<UserAccount, UserError>) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                requested: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl UserService for StubUsers {
        async fn current_user(&self, user_id: Uuid) -> Result<UserAccount, UserError> {
            self.requested.lock().unwrap().push(user_id);
            self.outcome.clone()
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
}
