//! HTTP handlers for `/api/auth`.
//!
//! Handlers validate input, apply the per-account rate limit, call the
//! [`AuthService`](super::service::AuthService) and shape the response. Every
//! response is `Cache-Control: no-store`.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use super::{
    cookie,
    csrf::CsrfProtected,
    identity::EmailAddress,
    models::{LoginRequest, SignupAccepted, SignupRequest, TokenResponse},
    service::{Login, Signup},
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

/// `POST /api/auth/login`: exchanges email and password for tokens.
///
/// On success returns `200` with a [`TokenResponse`] and sets the refresh
/// cookie. Every credential or account-state failure is the same
/// `401 invalid_credentials`.
pub(super) async fn login(
    State(state): State<AppState>,
    ValidatedJson(request): ValidatedJson<LoginRequest>,
) -> Result<Response, AppError> {
    let email = EmailAddress::parse(&request.email).map_err(|_| invalid_email())?;
    limit_account(&state.rate_limiter, email.normalized()).await?;
    let session = state
        .auth
        .login(Login {
            email,
            password: request.password,
        })
        .await?;
    let mut response = Json(TokenResponse::from(&session)).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie::set_refresh(
            &session.refresh_token.token,
            session.refresh_token.expires_in,
            state.config.auth.refresh_cookie_secure,
        ),
    );
    Ok(no_store(response))
}

