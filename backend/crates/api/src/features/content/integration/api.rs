//! Module and material workflows through the application and real MySQL.

use crate::features::courses::{CourseRole, e2e_tests::World, store};
use axum::http::Method;
use sea_orm::{ConnectionTrait, DbBackend, Statement, prelude::Uuid};
use serde_json::{Value, json};

/// Exercise a write through the real application, checking the status and response.
async fn request(
    w: &World,
    user: Uuid,
    method: Method,
    path: &str,
    body: Value,
    status: u16,
) -> Value {
    let (actual, response) = w
        .call(method, path, user, (!body.is_null()).then_some(body))
        .await;
    assert_eq!(actual, status, "{path}: {response}");
    response
}

/// A published course and two distinct roles.
async fn setup() -> (World, Uuid, Uuid, Uuid, String) {
    let w = World::new(100).await;
    let teacher = w.instructor().await;
    let student = w.student().await;
    let course = w.published_course(teacher).await.parse().unwrap();
    member(&w, course, student, CourseRole::Student).await;
    (
        w,
        teacher,
        student,
        course,
        format!("/api/courses/{course}/modules"),
    )
}

async fn member(w: &World, course: Uuid, actor: Uuid, role: CourseRole) {
    w.database
        .run(move |db| Box::pin(store::add_member(db, course, actor, role)))
        .await
        .unwrap()
        .unwrap();
}

fn id(row: &Value) -> Uuid {
    row["id"].as_str().unwrap().parse().unwrap()
}

async fn append(w: &World, teacher: Uuid, path: &str, body: Value) -> Uuid {
    let row = request(w, teacher, Method::POST, path, body, 201).await;
    assert_eq!(row["visibility"], "DRAFT");
    assert_eq!(row["version"], 0);
    id(&row)
}

async fn publish(w: &World, teacher: Uuid, path: &str, target: Uuid) {
    let row = request(
        w,
        teacher,
        Method::PATCH,
        path,
        json!({"id":target,"version":0,"visibility":"PUBLISHED"}),
        200,
    )
    .await;
    assert_eq!(row["version"], 1);
    assert_eq!(row["visibility"], "PUBLISHED");
}

