//! Real MySQL coverage of content reads and changes after guard resolution.

mod api;

use std::{env, time::Duration};

use sea_orm::{
    ActiveModelTrait,
    ActiveValue::Set,
    DatabaseConnection, DbErr,
    prelude::{DateTime, Uuid},
};

use super::{
    models::{
        ContentVisibility::Published, MaterialPayload, draft_announcement, draft_material,
        draft_module,
    },
    store::{announcements, modules},
};
use crate::{
    config::{DatabaseSettings, DatabaseTlsMode},
    features::{
        auth::identity::{EmailAddress, NewStudentAccount, Role, UserAccount},
        courses::{
            CourseRole, CourseStatus, NewCourse, access::CourseAccess, entities::course,
            service::CourseRecord, store,
        },
    },
    infrastructure::DatabaseClient,
};

async fn client() -> DatabaseClient {
    DatabaseClient::initialize(&DatabaseSettings {
        url: env::var("DATABASE_URL").unwrap(),
        min_connections: 0,
        max_connections: 4,
        connect_timeout: Duration::from_secs(2),
        acquire_timeout: Duration::from_secs(5),
        query_timeout: Duration::from_secs(15),
        tls_mode: DatabaseTlsMode::Disabled,
        tls_ca_path: None,
    })
    .await
    .unwrap()
}

async fn account(db: &DatabaseConnection, role: Role) -> Result<UserAccount, DbErr> {
    let email = EmailAddress::parse(&format!("{}@example.com", Uuid::now_v7())).unwrap();
    let mut user = NewStudentAccount::new(&email, "Reader".to_owned()).into_active_model();
    user.role = Set(role);
    Ok(user.insert(db).await?.into())
}

async fn new_course(db: &DatabaseConnection, owner: Uuid) -> Result<course::Model, DbErr> {
    let new = NewCourse::new(owner, "Content", None, None, String::new()).unwrap();
    Ok(store::create_course(db, new).await?.unwrap())
}

fn viewer(
    user: &UserAccount,
    course: &course::Model,
    role: Option<CourseRole>,
) -> Option<CourseAccess> {
    CourseAccess::for_test(
        user.clone(),
        CourseRecord {
            course: course.clone(),
            role,
        },
    )
    .ok()
}

async fn released_module(
    db: &DatabaseConnection,
    course: Uuid,
    position: u32,
) -> Result<Uuid, DbErr> {
    let mut module = draft_module(course, "Released", position).unwrap();
    module.visibility = Set(Published);
    Ok(module.insert(db).await?.id)
}

async fn post(
    db: &DatabaseConnection,
    course: Uuid,
    author: Uuid,
    title: &str,
    at: Option<&str>,
) -> Result<Uuid, DbErr> {
    let mut post = draft_announcement(course, author, title, "Message".into()).unwrap();
    if let Some(at) = at {
        post.visibility = Set(Published);
        post.published_at = Set(Some(at.parse::<DateTime>().unwrap()));
    }
    Ok(post.insert(db).await?.id)
}

