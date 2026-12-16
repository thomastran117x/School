//! Parent-scoped optimistic ordering, independent of item edits.

use super::{
    dto::{Order, invalid},
    entities::{material, module},
    service::Scope,
    write::Failure,
};
use crate::error::AppError;
use sea_orm::{
    ColumnTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    prelude::Uuid, sea_query::CaseStatement,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

/// Fixed-width UUIDs make the input unambiguous. This is a precondition, never authorization.
pub(super) fn token(parent: Uuid, ids: impl Iterator<Item = Uuid>) -> String {
    let mut hash = Sha256::new();
    hash.update(parent.as_bytes());
    for id in ids {
        hash.update(id.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

/// Select a new tail position while holding the parent lock.
pub(super) async fn append(tx: &DatabaseTransaction, scope: Scope) -> Result<u32, Failure> {
    let last = if let Some(parent) = scope.module {
        material::Entity::find()
            .select_only()
            .column(material::Column::Position)
            .filter(material::Column::ModuleId.eq(parent))
            .order_by_desc(material::Column::Position)
            .into_tuple::<u32>()
            .one(tx)
            .await?
    } else {
        module::Entity::find()
            .select_only()
            .column(module::Column::Position)
            .filter(module::Column::CourseId.eq(scope.course))
            .order_by_desc(module::Column::Position)
            .into_tuple::<u32>()
            .one(tx)
            .await?
    };
    match last {
        None => Ok(0),
        Some(n) => n.checked_add(1).ok_or_else(|| {
            AppError::Conflict("reorder the collection before appending".into()).into()
        }),
    }
}

/// Validate against the locked sibling set before touching any positions.
pub(super) async fn reorder(
    tx: &DatabaseTransaction,
    scope: Scope,
    order: Order,
) -> Result<Order, Failure> {
    if let Some(parent) = scope.module {
        use material::Column::*;
        replace::<material::Entity>(tx, parent, [ModuleId, Id, Position], order).await
    } else {
        use module::Column::*;
        replace::<module::Entity>(tx, scope.course, [CourseId, Id, Position], order).await
    }
}

/// Move into unused high slots first, skipping even pre-existing sparse positions.
/// All batches share the parent lock and transaction, including the final renumbering.
async fn replace<E: EntityTrait>(
    tx: &DatabaseTransaction,
    parent: Uuid,
    columns: [E::Column; 3],
    order: Order,
) -> Result<Order, Failure> {
    let [owner, id, position] = columns;
    let rows = E::find()
        .select_only()
        .columns([id, position])
        .filter(owner.eq(parent))
        .order_by_asc(position)
        .lock_exclusive()
        .into_tuple::<(Uuid, u32)>()
        .all(tx)
        .await?;
    let Order {
        ordered_ids,
        order_token,
    } = order;
    if token(parent, rows.iter().map(|r| r.0)) != order_token {
        return Err(AppError::ConflictWith {
            code: "stale_order",
            message: "the collection order has changed",
        }
        .into());
    }
    let mut expected: HashSet<_> = rows.iter().map(|r| r.0).collect();
    if ordered_ids.len() != rows.len() || !ordered_ids.iter().all(|id| expected.remove(id)) {
        return Err(invalid("ordered_ids", "include every sibling exactly once").into());
    }
    let taken: HashSet<_> = rows.iter().map(|r| r.1).collect();
    let count = u32::try_from(rows.len()).map_err(|_| AppError::PayloadTooLarge)?;
    let spare = (count..=u32::MAX).rev().filter(|n| !taken.contains(n));
    let moves: Vec<_> = ordered_ids.iter().copied().zip(spare).collect();
    if moves.len() != rows.len() {
        return Err(AppError::Conflict("collection is too large to reorder".into()).into());
    }
    assign::<E>(tx, parent, columns, &moves).await?;
    let final_positions: Vec<_> = ordered_ids.iter().copied().zip(0..count).collect();
    assign::<E>(tx, parent, columns, &final_positions).await?;
    Ok(Order {
        order_token: token(parent, ordered_ids.iter().copied()),
        ordered_ids,
    })
}

/// Bound the number of MySQL parameters even for a large collection.
async fn assign<E: EntityTrait>(
    tx: &DatabaseTransaction,
    parent: Uuid,
    [owner, id, position]: [E::Column; 3],
    moves: &[(Uuid, u32)],
) -> Result<(), DbErr> {
    for batch in moves.chunks(256) {
        let cases = batch
            .iter()
            .fold(CaseStatement::new(), |cases, (key, slot)| {
                cases.case(id.eq(*key), *slot)
            });
        let changed = E::update_many()
            .col_expr(position, cases.into())
            .filter(owner.eq(parent))
            .filter(id.is_in(batch.iter().map(|r| r.0)))
            .exec(tx)
            .await?;
        if changed.rows_affected != batch.len() as u64 {
            return Err(DbErr::Custom("incomplete content reorder".into()));
        }
    }
    Ok(())
}
