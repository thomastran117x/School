//! Product features exposed by the backend.
//!
//! Each child module is a vertical slice that owns its transport handlers, models,
//! service logic, and feature-local tests.

/// Authentication: signup, login, logout and the token, session and identity
/// building blocks.
pub(crate) mod auth;
/// Ordered teaching materials and course announcements.
pub(crate) mod content;
/// Learning courses: the MySQL course and membership model, its transactional
/// store, and catalogue read caching.
pub(crate) mod courses;
/// Liveness and datastore-readiness endpoints.
pub(crate) mod health;
/// Transactional email: the Redis outbox and its delivery worker.
pub(crate) mod mail;
/// The signed-in user's own profile.
pub(crate) mod users;