#[tokio::test]
#[ignore = "requires the integration-test MySQL service"]
async fn hierarchy_filters_both_levels_and_retains_empty_modules_and_archived_history() {
    let client = client().await;
    let (teacher, student, admin, other) = client
        .run(|db| {
            Box::pin(async move {
                let owner = account(db, Role::Instructor).await?;
                let reader = account(db, Role::Student).await?;
                let admin = account(db, Role::Admin).await?;
                let course = new_course(db, owner.id).await?;
                let other = new_course(db, reader.id).await?;
                released_module(db, other.id, 0).await?;
                store::add_member(db, course.id, reader.id, CourseRole::Student)
                    .await?
                    .unwrap();
                assert!(viewer(&reader, &course, Some(CourseRole::Student)).is_none());
                let empty = released_module(db, course.id, 9).await?;
                let hidden = draft_module(course.id, "Private", 3)
                    .unwrap()
                    .insert(db)
                    .await?;
                let first = released_module(db, course.id, 0).await?;
                let file = draft_material(
                    empty,
                    "File",
                    0,
                    MaterialPayload::File {
                        file_id: Uuid::now_v7(),
                    },
                )
                .unwrap()
                .insert(db)
                .await?;
                assert_eq!(file.file_course_id, None);
                draft_material(
                    first,
                    "Draft",
                    2,
                    MaterialPayload::Text {
                        body: "Secret".into(),
                    },
                )
                .unwrap()
                .insert(db)
                .await?;
                for (parent, position, payload) in [
                    (
                        first,
                        7,
                        MaterialPayload::Link {
                            link_url: "https://example.org".into(),
                        },
                    ),
                    (
                        hidden.id,
                        0,
                        MaterialPayload::Text {
                            body: "Hidden parent".into(),
                        },
                    ),
                    (
                        first,
                        0,
                        MaterialPayload::Text {
                            body: "Visible".into(),
                        },
                    ),
                ] {
                    let mut lesson = draft_material(parent, "Lesson", position, payload).unwrap();
                    lesson.visibility = Set(Published);
                    lesson.insert(db).await?;
                }
                let live = store::change_status(db, course.id, CourseStatus::Published)
                    .await?
                    .unwrap();
                Ok((
                    viewer(&owner, &live, Some(CourseRole::Instructor)).unwrap(),
                    viewer(&reader, &live, Some(CourseRole::Student)).unwrap(),
                    viewer(&admin, &live, None).unwrap(),
                    viewer(&reader, &other, Some(CourseRole::Instructor)).unwrap(),
                ))
            })
        })
        .await
        .unwrap();
    let all = modules(&client, &teacher).await.unwrap();
    assert_eq!(
        all.iter()
            .map(|(m, items)| (m.position, items.len()))
            .collect::<Vec<_>>(),
        [(0, 3), (3, 1), (9, 1)]
    );
    assert_eq!(modules(&client, &admin).await.unwrap(), all);
    assert_eq!(modules(&client, &other).await.unwrap().len(), 1);
    let visible = modules(&client, &student).await.unwrap();
    assert_eq!(visible.len(), 2);
    assert_eq!(visible[0].0.position, 0);
    assert_eq!(
        visible[0]
            .1
            .iter()
            .map(|item| item.position)
            .collect::<Vec<_>>(),
        [0, 7]
    );
    assert_eq!(visible[1].0.position, 9);
    assert!(visible[1].1.is_empty());

    let id = student.course().id;
    for status in [CourseStatus::Archived, CourseStatus::Published] {
        client
            .run(move |db| Box::pin(store::change_status(db, id, status)))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(modules(&client, &student).await.unwrap(), visible);
    }
    let user = student.account().id;
    client
        .run(move |db| Box::pin(store::remove_member(db, id, user)))
        .await
        .unwrap()
        .unwrap();
    assert!(modules(&client, &student).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires the integration-test MySQL service"]
async fn announcements_respect_release_time_course_and_current_role() {
    let client = client().await;
    let (author, student, expected) = client
        .run(|db| {
            Box::pin(async move {
                let owner = account(db, Role::Instructor).await?;
                let author = account(db, Role::Student).await?;
                let student = account(db, Role::Instructor).await?;
                let course = new_course(db, owner.id).await?;
                let other = new_course(db, student.id).await?;
                let live = store::change_status(db, course.id, CourseStatus::Published)
                    .await?
                    .unwrap();
                assert!(viewer(&student, &live, None).is_none());
                store::add_member(db, live.id, author.id, CourseRole::Instructor)
                    .await?
                    .unwrap();
                store::add_member(db, live.id, student.id, CourseRole::Student)
                    .await?
                    .unwrap();
                let at = Some("2020-05-03T12:00:00");
                post(db, other.id, student.id, "Other course", at).await?;
                post(db, live.id, author.id, "Private", None).await?;
                post(
                    db,
                    live.id,
                    author.id,
                    "Future",
                    Some("9999-01-01T00:00:00"),
                )
                .await?;
                let older =
                    post(db, live.id, author.id, "Older", Some("2020-01-01T00:00:00")).await?;
                let a = post(db, live.id, author.id, "One", at).await?;
                let b = post(db, live.id, author.id, "Two", at).await?;
                Ok((
                    viewer(&author, &live, Some(CourseRole::Instructor)).unwrap(),
                    viewer(&student, &live, Some(CourseRole::Student)).unwrap(),
                    [a.max(b), a.min(b), older],
                ))
            })
        })
        .await
        .unwrap();
    assert_eq!(announcements(&client, &author).await.unwrap().len(), 5);
    let released = announcements(&client, &student).await.unwrap();
    assert_eq!(
        released.iter().map(|post| post.id).collect::<Vec<_>>(),
        expected
    );
    let id = author.course().id;
    let user = author.account().id;
    client
        .run(move |db| Box::pin(store::change_member_role(db, id, user, CourseRole::Student)))
        .await
        .unwrap()
        .unwrap();
    assert!(announcements(&client, &author).await.unwrap().is_empty());
    client
        .run(move |db| Box::pin(store::remove_member(db, id, user)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(announcements(&client, &student).await.unwrap(), released);
}

#[tokio::test]
#[ignore = "requires the integration-test MySQL service"]
async fn archiving_a_draft_does_not_release_its_contents() {
    let client = client().await;
    let student = client
        .run(|db| {
            Box::pin(async move {
                let owner = account(db, Role::Instructor).await?;
                let student = account(db, Role::Student).await?;
                let course = new_course(db, owner.id).await?;
                store::add_member(db, course.id, student.id, CourseRole::Student)
                    .await?
                    .unwrap();
                released_module(db, course.id, 0).await?;
                post(
                    db,
                    course.id,
                    owner.id,
                    "Unreleased",
                    Some("2020-01-01T00:00:00"),
                )
                .await?;
                let archived = store::change_status(db, course.id, CourseStatus::Archived)
                    .await?
                    .unwrap();
                Ok(viewer(&student, &archived, Some(CourseRole::Student)).unwrap())
            })
        })
        .await
        .unwrap();
    assert!(modules(&client, &student).await.unwrap().is_empty());
    assert!(announcements(&client, &student).await.unwrap().is_empty());
}
