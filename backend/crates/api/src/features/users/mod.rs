//! User feature, mounted below `/api/users`.
//!
//! - `GET /me` returns the signed-in user's own profile (AUTH-02).
//! - `PATCH /me` updates its editable fields, currently the display name
//!   (AUTH-11).
//! - `DELETE /me` deletes the account after a recent reauthentication (AUTH-12).
//! - `GET /me/sign-in-methods` lists the password and linked providers, and
//!   `DELETE /me/sign-in-methods/{provider}` unlinks one after a recent
//!   reauthentication, never the last (AUTH-17). Linking starts at
//!   `POST /api/auth/oauth/{provider}/start` with the `link` intent.
//!
//! Below `/me`, the user id always comes from the verified access token, never
//! from the request, so a caller can only ever read their own record.
//!
//! Administrators use a separate router below `/api/admin/users` to find an
//! account and grant or revoke the global instructor role (AUTH-16); see
//! [`admin`](crate::features::users::admin). Lookup and the
//! account-lifecycle policy live in [`UserService`](crate::features::users::service::UserService).

pub(crate) mod admin;
mod handlers;
mod models;
pub(crate) mod service;

use axum::{Router, routing::get};

use crate::state::AppState;

/// Builds the user router mounted below `/api/users`.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/me",
            get(handlers::me)
                .patch(handlers::update_me)
                .delete(handlers::delete_me),
        )
        .route("/me/sign-in-methods", get(handlers::sign_in_methods))
        .route(
            "/me/sign-in-methods/{provider}",
            axum::routing::delete(handlers::unlink),
        )
}
