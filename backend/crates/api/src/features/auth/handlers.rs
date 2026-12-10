//! HTTP handlers for `/api/auth`.
//!
//! Handlers validate input, apply the per-account rate limit, call the
//! [`AuthService`](super::service::AuthService) and shape the response.

use axum::{
    Json,
    extract::State,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use super::{
    identity::EmailAddress,
    models::{SignupAccepted, SignupRequest},
    service::Signup,
};
use crate::{
    error::{AppError, FieldError},
    extract::ValidatedJson,
    middleware::rate_limit::{RateLimiter, limiter::Decision},
    state::AppState,
};

/// `POST /api/auth/signup`: registers an unverified student.
///
/// Returns `202 Accepted` with `{"status":"verification_pending"}` for every
/// valid request, whether or not the address was already registered.
pub(super) async fn signup(
    State(state): State<AppState>,
    ValidatedJson(request): ValidatedJson<SignupRequest>,
) -> Result<Response, AppError> {
    let email = EmailAddress::parse(&request.email).map_err(|_| invalid_email())?;
    limit_account(&state.rate_limiter, email.normalized()).await?;
    state
        .auth
        .signup(Signup {
            email,
            password: request.password,
            display_name: request.display_name.trim().to_owned(),
        })
        .await?;
    Ok(no_store(
        (StatusCode::ACCEPTED, Json(SignupAccepted::PENDING)).into_response(),
    ))
}

/// Consumes one token of the per-account authentication policy.
async fn limit_account(limiter: &RateLimiter, account: &str) -> Result<(), AppError> {
    match limiter
        .check_account(&limiter.policies().auth_account, account)
        .await
    {
        Decision::Allowed => Ok(()),
        Decision::Limited { retry_after } => Err(AppError::TooManyRequests { retry_after }),
        Decision::Unavailable { retry_after } => Err(AppError::ServiceUnavailable { retry_after }),
    }
}

/// Marks an authentication response as uncacheable.
fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The 422 for an address that passed DTO validation but not parsing; kept in
/// step with the DTO rule so both paths report the same error.
fn invalid_email() -> AppError {
    AppError::UnprocessableEntity(vec![FieldError {
        field: "email".to_owned(),
        code: "email".to_owned(),
        message: "must be a valid email address".to_owned(),
    }])
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use axum::{
        body::Body,
        http::{Method, Request},
    };
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::{
        app,
        features::auth::service::{AuthError, AuthService},
        state::test_support,
    };

    /// Records signups and returns a configured outcome.
    #[derive(Default)]
    struct StubAuth {
        signups: Mutex<Vec<(String, String)>>,
        outcome: Option<AuthError>,
    }

    #[async_trait]
    impl AuthService for StubAuth {
        async fn signup(&self, signup: Signup) -> Result<(), AuthError> {
            self.signups
                .lock()
                .unwrap()
                .push((signup.email.normalized().to_owned(), signup.display_name));
            self.outcome.map_or(Ok(()), Err)
        }
    }

    async fn send(auth: Arc<StubAuth>, body: Body, content_type: &str) -> (StatusCode, Response) {
        let mut state = test_support::default_state().await;
        state.auth = auth;
        let response = app::router(state)
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/auth/signup")
                    .header(header::CONTENT_TYPE, content_type)
                    .body(body)
                    .unwrap(),
            )
            .await
            .unwrap();
        (response.status(), response)
    }

    async fn json_body(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn valid() -> Value {
        json!({
            "email": "  Ada@Example.com ",
            "password": "correct horse battery",
            "display_name": " Ada Lovelace "
        })
    }

    #[tokio::test]
    async fn accepted_signup_is_uncacheable_and_reveals_nothing() {
        let auth = Arc::new(StubAuth::default());
        let (status, response) = send(
            auth.clone(),
            Body::from(valid().to_string()),
            "application/json",
        )
        .await;

        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert_eq!(
            json_body(response).await,
            json!({"status": "verification_pending"})
        );
        assert_eq!(
            *auth.signups.lock().unwrap(),
            [("ada@example.com".to_owned(), "Ada Lovelace".to_owned())]
        );
    }

    #[tokio::test]
    async fn privileged_fields_are_rejected_as_unknown() {
        for field in ["role", "account_status", "email_verified_at"] {
            let mut body = valid();
            body[field] = json!("ADMIN");
            let auth = Arc::new(StubAuth::default());
            let (status, response) = send(
                auth.clone(),
                Body::from(body.to_string()),
                "application/json",
            )
            .await;

            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
            let body = json_body(response).await;
            assert_eq!(body["error"]["fields"][0]["field"], field);
            assert_eq!(body["error"]["fields"][0]["code"], "unknown_field");
            assert!(auth.signups.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn invalid_fields_are_reported_without_echoing_input() {
        let body = json!({
            "email": "not-an-email",
            "password": "hunter2",
            "display_name": "   "
        });
        let (status, response) = send(
            Arc::new(StubAuth::default()),
            Body::from(body.to_string()),
            "application/json",
        )
        .await;

        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let body = json_body(response).await;
        let rendered = body.to_string();
        assert!(!rendered.contains("hunter2") && !rendered.contains("not-an-email"));
        let codes: Vec<(String, String)> = body["error"]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["field"].as_str().unwrap().to_owned(),
                    f["code"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert!(codes.contains(&("email".to_owned(), "email".to_owned())));
        assert!(codes.contains(&("password".to_owned(), "too_short".to_owned())));
        assert!(codes.contains(&("display_name".to_owned(), "blank".to_owned())));
    }

    #[tokio::test]
    async fn missing_fields_and_non_json_bodies_are_rejected() {
        let (status, response) = send(
            Arc::new(StubAuth::default()),
            Body::from(json!({"email": "ada@example.com"}).to_string()),
            "application/json",
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            json_body(response).await["error"]["fields"][0]["code"],
            "required"
        );

        let (status, _) = send(
            Arc::new(StubAuth::default()),
            Body::from("email=a"),
            "text/plain",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn datastore_outage_returns_503_and_internal_failure_500() {
        for (outcome, expected, code) in [
            (
                AuthError::Unavailable,
                StatusCode::SERVICE_UNAVAILABLE,
                "service_unavailable",
            ),
            (
                AuthError::Internal,
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
            ),
        ] {
            let auth = Arc::new(StubAuth {
                outcome: Some(outcome),
                ..StubAuth::default()
            });
            let (status, response) =
                send(auth, Body::from(valid().to_string()), "application/json").await;
            assert_eq!(status, expected);
            assert_eq!(json_body(response).await["error"]["code"], code);
        }
    }

    #[tokio::test]
    async fn signup_only_accepts_post() {
        let state = test_support::default_state().await;
        let response = app::router(state)
            .oneshot(
                Request::builder()
                    .uri("/api/auth/signup")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }
}
