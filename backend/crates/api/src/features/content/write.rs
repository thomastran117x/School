//! Recheck authority and apply a content mutation in the same transaction.

use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseTransaction,
    DbErr, EntityTrait, IntoActiveModel, ModelTrait, QueryFilter, QuerySelect, TransactionTrait,
    prelude::Uuid,
};
use thiserror::Error;

use super::{
    dto::{Create, Delete, Edit, invalid},
    entities::{asset, material, module},
    models::{self, ContentError, ContentVisibility, MaterialPayload},
    ordering,
    service::{Change, Outcome, Scope},
};
use crate::{
    error::AppError,
    features::{
        auth::identity::{AccountStatus, entities::user},
        courses::{
            CourseRole, CourseStatus,
            access::COURSE_ARCHIVED,
            entities::{course, course_membership},
        },
    },
};

/// Keep raw database failures inside DatabaseClient's error boundary.
#[derive(Debug, Error)]
pub(super) enum Failure {
    /// The database operation failed.
    #[error("content database operation failed")]
    Database(#[from] DbErr),
    /// The request was refused by a domain rule.
    #[error(transparent)]
    Refused(#[from] AppError),
}

impl From<ContentError> for Failure {
    fn from(error: ContentError) -> Self {
        Self::Refused(error.into())
    }
}

/// Commit exactly once, only after validating and applying the entire operation.
pub(super) async fn apply(
    db: &DatabaseConnection,
    scope: Scope,
    change: Change,
) -> Result<Result<Outcome, AppError>, DbErr> {
    let tx = db.begin().await?;
    match execute(&tx, scope, change).await {
        Ok(result) => {
            tx.commit().await?;
            Ok(Ok(result))
        }
        Err(error) => {
            tx.rollback().await?;
            match error {
                Failure::Database(db) => Err(db),
                Failure::Refused(reason) => Ok(Err(reason)),
            }
        }
    }
}

/// Lock the course before its membership and descendants, matching the course store.
/// Only changes to a sibling set need an exclusive lock on its parent.
async fn execute(
    tx: &DatabaseTransaction,
    scope: Scope,
    change: Change,
) -> Result<Outcome, Failure> {
    let structural = !matches!(change, Change::Edit(_));
    let course = course::Entity::find_by_id(scope.course);
    let course = if scope.module.is_none() && structural {
        course.lock_exclusive()
    } else {
        course.lock_shared()
    }
    .one(tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let membership = course_membership::Entity::find_by_id((scope.course, scope.actor))
        .lock_shared()
        .one(tx)
        .await?
        .ok_or(AppError::NotFound)?;
    if membership.role != CourseRole::Instructor {
        return Err(AppError::Forbidden.into());
    }
    if user::Entity::find_by_id(scope.actor)
        .filter(
            user::Column::AccountStatus.is_in([AccountStatus::Active, AccountStatus::Unverified]),
        )
        .lock_shared()
        .one(tx)
        .await?
        .is_none()
    {
        return Err(AppError::Unauthorized.into());
    }
    if course.status == CourseStatus::Archived {
        return Err(COURSE_ARCHIVED.into());
    }
    if let Some(parent) = scope.module {
        let module =
            module::Entity::find_by_id(parent).filter(module::Column::CourseId.eq(scope.course));
        if structural {
            module.lock_exclusive()
        } else {
            module.lock_shared()
        }
        .one(tx)
        .await?
        .ok_or(AppError::NotFound)?;
    }
    match change {
        Change::Create(input) => create(tx, scope, input).await,
        Change::Edit(input) => edit(tx, scope, input).await,
        Change::Delete(input) => delete(tx, scope, input).await,
        Change::Reorder(order) => Ok(Outcome::Ordered(ordering::reorder(tx, scope, order).await?)),
    }
}

/// Bind new references only for the uploader. Publishing an existing binding
/// requires a fresh clean verdict but does not transfer ownership.
async fn verify(
    tx: &DatabaseTransaction,
    scope: Scope,
    id: Uuid,
    attaching: bool,
) -> Result<(), Failure> {
    let mut query = asset::eligible(scope.course).filter(asset::Column::Id.eq(id));
    if attaching {
        query = query.filter(asset::Column::OwnerUserId.eq(scope.actor));
    }
    if query.lock_shared().one(tx).await?.is_none() {
        return Err(unavailable_file().into());
    }
    Ok(())
}

/// Use one refusal for wrong owner, wrong purpose, missing, expired and non-clean files.
fn unavailable_file() -> AppError {
    AppError::ConflictWith {
        code: "file_unavailable",
        message: "the file is unavailable for this material",
    }
}

/// Modules never accept a material payload.
fn no_payload(payload: Option<MaterialPayload>) -> Result<(), AppError> {
    if payload.is_some() {
        return Err(invalid("payload", "modules cannot contain a payload"));
    }
    Ok(())
}

/// Append after the last sibling, including any drafts.
async fn create(tx: &DatabaseTransaction, scope: Scope, input: Create) -> Result<Outcome, Failure> {
    let position = ordering::append(tx, scope).await?;
    if let Some(parent) = scope.module {
        let payload = input
            .payload
            .ok_or_else(|| invalid("payload", "a material requires a payload"))?;
        let file = match &payload {
            MaterialPayload::File { file_id } => Some(*file_id),
            _ => None,
        };
        let mut row = models::draft_material(parent, &input.title, position, payload)?;
        if let Some(id) = file {
            verify(tx, scope, id, true).await?;
            row.file_course_id = Set(Some(scope.course));
        }
        Ok(Outcome::Item(row.insert(tx).await?.into()))
    } else {
        no_payload(input.payload)?;
        let row = models::draft_module(scope.course, &input.title, position)?;
        Ok(Outcome::Item(row.insert(tx).await?.into()))
    }
}

/// Match a revision after the row is locked, independently of ordering.
fn check_version(actual: u32, expected: u32) -> Result<(), AppError> {
    if actual != expected {
        return Err(AppError::ConflictWith {
            code: "stale_version",
            message: "the item has changed",
        });
    }
    Ok(())
}

/// Advance an item revision without wrapping.
fn next_version(actual: u32, expected: u32) -> Result<u32, AppError> {
    check_version(actual, expected)?;
    actual
        .checked_add(1)
        .ok_or_else(|| AppError::Conflict("item revision exhausted".into()))
}

/// Lock a module only within the already authorized course.
async fn module_for_update(
    tx: &DatabaseTransaction,
    course: Uuid,
    id: Uuid,
) -> Result<module::Model, Failure> {
    Ok(module::Entity::find_by_id(id)
        .filter(module::Column::CourseId.eq(course))
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or(AppError::NotFound)?)
}

/// Lock a material only within the already authorized module.
async fn material_for_update(
    tx: &DatabaseTransaction,
    parent: Uuid,
    id: Uuid,
) -> Result<material::Model, Failure> {
    Ok(material::Entity::find_by_id(id)
        .filter(material::Column::ModuleId.eq(parent))
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or(AppError::NotFound)?)
}

/// Apply only requested fields. Replacing a payload clears the previous binding.
async fn edit(tx: &DatabaseTransaction, scope: Scope, input: Edit) -> Result<Outcome, Failure> {
    let Some(parent) = scope.module else {
        no_payload(input.payload)?;
        let old = module_for_update(tx, scope.course, input.id).await?;
        let version = next_version(old.version, input.version)?;
        let mut row = old.into_active_model();
        if let Some(title) = input.title {
            row.title = Set(models::title(&title)?);
        }
        if let Some(visibility) = input.visibility {
            row.visibility = Set(visibility);
        }
        row.version = Set(version);
        return Ok(Outcome::Item(row.update(tx).await?.into()));
    };
    let old = material_for_update(tx, parent, input.id).await?;
    let version = next_version(old.version, input.version)?;
    let visibility = input.visibility.unwrap_or(old.visibility);
    let bound = old.file_course_id.and(old.file_id);
    let old_file = old.file_id;
    let mut row = old.into_active_model();
    if let Some(title) = input.title {
        row.title = Set(models::title(&title)?);
    }
    if let Some(payload) = input.payload {
        if let MaterialPayload::File { file_id } = &payload {
            verify(tx, scope, *file_id, bound != Some(*file_id)).await?;
        }
        models::set_payload(&mut row, payload)?;
        if matches!(row.file_id, Set(Some(_))) {
            row.file_course_id = Set(Some(scope.course));
        }
    } else if visibility == ContentVisibility::Published && old_file.is_some() {
        verify(tx, scope, bound.ok_or_else(unavailable_file)?, false).await?;
    }
    row.visibility = Set(visibility);
    row.version = Set(version);
    Ok(Outcome::Item(row.update(tx).await?.into()))
}

/// Never cascade to child materials or to private assets.
async fn delete(tx: &DatabaseTransaction, scope: Scope, input: Delete) -> Result<Outcome, Failure> {
    if let Some(parent) = scope.module {
        let row = material_for_update(tx, parent, input.id).await?;
        check_version(row.version, input.version)?;
        row.delete(tx).await?;
    } else {
        let row = module_for_update(tx, scope.course, input.id).await?;
        check_version(row.version, input.version)?;
        if material::Entity::find()
            .filter(material::Column::ModuleId.eq(row.id))
            .one(tx)
            .await?
            .is_some()
        {
            return Err(AppError::ConflictWith {
                code: "module_not_empty",
                message: "remove the module's materials first",
            }
            .into());
        }
        row.delete(tx).await?;
    }
    Ok(Outcome::Deleted)
}
