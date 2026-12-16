//! Each read uses a single MySQL snapshot for membership, release rules and data.

use sea_orm::{
    ColumnTrait, EntityTrait, JoinType, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
    RelationTrait,
    prelude::Expr,
    sea_query::{IntoCondition, SelectStatement},
};

use super::{
    entities::{announcement, asset, material, module},
    models::{ContentVisibility, MaterialType},
};
use crate::{
    features::{
        auth::identity::{AccountStatus, Role, entities::user},
        courses::{
            CourseRole,
            access::CourseAccess,
            entities::{course, course_membership},
        },
    },
    infrastructure::{DatabaseClient, DatabaseError},
};

/// Recheck the guard's authority at read time. A stale role or a removed
/// membership grants nothing. An administrator override also checks the live
/// account role and goes through the guard's audit path.
fn readable_course(access: &CourseAccess) -> (SelectStatement, bool) {
    let manager = access.require_manager().is_ok();
    let mut account = user::Entity::find_by_id(access.account().id)
        .select_only()
        .column(user::Column::Id)
        .filter(
            user::Column::AccountStatus.is_in([AccountStatus::Unverified, AccountStatus::Active]),
        );
    let mut course = course::Entity::find_by_id(access.course().id)
        .select_only()
        .column(course::Column::Id);
    if manager && access.role() != Some(CourseRole::Instructor) {
        account = account.filter(user::Column::Role.eq(Role::Admin));
        course = course.filter(Expr::exists(account.into_query()));
    } else {
        let role = if manager {
            CourseRole::Instructor
        } else {
            CourseRole::Student
        };
        course = course
            .inner_join(course_membership::Entity)
            .filter(course_membership::Column::UserId.in_subquery(account.into_query()))
            .filter(course_membership::Column::Role.eq(role));
        if !manager {
            // Archiving a never-published course does not release its contents.
            course = course.filter(course::Column::PublishedAt.is_not_null());
        }
    }
    (course.into_query(), manager)
}

/// Read the ordered hierarchy, retaining visible modules even if all of their
/// materials are hidden. Child visibility belongs in the LEFT JOIN condition.
pub async fn modules(
    db: &DatabaseClient,
    access: &CourseAccess,
) -> Result<Vec<(module::Model, Vec<material::Model>)>, DatabaseError> {
    let (course, manager) = readable_course(access);
    let mut modules = module::Entity::find().filter(module::Column::CourseId.in_subquery(course));
    let mut children = module::Relation::Materials.def();
    if !manager {
        modules = modules.filter(module::Column::Visibility.eq(ContentVisibility::Published));
        let course_id = access.course().id;
        children = children.on_condition(move |_, child| {
            Expr::col((child.clone(), material::Column::Visibility))
                .eq(ContentVisibility::Published)
                .and(
                    Expr::col((child.clone(), material::Column::MaterialType))
                        .ne(MaterialType::File)
                        .or(Expr::col((child.clone(), material::Column::FileCourseId))
                            .eq(course_id)
                            .and(
                                Expr::col((child, material::Column::FileId)).in_subquery(
                                    asset::eligible(course_id)
                                        .select_only()
                                        .column(asset::Column::Id)
                                        .into_query(),
                                ),
                            )),
                )
                .into_condition()
        });
    }
    let query = modules
        .join(JoinType::LeftJoin, children)
        .order_by_asc(module::Column::Position)
        .order_by_asc(material::Column::Position)
        .select_with(material::Entity);
    db.run(move |conn| Box::pin(query.all(conn))).await
}

/// Read the feed newest first, breaking timestamp ties by ID. Managers can
/// preview unreleased posts, with undated drafts following dated posts.
#[cfg_attr(not(test), allow(dead_code))] // The announcement feed follows in #95.
pub async fn announcements(
    db: &DatabaseClient,
    access: &CourseAccess,
) -> Result<Vec<announcement::Model>, DatabaseError> {
    let (course, manager) = readable_course(access);
    let mut query =
        announcement::Entity::find().filter(announcement::Column::CourseId.in_subquery(course));
    if !manager {
        query = query
            .filter(announcement::Column::Visibility.eq(ContentVisibility::Published))
            .filter(
                Expr::col(announcement::Column::PublishedAt).lte(Expr::cust("UTC_TIMESTAMP(6)")),
            );
    }
    let query = query
        .order_by_desc(announcement::Column::PublishedAt)
        .order_by_desc(announcement::Column::Id);
    db.run(move |conn| Box::pin(query.all(conn))).await
}