#[tokio::test]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn publish_reorder_edit_and_delete_preserve_visibility_and_scope() {
    let (w, teacher, student, _, path) = setup().await;
    let hidden = append(&w, teacher, &path, json!({"title":"Hidden"})).await;
    let first = append(&w, teacher, &path, json!({"title":"Week one"})).await;
    let second = append(&w, teacher, &path, json!({"title":"Week two"})).await;
    let children = format!("/api/modules/{first}/materials");
    let text = append(
        &w,
        teacher,
        &children,
        json!({"title":"Notes","payload":{"material_type":"TEXT","body":"Read me"}}),
    )
    .await;
    let link = append(
        &w,
        teacher,
        &children,
        json!({"title":"Link","payload":{"material_type":"LINK","link_url":"https://EXAMPLE.org"}}),
    )
    .await;
    let secret = append(
        &w,
        teacher,
        &children,
        json!({"title":"Secret","payload":{"material_type":"TEXT","body":"Private"}}),
    )
    .await;
    publish(&w, teacher, &children, text).await;
    publish(&w, teacher, &children, link).await;
    assert_eq!(w.get(&path, student).await.1["modules"], json!([]));
    publish(&w, teacher, &path, first).await;
    publish(&w, teacher, &path, second).await;
    let teacher_view = w.get(&path, teacher).await.1;
    let token = &teacher_view["order_token"];
    let child_token = &teacher_view["modules"][1]["order_token"];
    for bad in [
        json!([text, link]),
        json!([text, text, secret]),
        json!([text, link, second]),
    ] {
        request(
            &w,
            teacher,
            Method::PATCH,
            &children,
            json!({"ordered_ids":bad,"order_token":child_token}),
            422,
        )
        .await;
    }
    request(
        &w,
        teacher,
        Method::PATCH,
        &children,
        json!({"ordered_ids":[secret,link,text],"order_token":child_token}),
        200,
    )
    .await;
    request(
        &w,
        teacher,
        Method::PATCH,
        &path,
        json!({"ordered_ids":[hidden,second,first],"order_token":token}),
        200,
    )
    .await;
    let visible = w.get(&path, student).await.1;
    assert_eq!(visible["modules"].as_array().unwrap().len(), 2);
    assert_eq!(id(&visible["modules"][0]), second);
    assert_eq!(visible["modules"][0]["position"], 0);
    let items = &visible["modules"][1]["materials"];
    assert_eq!(items.as_array().unwrap().len(), 2);
    assert_eq!(items[0]["payload"]["link_url"], "https://example.org/");
    assert_eq!(items[0]["position"], 0);
    assert_eq!(id(&items[1]), text);
    for hidden in ["version", "order_token", "Hidden", "Secret", "Private"] {
        assert!(!visible.to_string().contains(hidden));
    }
    assert_eq!(
        w.get(&path, w.admin).await.1["modules"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let edit = json!({"id":text,"version":1,"payload":{"material_type":"LINK","link_url":"http://example.org/a b"}});
    request(&w, teacher, Method::PATCH, &children, edit.clone(), 200).await;
    assert_eq!(
        w.get(&path, student).await.1["modules"][1]["materials"][1]["payload"],
        json!({"material_type":"LINK","link_url":"http://example.org/a%20b"})
    );
    request(&w, teacher, Method::PATCH, &children, edit, 409).await;
    request(
        &w,
        teacher,
        Method::PATCH,
        &path,
        json!({"id":first,"version":1,"visibility":"DRAFT"}),
        200,
    )
    .await;
    assert_eq!(
        w.get(&path, student).await.1["modules"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let foreign = w.published_course(teacher).await;
    let elsewhere = format!("/api/courses/{foreign}/modules");
    let foreign_id = append(&w, teacher, &elsewhere, json!({"title":"Other"})).await;
    request(
        &w,
        teacher,
        Method::PATCH,
        &elsewhere,
        json!({"id":first,"version":2,"title":"wrong"}),
        404,
    )
    .await;
    request(&w,teacher,Method::PATCH,&elsewhere,json!({"ordered_ids":[first],"order_token":w.get(&elsewhere,teacher).await.1["order_token"]}),422).await;
    request(
        &w,
        teacher,
        Method::DELETE,
        &format!("/api/modules/{foreign_id}/materials?id={text}&version=2"),
        Value::Null,
        404,
    )
    .await;
    let delete = format!("{path}?id={first}&version=2");
    request(&w, teacher, Method::DELETE, &delete, Value::Null, 409).await;
    for (target, version) in [(secret, 0), (text, 2), (link, 1)] {
        request(
            &w,
            teacher,
            Method::DELETE,
            &format!("{children}?id={target}&version={version}"),
            Value::Null,
            204,
        )
        .await;
    }
    request(&w, teacher, Method::DELETE, &delete, Value::Null, 204).await;
}

/// Emulate metadata written only by the trusted file pipeline.
async fn asset(w: &World, course: Uuid, owner: Uuid, purpose: &str, status: &str) -> Uuid {
    let id = Uuid::now_v7();
    let insert = Statement::from_sql_and_values(
        DbBackend::MySql,
        "INSERT INTO file_assets (id,course_id,owner_user_id,purpose,status,display_name,private_object_key,size_bytes,detected_mime,sha256) VALUES (?,?,?,?,?,'Notes',?,16,'text/plain',UNHEX(SHA2('fixture',256)))",
        [
            id.into(),
            course.into(),
            owner.into(),
            purpose.to_owned().into(),
            status.to_owned().into(),
            id.to_string().into(),
        ],
    );
    w.database
        .run(move |db| Box::pin(db.execute(insert)))
        .await
        .unwrap();
    id
}

async fn verdict(w: &World, file: Uuid, status: &str) {
    let change = Statement::from_sql_and_values(
        DbBackend::MySql,
        "UPDATE file_assets SET status=? WHERE id=?",
        [status.to_owned().into(), file.into()],
    );
    w.database
        .run(move |db| Box::pin(db.execute(change)))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn only_clean_owned_course_resources_can_be_attached_and_published() {
    let (w, teacher, student, course, path) = setup().await;
    let colleague = w.student().await;
    member(&w, course, colleague, CourseRole::Instructor).await;
    let foreign = w.published_course(teacher).await.parse().unwrap();
    let module = append(&w, teacher, &path, json!({"title":"Files"})).await;
    publish(&w, teacher, &path, module).await;
    let children = format!("/api/modules/{module}/materials");
    let file_body =
        |file: Uuid| json!({"title":"Resource","payload":{"material_type":"FILE","file_id":file}});
    let asset_id = asset(&w, course, teacher, "COURSE_MATERIAL", "INITIATED").await;
    for state in ["INITIATED", "UPLOADED", "SCANNING", "REJECTED", "DELETED"] {
        verdict(&w, asset_id, state).await;
        let error = request(
            &w,
            teacher,
            Method::POST,
            &children,
            file_body(asset_id),
            409,
        )
        .await;
        assert_eq!(error["error"]["code"], "file_unavailable");
    }
    for invalid in [
        Uuid::now_v7(),
        asset(&w, course, colleague, "COURSE_MATERIAL", "CLEAN").await,
        asset(&w, foreign, teacher, "COURSE_MATERIAL", "CLEAN").await,
        asset(&w, course, teacher, "SUBMISSION", "CLEAN").await,
    ] {
        request(
            &w,
            teacher,
            Method::POST,
            &children,
            file_body(invalid),
            409,
        )
        .await;
    }
    verdict(&w, asset_id, "CLEAN").await;
    request(
        &w,
        student,
        Method::POST,
        &children,
        file_body(asset_id),
        403,
    )
    .await;
    let target = append(&w, teacher, &children, file_body(asset_id)).await;
    verdict(&w, asset_id, "SCANNING").await;
    request(
        &w,
        colleague,
        Method::PATCH,
        &children,
        json!({"id":target,"version":0,"visibility":"PUBLISHED"}),
        409,
    )
    .await;
    verdict(&w, asset_id, "CLEAN").await;
    publish(&w, colleague, &children, target).await;
    let view = w.get(&path, student).await.1;
    assert_eq!(
        view["modules"][0]["materials"][0]["payload"],
        json!({"material_type":"FILE","file_id":asset_id})
    );
    let other = asset(&w, course, teacher, "COURSE_MATERIAL", "CLEAN").await;
    request(
        &w,
        colleague,
        Method::PATCH,
        &children,
        json!({"id":target,"version":1,"payload":file_body(other)["payload"]}),
        409,
    )
    .await;
    for status in ["SCANNING", "REJECTED", "DELETED"] {
        verdict(&w, asset_id, status).await;
        assert_eq!(
            w.get(&path, student).await.1["modules"][0]["materials"],
            json!([])
        );
    }
    request(
        &w,
        teacher,
        Method::PATCH,
        &children,
        json!({"id":target,"version":1,"visibility":"DRAFT"}),
        200,
    )
    .await;
    request(
        &w,
        teacher,
        Method::DELETE,
        &format!("{children}?id={target}&version=2"),
        Value::Null,
        204,
    )
    .await;
    verdict(&w, asset_id, "CLEAN").await;
    append(&w, teacher, &children, file_body(asset_id)).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn competing_edits_reorders_and_appends_are_atomic() {
    let (w, teacher, _, course, path) = setup().await;
    let colleague = w.student().await;
    member(&w, course, colleague, CourseRole::Instructor).await;
    let a = append(&w, teacher, &path, json!({"title":"A"})).await;
    let b = append(&w, teacher, &path, json!({"title":"B"})).await;
    let c = append(&w, teacher, &path, json!({"title":"C"})).await;
    let initial = w.get(&path, teacher).await.1;
    let patch = |actor, body| w.call(Method::PATCH, &path, actor, Some(body));
    let edit =
        |actor, target, name: &str| patch(actor, json!({"id":target,"version":0,"title":name}));
    let (left, right) = tokio::join!(edit(teacher, a, "One"), edit(colleague, a, "Two"));
    let mut statuses = [left.0.as_u16(), right.0.as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 409]);
    let (left, right) = tokio::join!(edit(teacher, b, "Second"), edit(colleague, c, "Third"));
    assert_eq!((left.0.as_u16(), right.0.as_u16()), (200, 200));
    let reorder = |actor, ids: [Uuid; 3]| {
        patch(
            actor,
            json!({"order_token":initial["order_token"],"ordered_ids":ids}),
        )
    };
    let (left, right) = tokio::join!(reorder(teacher, [b, a, c]), reorder(colleague, [c, b, a]));
    let mut statuses = [left.0.as_u16(), right.0.as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 409], "{left:?}, {right:?}");
    let current = w.get(&path, teacher).await.1;
    let winner = if left.0 == 200 { left.1 } else { right.1 };
    assert_eq!(current["order_token"], winner["order_token"]);
    for (i, row) in current["modules"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["id"], winner["ordered_ids"][i]);
        assert_eq!(row["position"], i);
        assert_eq!(row["version"], 1);
    }
    let request = json!({"order_token":current["order_token"],"ordered_ids":[a,b,c]});
    let (reordered, added) = tokio::join!(
        patch(teacher, request),
        append(&w, colleague, &path, json!({"title":"D"}))
    );
    assert!(matches!(reordered.0.as_u16(), 200 | 409));
    let after = w.get(&path, teacher).await.1;
    assert_eq!(id(&after["modules"][3]), added);
    assert_eq!(after["modules"].as_array().unwrap().len(), 4);
    let expected = if reordered.0 == 200 {
        json!([a, b, c])
    } else {
        winner["ordered_ids"].clone()
    };
    for i in 0..3 {
        assert_eq!(after["modules"][i]["id"], expected[i]);
    }
}

#[tokio::test]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn stale_authority_is_rechecked_after_guard_resolution() {
    use super::super::{
        dto::Create,
        service::{Change, ContentService, DefaultContentService, Scope},
    };
    use crate::features::courses::CourseStatus;
    let (w, teacher, _, course, path) = setup().await;
    let actor = w.student().await;
    member(&w, course, actor, CourseRole::Instructor).await;
    let service = DefaultContentService(w.database.clone());
    let attempt = |actor| {
        service.apply(
            Scope {
                actor,
                course,
                module: None,
            },
            Change::Create(Create {
                title: "Blocked".into(),
                payload: None,
            }),
        )
    };
    w.database
        .run(move |db| {
            Box::pin(store::change_member_role(
                db,
                course,
                actor,
                CourseRole::Student,
            ))
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(attempt(actor).await.err().unwrap().status(), 403);
    w.database
        .run(move |db| Box::pin(store::remove_member(db, course, actor)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(attempt(actor).await.err().unwrap().status(), 404);
    w.database
        .run(move |db| Box::pin(store::change_status(db, course, CourseStatus::Archived)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        attempt(teacher).await.err().unwrap().code(),
        "course_archived"
    );
    assert_eq!(w.get(&path, teacher).await.1["modules"], json!([]));
}

#[tokio::test]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn sparse_reorder_is_invisible_before_commit_and_fully_reversible() {
    use super::super::{dto::Order, ordering, service::Scope};
    use sea_orm::TransactionTrait;

    let (w, teacher, _, course, path) = setup().await;
    let a = append(&w, teacher, &path, json!({"title":"First"})).await;
    let b = append(&w, teacher, &path, json!({"title":"Last"})).await;
    let sparse = Statement::from_sql_and_values(
        DbBackend::MySql,
        "UPDATE course_modules SET position=4294967295 WHERE id=?",
        [b.into()],
    );
    w.database
        .run(move |db| Box::pin(db.execute(sparse)))
        .await
        .unwrap();
    let before = w.get(&path, teacher).await.1;
    let tx = w.database.run(|db| Box::pin(db.begin())).await.unwrap();
    let order = Order {
        ordered_ids: vec![b, a],
        order_token: before["order_token"].as_str().unwrap().into(),
    };
    let scope = Scope {
        actor: teacher,
        course,
        module: None,
    };
    ordering::reorder(&tx, scope, order).await.unwrap();
    assert_eq!(w.get(&path, teacher).await.1, before);
    tx.rollback().await.unwrap();
    assert_eq!(w.get(&path, teacher).await.1, before);
}

#[tokio::test]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn concurrent_file_revocation_never_leaves_a_visible_resource() {
    let (w, teacher, student, course, path) = setup().await;
    let module = append(&w, teacher, &path, json!({"title":"Files"})).await;
    publish(&w, teacher, &path, module).await;
    let children = format!("/api/modules/{module}/materials");
    let file = asset(&w, course, teacher, "COURSE_MATERIAL", "CLEAN").await;
    let body = json!({"title":"Attachment","payload":{"material_type":"FILE","file_id":file}});
    let target = append(&w, teacher, &children, body.clone()).await;
    let publish = json!({"id":target,"version":0,"visibility":"PUBLISHED"});
    let (result, ()) = tokio::join!(
        w.call(Method::PATCH, &children, teacher, Some(publish)),
        verdict(&w, file, "REJECTED")
    );
    assert!(matches!(result.0.as_u16(), 200 | 409));
    assert_eq!(
        w.get(&path, student).await.1["modules"][0]["materials"],
        json!([])
    );
    let expired = Statement::from_sql_and_values(
        DbBackend::MySql,
        "UPDATE file_assets SET status='CLEAN', expires_at='2000-01-01' WHERE id=?",
        [file.into()],
    );
    w.database
        .run(move |db| Box::pin(db.execute(expired)))
        .await
        .unwrap();
    request(&w, teacher, Method::POST, &children, body, 409).await;
    assert_eq!(
        w.get(&path, student).await.1["modules"][0]["materials"],
        json!([])
    );
}
