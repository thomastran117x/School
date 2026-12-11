//! Authentication feature, mounted below `/api/auth`.
//!
//! - `POST /signup` registers an unverified student (AUTH-05).
//! - `POST /login` exchanges email and password for an access token and a
//!   refresh cookie (AUTH-02).
//! - `POST /logout` revokes the cookie's refresh session (AUTH-02).
//! - `POST /refresh` rotates the refresh cookie and issues a new access token
//!   (AUTH-07).
//! - `POST /logout-all` revokes every session of the bearer (AUTH-07).
//! - `POST /verify-email`, `/resend-verification`, `/forgot-password` and
//!   `/reset-password` verify addresses and recover passwords through one-time
//!   email links (AUTH-13).
//! - `POST /reauthenticate` checks the password of the signed-in user and
//!   unlocks one sensitive operation for five minutes (AUTH-12); see
//!   [`step_up`](crate::features::auth::step_up).
//! - `POST /oauth/{provider}/start` and `GET /oauth/{provider}/callback` sign in
//!   with an OpenID Connect provider (AUTH-08); see
//!   [`oidc`](crate::features::auth::oidc).
//!
//! Authorization guards for every protected route live in
//! [`guard`](crate::features::auth::guard)
//! (AUTH-04).
//!
//! Building blocks: the stateless JWT access-token service and its
//! `AuthenticatedPrincipal` extractor (AUTH-06), the Redis refresh-session store
//! (REDIS-02), the MySQL identity model and store (AUTH-01), and Argon2id
//! password hashing.
//!
//! Rate limits (AUTH-14), all failing closed when Redis is down:
//!
//! - Credential routes (signup, login, reauthenticate) and provider sign-in use
//!   the strict per-IP `auth_ip` policy plus `auth_account` per address or user.
//! - Email-link routes (verify, resend, forgot, reset) use `auth_recovery_ip`;
//!   resend and forgot also use `auth_email` per address, on top of the outbox's
//!   per-account cooldown.
//! - Cookie routes (refresh, logout, logout-all) use `auth_refresh`, as generous
//!   as general traffic: they are authorized by an unguessable 256-bit token and
//!   the CSRF header, and a campus NAT refreshes for many users at once.

// Some accessors and error labels are only exercised by tests.
#[allow(dead_code, unused_imports)]
pub(crate) mod access_token;
pub(crate) mod cookie;
mod csrf;
pub(crate) mod email_token;
// Role guards have no production caller until course and admin routes land
// (#14, #117, #123).
#[allow(dead_code)]
pub(crate) mod guard;
mod handlers;
pub(crate) mod identity;
mod models;
pub(crate) mod oidc;
pub(crate) mod password;
pub(crate) mod recovery;
pub(crate) mod refresh_store;
#[cfg(test)]
mod security_tests;
pub(crate) mod service;
pub(crate) mod step_up;
pub(crate) mod token;

use axum::{Router, middleware::from_fn_with_state, routing::post};

use crate::{
    middleware::rate_limit::{RateLimiter, limit_by_ip},
    state::AppState,
};

/// Builds the authentication router mounted below `/api/auth`.
///
/// `route_layer` applies the strict per-IP policy only to matched credential
/// routes, so probing unknown paths is not counted against it.
pub(crate) fn router(limiter: &RateLimiter) -> Router<AppState> {
    let policies = limiter.policies();
    let credentials = Router::new()
        .route("/signup", post(handlers::signup))
        .route("/login", post(handlers::login))
        .route("/reauthenticate", post(handlers::reauthenticate))
        .route_layer(from_fn_with_state(
            limiter.ip_limit(policies.auth_ip),
            limit_by_ip,
        ));
    let recovery = Router::new()
        .route("/verify-email", post(handlers::verify_email))
        .route("/resend-verification", post(handlers::resend_verification))
        .route("/forgot-password", post(handlers::forgot_password))
        .route("/reset-password", post(handlers::reset_password))
        .route_layer(from_fn_with_state(
            limiter.ip_limit(policies.auth_recovery_ip),
            limit_by_ip,
        ));
    let sessions = Router::new()
        .route("/refresh", post(handlers::refresh))
        .route("/logout", post(handlers::logout))
        .route("/logout-all", post(handlers::logout_all))
        .route_layer(from_fn_with_state(
            limiter.ip_limit(policies.auth_refresh),
            limit_by_ip,
        ));
    credentials
        .merge(recovery)
        .merge(sessions)
        .nest("/oauth", oidc::router(limiter))
}