/// `POST /api/auth/logout`: revokes the current refresh session.
///
/// Requires the CSRF header. Returns `204` and clears the cookie, also when no
/// cookie or an unknown token was sent. If Redis is down the session cannot
/// be revoked, so the response is `503` and the cookie is kept for a retry.
pub(super) async fn logout(
    State(state): State<AppState>,
    _csrf: CsrfProtected,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Some(token) = cookie::read_refresh(&headers) {
        state.auth.logout(&token).await?;
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie::clear_refresh(state.config.auth.refresh_cookie_secure),
    );
    Ok(no_store(response))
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
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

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
        features::auth::{
            access_token::IssuedAccessToken,
            identity::{AccountStatus, Role},
            refresh_store::IssuedSession,
            service::{AuthError, AuthService, Session, tests::account},
        },
        state::test_support,
    };

    const REFRESH: &str = "opaque-refresh-token";

    /// Records calls and returns configured outcomes.
    #[derive(Default)]
    struct StubAuth {
        signups: Mutex<Vec<(String, String)>>,
        logins: Mutex<Vec<String>>,
        logouts: Mutex<Vec<String>>,
        outcome: Option<AuthError>,
    }

    impl StubAuth {
        fn failing(outcome: AuthError) -> Self {
            Self {
                outcome: Some(outcome),
                ..Self::default()
            }
        }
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

        async fn login(&self, login: Login) -> Result<Session, AuthError> {
            self.logins
                .lock()
                .unwrap()
                .push(login.email.normalized().to_owned());
            if let Some(error) = self.outcome {
                return Err(error);
            }
            let account = account(AccountStatus::Unverified, Role::Student);
            Ok(Session {
                access_token: IssuedAccessToken {
                    token: "header.claims.signature".to_owned(),
                    expires_in: Duration::from_secs(900),
                },
                refresh_token: IssuedSession {
                    token: REFRESH.to_owned(),
                    family_id: "family".to_owned(),
                    user_id: account.id.to_string(),
                    expires_in: Duration::from_secs(604_800),
                },
                account,
            })
        }

        async fn logout(&self, refresh_token: &str) -> Result<(), AuthError> {
            self.logouts.lock().unwrap().push(refresh_token.to_owned());
            self.outcome.map_or(Ok(()), Err)
        }
    }

    /// Sends `request` through the full application router with `auth` stubbed.
    async fn send(auth: Arc<StubAuth>, request: Request<Body>) -> Response {
        let mut state = test_support::default_state().await;
        state.auth = auth;
        app::router(state).oneshot(request).await.unwrap()
    }

    fn post_json(path: &str, body: &Value) -> Request<Body> {
        post_raw(path, body.to_string(), "application/json")
    }

    fn post_raw(path: &str, body: String, content_type: &str) -> Request<Body> {
        Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap()
    }

    fn logout_request(csrf: bool, cookie: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri("/api/auth/logout");
        if csrf {
            builder = builder.header("x-csrf-protection", "1");
        }
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        builder.body(Body::empty()).unwrap()
    }

    async fn json_body(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn set_cookie(response: &Response) -> String {
        response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .to_owned()
    }

    fn signup_body() -> Value {
        json!({
            "email": "  Ada@Example.com ",
            "password": "correct horse battery",
            "display_name": " Ada Lovelace "
        })
    }

    fn login_body() -> Value {
        json!({"email": " Ada@Example.com", "password": "correct horse battery"})
    }

    #[tokio::test]
    async fn accepted_signup_is_uncacheable_and_reveals_nothing() {
        let auth = Arc::new(StubAuth::default());
        let response = send(auth.clone(), post_json("/api/auth/signup", &signup_body())).await;

        assert_eq!(response.status(), StatusCode::ACCEPTED);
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
            let mut body = signup_body();
            body[field] = json!("ADMIN");
            let auth = Arc::new(StubAuth::default());
            let response = send(auth.clone(), post_json("/api/auth/signup", &body)).await;

            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{field}"
            );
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
        let response = send(
            Arc::new(StubAuth::default()),
            post_json("/api/auth/signup", &body),
        )
        .await;

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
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
        let response = send(
            Arc::new(StubAuth::default()),
            post_json("/api/auth/signup", &json!({"email": "ada@example.com"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            json_body(response).await["error"]["fields"][0]["code"],
            "required"
        );

        for path in ["/api/auth/signup", "/api/auth/login"] {
            let response = send(
                Arc::new(StubAuth::default()),
                post_raw(path, "email=a".to_owned(), "text/plain"),
            )
            .await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        }
    }

    #[tokio::test]
    async fn datastore_outage_returns_503_and_internal_failure_500() {
        for path in ["/api/auth/signup", "/api/auth/login"] {
            let body = if path.ends_with("signup") {
                signup_body()
            } else {
                login_body()
            };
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
                let response =
                    send(Arc::new(StubAuth::failing(outcome)), post_json(path, &body)).await;
                assert_eq!(response.status(), expected, "{path}");
                assert!(response.headers().get(header::SET_COOKIE).is_none());
                assert_eq!(json_body(response).await["error"]["code"], code);
            }
        }
    }

    #[tokio::test]
    async fn credential_routes_only_accept_post() {
        for path in ["/api/auth/signup", "/api/auth/login", "/api/auth/logout"] {
            let response = send(
                Arc::new(StubAuth::default()),
                Request::builder().uri(path).body(Body::empty()).unwrap(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{path}");
        }
    }

    #[tokio::test]
    async fn login_returns_the_access_token_in_the_body_and_refresh_only_in_a_cookie() {
        let auth = Arc::new(StubAuth::default());
        let response = send(auth.clone(), post_json("/api/auth/login", &login_body())).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let cookie = set_cookie(&response);
        assert!(cookie.starts_with(&format!("school_refresh={REFRESH}")));
        for attribute in [
            "HttpOnly",
            "SameSite=Strict",
            "Secure",
            "Path=/api/auth",
            "Max-Age=604800",
        ] {
            assert!(cookie.contains(attribute), "{attribute} missing: {cookie}");
        }

        let body = json_body(response).await;
        assert_eq!(body["access_token"], "header.claims.signature");
        assert_eq!(body["token_type"], "Bearer");
        assert_eq!(body["expires_in"], 900);
        assert_eq!(body["user"]["role"], "STUDENT");
        assert_eq!(body["user"]["email_verified"], false);
        assert_eq!(body["user"]["display_name"], "Ada");
        assert!(
            !body.to_string().contains(REFRESH),
            "refresh token leaked into the body"
        );
        let mut keys: Vec<_> = body["user"].as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["display_name", "email", "email_verified", "id", "role"]
        );
        assert_eq!(*auth.logins.lock().unwrap(), ["ada@example.com"]);
    }

    #[tokio::test]
    async fn failed_logins_share_one_response_and_set_no_cookie() {
        let response = send(
            Arc::new(StubAuth::failing(AuthError::InvalidCredentials)),
            post_json("/api/auth/login", &login_body()),
        )
        .await;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert!(response.headers().get(header::WWW_AUTHENTICATE).is_none());
        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "invalid_credentials");
        assert_eq!(body["error"]["message"], "invalid email or password");
    }

    #[tokio::test]
    async fn login_rejects_unknown_fields_and_malformed_email() {
        for body in [
            json!({"email": "ada@example.com", "password": "x", "role": "ADMIN"}),
            json!({"email": "nope", "password": "x"}),
            json!({"email": "ada@example.com", "password": ""}),
        ] {
            let auth = Arc::new(StubAuth::default());
            let response = send(auth.clone(), post_json("/api/auth/login", &body)).await;
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{body}"
            );
            assert!(auth.logins.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn logout_revokes_the_cookie_session_and_clears_the_cookie() {
        let auth = Arc::new(StubAuth::default());
        let response = send(
            auth.clone(),
            logout_request(true, Some("theme=dark; school_refresh=abc")),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let cookie = set_cookie(&response);
        assert!(cookie.starts_with("school_refresh=;"), "{cookie}");
        assert!(cookie.contains("Max-Age=0") && cookie.contains("Path=/api/auth"));
        assert_eq!(*auth.logouts.lock().unwrap(), ["abc"]);
    }

    #[tokio::test]
    async fn logout_without_a_cookie_still_clears_it() {
        let auth = Arc::new(StubAuth::default());
        let response = send(auth.clone(), logout_request(true, None)).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(set_cookie(&response).contains("Max-Age=0"));
        assert!(auth.logouts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn logout_without_the_csrf_header_is_forbidden_and_revokes_nothing() {
        let auth = Arc::new(StubAuth::default());
        let response = send(
            auth.clone(),
            logout_request(false, Some("school_refresh=abc")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert!(auth.logouts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn logout_during_a_redis_outage_keeps_the_cookie_for_a_retry() {
        let response = send(
            Arc::new(StubAuth::failing(AuthError::Unavailable)),
            logout_request(true, Some("school_refresh=abc")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
}
