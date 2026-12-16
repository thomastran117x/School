//! Course-scoped module and material editing and reading.

use crate::state::AppState;
use axum::{
    Router,
    routing::{get, post},
};

mod dto;
mod entities;
mod handlers;
#[cfg(test)]
mod integration;
mod models;
mod ordering;
#[cfg(test)]
mod router_tests;
pub(crate) mod service;
pub(crate) mod store;
mod write;

/// Both collections use the same edit, delete and reorder contract.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/courses/{course_id}/modules",
            get(handlers::list)
                .post(handlers::create)
                .patch(handlers::patch)
                .delete(handlers::delete),
        )
        .route(
            "/api/modules/{module_id}/materials",
            post(handlers::create)
                .patch(handlers::patch)
                .delete(handlers::delete),
        )
}
