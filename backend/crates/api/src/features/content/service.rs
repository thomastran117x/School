//! Injectable authoring and reading use cases.

use async_trait::async_trait;
use sea_orm::{EntityTrait, QuerySelect, prelude::Uuid};

use super::{
    dto::{Create, Delete, Edit, Hierarchy, Item, Order},
    entities::module,
    store, write,
};
use crate::{
    error::AppError,
    features::courses::{CourseRole, access::CourseAccess},
    infrastructure::DatabaseClient,
};

/// A collection resolved from the route and current membership.
#[derive(Clone, Copy)]
pub(crate) struct Scope {
    /// Authenticated account.
    pub actor: Uuid,
    /// Authoritative owning course.
    pub course: Uuid,
    /// Parent when editing materials.
    pub module: Option<Uuid>,
}

/// A single atomic content operation.
pub(crate) enum Change {
    /// Append a private draft.
    Create(Create),
    /// Edit or change visibility.
    Edit(Edit),
    /// Remove one item.
    Delete(Delete),
    /// Replace the entire sibling order.
    Reorder(Order),
}

/// The committed result of one operation.
pub(crate) enum Outcome {
    /// A created or updated resource.
    Item(Item),
    /// The committed sibling order.
    Ordered(Order),
    /// The resource was deleted.
    Deleted,
}

/// Contract consumed by the router and its authorization extractor.
#[async_trait]
pub(crate) trait ContentService: Send + Sync {
    /// List the caller's visible hierarchy.
    async fn list(&self, access: &CourseAccess) -> Result<Hierarchy, AppError>;
    /// Resolve a module's course and publication state before applying the course guard.
    async fn parent(&self, module: Uuid) -> Result<(Uuid, bool), AppError>;
    /// Reauthorize and apply a mutation atomically.
    async fn apply(&self, scope: Scope, change: Change) -> Result<Outcome, AppError>;
}

/// The production service uses the application's bounded MySQL pool.
pub(crate) struct DefaultContentService(pub DatabaseClient);

#[async_trait]
impl ContentService for DefaultContentService {
    async fn list(&self, access: &CourseAccess) -> Result<Hierarchy, AppError> {
        let rows = store::modules(&self.0, access)
            .await
            .map_err(|_| AppError::DependencyUnavailable)?;
        Ok(Hierarchy::new(
            access.course().id,
            rows,
            access.role() == Some(CourseRole::Instructor),
            access.can_manage(),
        ))
    }

    async fn parent(&self, id: Uuid) -> Result<(Uuid, bool), AppError> {
        let query = module::Entity::find_by_id(id)
            .select_only()
            .columns([module::Column::CourseId, module::Column::Visibility])
            .into_tuple::<(Uuid, super::models::ContentVisibility)>();
        let (course, visibility) = self
            .0
            .run(move |db| Box::pin(query.one(db)))
            .await
            .map_err(|_| AppError::DependencyUnavailable)?
            .ok_or(AppError::NotFound)?;
        Ok((
            course,
            visibility == super::models::ContentVisibility::Published,
        ))
    }

    async fn apply(&self, scope: Scope, change: Change) -> Result<Outcome, AppError> {
        self.0
            .run(move |db| Box::pin(write::apply(db, scope, change)))
            .await
            .map_err(|_| AppError::DependencyUnavailable)?
    }
}
