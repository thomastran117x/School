//! Authentication feature, mounted below `/api/auth`.
//!
//! - `POST /signup` registers an unverified student (AUTH-05).
//!
//! Building blocks: the stateless JWT access-token service and its
//! `AuthenticatedPrincipal` extractor (AUTH-06), the Redis refresh-session store
//! (REDIS-02), the MySQL identity model and store (AUTH-01), and Argon2id
//! password hashing. Every route is behind the fail-closed `auth_ip` rate limit;
//! handlers taking an email also apply `auth_account`.

// Issuance is called by login and refresh, and the extractor by role guards,
// which land in later slices.
#[allow(dead_code, unused_imports)]
pub(crate) mod access_token;
mod handlers;
// Entity types and OAuth insert models are consumed by AUTH-08/09.
#[allow(dead_code, unused_imports)]
pub(crate) mod identity;
mod models;
pub(crate) mod password;
// The store is consumed by login, logout and refresh.
#[allow(dead_code, unused_imports)]
pub(crate) mod refresh_store;
pub(crate) mod service;

use axum::{Router, middleware::from_fn_with_state, routing::post};

use crate::{
    middleware::rate_limit::{RateLimiter, limit_by_ip},
    state::AppState,
};

/// Builds the authentication router mounted below `/api/auth`.
///
/// `route_layer` applies the strict per-IP policy only to matched routes, so
/// probing unknown paths is not counted against it.
pub(crate) fn router(limiter: &RateLimiter) -> Router<AppState> {
    Router::new()
        .route("/signup", post(handlers::signup))
        .route_layer(from_fn_with_state(
            limiter.ip_limit(limiter.policies().auth_ip),
            limit_by_ip,
        ))
}
