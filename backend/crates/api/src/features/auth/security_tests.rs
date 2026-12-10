//! Cross-cutting security regression tests for the authentication surface
//! (AUTH-14).
//!
//! They exercise the whole application router, so a route added later without
//! its rate limit or CSRF protection fails here rather than in production.

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
    app, config::RateLimitSettings, middleware::rate_limit::limiter::tests::offline_limiter,
    state::test_support,
};

/// Every authentication route, with a body that passes validation.
fn auth_routes() -> Vec<(Method, &'static str, Option<Value>)> {
    vec![
        (
            Method::POST,
            "/api/auth/signup",
            Some(
                json!({"email": "a@b.co", "password": "a long enough password", "display_name": "A"}),
            ),
        ),
        (
            Method::POST,
            "/api/auth/login",
            Some(json!({"email": "a@b.co", "password": "x"})),
        ),
        (
            Method::POST,
            "/api/auth/reauthenticate",
            Some(json!({"password": "x"})),
        ),
        (
            Method::POST,
            "/api/auth/verify-email",
            Some(json!({"token": "x"})),
        ),
        (
            Method::POST,
            "/api/auth/resend-verification",
            Some(json!({"email": "a@b.co"})),
        ),
        (
            Method::POST,
            "/api/auth/forgot-password",
            Some(json!({"email": "a@b.co"})),
        ),
        (
            Method::POST,
            "/api/auth/reset-password",
            Some(json!({"token": "x", "password": "a long enough password"})),
        ),
        (Method::POST, "/api/auth/refresh", None),
        (Method::POST, "/api/auth/logout", None),
        (Method::POST, "/api/auth/logout-all", None),
        (
            Method::POST,
            "/api/auth/oauth/google/start",
            Some(json!({"intent": "signin"})),
        ),
        (Method::GET, "/api/auth/oauth/google/callback?state=x", None),
    ]
}

fn request(method: Method, path: &str, body: Option<&Value>, csrf: bool) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if csrf {
        builder = builder.header("x-csrf-protection", "1");
    }
    match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn code(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null)["error"]["code"].clone()
}

/// The application with rate limiting on and Redis unreachable.
async fn app_without_redis() -> Router {
    let mut state = test_support::default_state().await;
    let (limiter, _) = offline_limiter(&RateLimitSettings::default()).await;
    state.rate_limiter = limiter;
    app::router(state)
}

#[tokio::test]
async fn every_auth_route_fails_closed_when_the_limiter_store_is_down() {
    let app = app_without_redis().await;
    for (method, path, body) in auth_routes() {
        let response = app
            .clone()
            .oneshot(request(method.clone(), path, body.as_ref(), true))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {path} must be behind a fail-closed limit"
        );
        assert!(
            response.headers().contains_key(header::RETRY_AFTER),
            "{method} {path}"
        );
        assert_eq!(code(response).await, "rate_limit_unavailable", "{path}");
    }
}

#[tokio::test]
async fn cookie_routes_require_the_csrf_header() {
    let state = test_support::default_state().await;
    let app = app::router(state);
    for (path, body) in [
        ("/api/auth/refresh", None),
        ("/api/auth/logout", None),
        (
            "/api/auth/oauth/google/start",
            Some(json!({"intent": "signin"})),
        ),
        (
            "/api/auth/oauth/google/start",
            Some(json!({"intent": "reauthenticate"})),
        ),
    ] {
        let response = app
            .clone()
            .oneshot(request(Method::POST, path, body.as_ref(), false))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path} {body:?}");
        assert_eq!(code(response).await, "forbidden");
    }
}

#[tokio::test]
async fn bearer_routes_refuse_anonymous_callers() {
    let state = test_support::default_state().await;
    let app = app::router(state);
    for (method, path, body) in [
        (Method::POST, "/api/auth/logout-all", None),
        (
            Method::POST,
            "/api/auth/reauthenticate",
            Some(json!({"password": "x"})),
        ),
        (Method::GET, "/api/users/me", None),
        (
            Method::PATCH,
            "/api/users/me",
            Some(json!({"display_name": "A"})),
        ),
        (
            Method::DELETE,
            "/api/users/me",
            Some(json!({"acknowledged": true})),
        ),
        (Method::GET, "/api/users/me/sign-in-methods", None),
        (Method::DELETE, "/api/users/me/sign-in-methods/google", None),
    ] {
        let response = app
            .clone()
            .oneshot(request(method.clone(), path, body.as_ref(), true))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {path}"
        );
        assert_eq!(code(response).await, "unauthorized", "{method} {path}");
    }
}
