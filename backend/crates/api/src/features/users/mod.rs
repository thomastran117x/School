//! User feature, mounted below `/api/users`.
//!
//! - `GET /me` returns the signed-in user's own profile (AUTH-02).
//! - `PATCH /me` updates its editable fields, currently the display name
//!   (AUTH-11).
//! - `DELETE /me` deletes the account after a recent reauthentication (AUTH-12).
//!
//! The user id always comes from the verified access token, never from the
//! request, so a caller can only ever read their own record. Lookup and the
//! account-lifecycle policy live in [`UserService`](crate::features::users::service::UserService).

mod handlers;
mod models;
pub(crate) mod service;

use axum::{Router, routing::get};

use crate::state::AppState;

/// Builds the user router mounted below `/api/users`.
pub(crate) fn router() -> Router<AppState> {
    Router::new().route(
        "/me",
        get(handlers::me)
            .patch(handlers::update_me)
            .delete(handlers::delete_me),
    )
}
