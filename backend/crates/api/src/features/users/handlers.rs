//! HTTP handlers for `/api/users`.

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
/// when the account no longer exists or may not sign in (disabled, pending
/// deletion, deleted), so a still-valid token cannot read a closed account.
pub(super) async fn me(
    State(state): State<AppState>,
    principal: AuthenticatedPrincipal,
) -> Result<Response, AppError> {
    let account = state
        .identities
        .find_user(principal.user_id())
        .await
        .map_err(|_| AppError::DependencyUnavailable)?
        .filter(|account| account.can_sign_in())
        .ok_or(AppError::Unauthorized)?;
    let mut response = Json(CurrentUser::from(account)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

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
        features::auth::{
            identity::{AccountStatus, PasswordHash, Role},
            service::tests::FakeIdentityStore,
        },
        state::{AppState, test_support},
    };

    const HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNo";

    async fn state(identities: FakeIdentityStore) -> AppState {
        let mut state = test_support::default_state().await;
        state.identities = Arc::new(identities);
        state
    }

    async fn get_me(state: AppState, authorization: Option<String>) -> axum::response::Response {
        let mut builder = Request::builder().uri("/api/users/me");
        if let Some(value) = authorization {
            builder = builder.header(header::AUTHORIZATION, value);
        }
        app::router(state)
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn bearer(state: &AppState, user_id: Uuid, role: Role) -> Option<String> {
        let token = state.access_tokens.issue(user_id, role).unwrap();
        Some(format!("Bearer {}", token.token))
    }

    async fn json(response: axum::response::Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn returns_only_the_callers_public_profile() {
        let identities = FakeIdentityStore::default();
        let hash = PasswordHash::new(HASH.to_owned()).unwrap();
        let id = identities.insert(
            "ada@example.com",
            AccountStatus::Unverified,
            Role::Student,
            Some(hash),
        );
        let other = identities.insert("bob@example.com", AccountStatus::Active, Role::Admin, None);
        let state = state(identities).await;
        let authorization = bearer(&state, id, Role::Student);

        let response = get_me(state, authorization).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = json(response).await;
        assert_eq!(body["id"], id.to_string());
        assert_ne!(body["id"], other.to_string());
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
        assert!(!body.to_string().contains("argon2"));
    }

    #[tokio::test]
    async fn role_comes_from_the_database_not_the_token() {
        let identities = FakeIdentityStore::default();
        let id = identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        let state = state(identities).await;
        // A token claiming ADMIN for a user the database says is a student.
        let authorization = bearer(&state, id, Role::Admin);

        let body = json(get_me(state, authorization).await).await;
        assert_eq!(body["role"], "STUDENT");
    }

    #[tokio::test]
    async fn missing_invalid_and_expired_tokens_are_401() {
        let identities = FakeIdentityStore::default();
        let id = identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        let state = state(identities).await;
        let expired = state.access_tokens.issue_expired(id, Role::Student).token;

        for authorization in [
            None,
            Some("Bearer not-a-jwt".to_owned()),
            Some(format!("Bearer {expired}")),
            Some(format!("Basic {expired}")),
        ] {
            let response = get_me(state.clone(), authorization.clone()).await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{authorization:?}"
            );
            assert_eq!(json(response).await["error"]["code"], "unauthorized");
        }
    }

    #[tokio::test]
    async fn closed_or_missing_accounts_are_401_even_with_a_valid_token() {
        let identities = FakeIdentityStore::default();
        let ids: Vec<Uuid> = [
            AccountStatus::Disabled,
            AccountStatus::PendingDeletion,
            AccountStatus::Deleted,
        ]
        .into_iter()
        .enumerate()
        .map(|(n, status)| {
            identities.insert(&format!("u{n}@example.com"), status, Role::Student, None)
        })
        .chain([Uuid::now_v7()])
        .collect();
        let state = state(identities).await;

        for id in ids {
            let authorization = bearer(&state, id, Role::Student);
            let response = get_me(state.clone(), authorization).await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }

    #[tokio::test]
    async fn identity_store_outage_is_503() {
        let state = state(FakeIdentityStore {
            unavailable: true,
            ..FakeIdentityStore::default()
        })
        .await;
        let authorization = bearer(&state, Uuid::now_v7(), Role::Student);
        let response = get_me(state, authorization).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(json(response).await["error"]["code"], "service_unavailable");
    }
}
