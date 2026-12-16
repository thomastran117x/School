//! HTTP extraction and response mapping for the two content collections.

use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use sea_orm::prelude::Uuid;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::{
    dto::{Create, Delete, Patch},
    service::{Change, Outcome, Scope},
};
use crate::{
    error::AppError,
    extract::{ValidatedJson, ValidatedPath, ValidatedQuery},
    features::{
        auth::guard::ActiveAccount,
        courses::{
            CourseRole,
            access::{CourseAccess, audit},
        },
    },
    state::AppState,
};

/// Exactly one collection parent comes from the matched path.
#[derive(Deserialize, Validate)]
struct Parent {
    /// Course for a modules request.
    course_id: Option<Uuid>,
    /// Module for a materials request.
    module_id: Option<Uuid>,
}

/// Authenticate before parsing IDs or bodies. Only instructor memberships authorize edits.
impl FromRequestParts<AppState> for Scope {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let account = ActiveAccount::from_request_parts(parts, state)
            .await?
            .into_account();
        let ValidatedPath(path) = ValidatedPath::<Parent>::from_request_parts(parts, state).await?;
        let (course, published) = match (path.course_id, path.module_id) {
            (Some(id), None) => (id, true),
            (None, Some(id)) => state.content.parent(id).await?,
            _ => return Err(AppError::NotFound),
        };
        let actor = account.id;
        let access = CourseAccess::resolve(account, state.courses.find_for(course, actor).await?)?;
        if access.role() != Some(CourseRole::Instructor) {
            if !access.can_manage()
                && path.module_id.is_some()
                && (!published || access.course().published_at.is_none())
            {
                return Err(AppError::NotFound);
            }
            return Err(AppError::Forbidden);
        }
        access.require_writable()?;
        Ok(Self {
            actor,
            course,
            module: path.module_id,
        })
    }
}

/// Keep personalized content out of shared and browser caches.
fn private(status: StatusCode, data: impl Serialize) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

/// Return the authorized hierarchy from one database snapshot.
pub(super) async fn list(
    State(state): State<AppState>,
    access: CourseAccess,
) -> Result<Response, AppError> {
    Ok(private(StatusCode::OK, state.content.list(&access).await?))
}

/// Append an item to the resolved parent.
pub(super) async fn create(
    State(state): State<AppState>,
    scope: Scope,
    ValidatedJson(input): ValidatedJson<Create>,
) -> Result<Response, AppError> {
    mutate(state, scope, Change::Create(input)).await
}

/// Edit an item or reorder its siblings.
pub(super) async fn patch(
    State(state): State<AppState>,
    scope: Scope,
    ValidatedJson(input): ValidatedJson<Patch>,
) -> Result<Response, AppError> {
    let change = match input {
        Patch::Edit(edit) => Change::Edit(edit),
        Patch::Reorder(order) => Change::Reorder(order),
    };
    mutate(state, scope, change).await
}

/// Delete one item at the specified revision.
pub(super) async fn delete(
    State(state): State<AppState>,
    scope: Scope,
    ValidatedQuery(input): ValidatedQuery<Delete>,
) -> Result<Response, AppError> {
    mutate(state, scope, Change::Delete(input)).await
}

/// Audit only successful writes and never log payloads.
async fn mutate(state: AppState, scope: Scope, change: Change) -> Result<Response, AppError> {
    let (status, event) = match change {
        Change::Create(_) => (StatusCode::CREATED, "content_created"),
        Change::Edit(_) => (StatusCode::OK, "content_updated"),
        Change::Delete(_) => (StatusCode::NO_CONTENT, "content_deleted"),
        Change::Reorder(_) => (StatusCode::OK, "content_reordered"),
    };
    let result = state.content.apply(scope, change).await?;
    audit(event, scope.actor, scope.course);
    Ok(match result {
        Outcome::Item(item) => private(status, item),
        Outcome::Ordered(order) => private(status, order),
        Outcome::Deleted => status.into_response(),
    })
}
