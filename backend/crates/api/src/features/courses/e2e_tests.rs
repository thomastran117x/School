//! End-to-end course workflow tests (ENROL-TEST-01).
//!
//! They send HTTP requests through the whole application router, backed by the
//! real MySQL schema and the real Redis rate limiter. Callers are injected
//! deterministically: each test creates its own accounts and signs access tokens
//! for them directly, so no test depends on sign-in, mail or another test's rows.
//!
//! Run by `scripts/integration-test.sh`, which provides `DATABASE_URL` and
//! `REDIS_URL`.

use std::{env, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use sea_orm::{
    ActiveEnum, ColumnTrait, EntityTrait, QueryFilter,
    prelude::{Expr, Uuid},
};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{
    cache::CourseCache, join_code::JoinCodeCipher, models::now_utc, service::DefaultCourseService,
};
use crate::{
    app,
    config::{
        BucketSettings, CourseCacheSettings, DatabaseSettings, DatabaseTlsMode, JoinCodeSettings,
        RateLimitSettings, RedisSettings, RedisTlsMode,
    },
    features::{
        auth::{
            identity::{
                EmailAddress, IdentityStore, InstructorOutcome, MySqlIdentityStore,
                NewStudentAccount, PasswordHash, Role, SignupOutcome, entities::user,
            },
            service::tests::FakeSessions,
            step_up::tests::FakeStepUps,
        },
        users::service::DefaultUserService,
    },
    infrastructure::{DatabaseClient, RedisClient},
    metrics::Metrics,
    middleware::rate_limit::RateLimiter,
    state::{AppState, test_support},
};

const HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNo";

/// The application on real datastores, plus direct access for fixtures.
pub(crate) struct World {
    state: AppState,
    identities: MySqlIdentityStore,
    pub(crate) database: DatabaseClient,
    pub(crate) admin: Uuid,
}

impl World {
    /// Builds the application with `join_burst` join attempts per user.
    pub(crate) async fn new(join_burst: u32) -> Self {
        let database = DatabaseClient::initialize(&DatabaseSettings {
            url: env::var("DATABASE_URL").expect("integration DATABASE_URL should be set"),
            min_connections: 0,
            max_connections: 16,
            connect_timeout: Duration::from_secs(2),
            acquire_timeout: Duration::from_secs(5),
            query_timeout: Duration::from_secs(15),
            tls_mode: DatabaseTlsMode::Disabled,
            tls_ca_path: None,
        })
        .await
        .expect("integration database client should initialize");
        let redis = RedisClient::initialize(&RedisSettings {
            url: env::var("REDIS_URL").expect("integration REDIS_URL should be set"),
            connect_timeout: Duration::from_secs(2),
            command_timeout: Duration::from_secs(2),
            tls_mode: RedisTlsMode::Disabled,
            tls_ca_path: None,
        })
        .await
        .expect("integration redis client should initialize");
        let identities = MySqlIdentityStore::new(database.clone());

        let mut state = test_support::default_state().await;
        state.users = Arc::new(DefaultUserService::new(
            Arc::new(identities.clone()),
            Arc::new(FakeStepUps::default()),
            Arc::new(FakeSessions::default()),
        ));
        state.content = Arc::new(crate::features::content::service::DefaultContentService(
            database.clone(),
        ));
        state.courses = Arc::new(DefaultCourseService::new(
            database.clone(),
            Arc::new(CourseCache::new(
                redis.clone(),
                CourseCacheSettings::default(),
            )),
            JoinCodeCipher::new(&JoinCodeSettings::from_key([9; 32])),
        ));
        state.rate_limiter = RateLimiter::new(
            redis,
            Metrics::new().expect("fixed metric buckets are valid"),
            &RateLimitSettings {
                // Requests without a peer address share one bucket across tests.
                general_ip: BucketSettings {
                    capacity: 100_000,
                    refill_per_minute: 100_000,
                },
                course_join: BucketSettings {
                    capacity: join_burst,
                    refill_per_minute: 1,
                },
                ..RateLimitSettings::default()
            },
        );

        let mut world = Self {
            state,
            identities,
            database,
            admin: Uuid::nil(),
        };
        world.admin = world.student().await;
        let admin = world.admin;
        world
            .database
            .run(move |db| {
                Box::pin(
                    user::Entity::update_many()
                        .col_expr(user::Column::Role, Expr::value(Role::Admin.into_value()))
                        .filter(user::Column::Id.eq(admin))
                        .exec(db),
                )
            })
            .await
            .expect("the administrator should be provisioned");
        world
    }

    /// Creates a verified account, which is globally a `STUDENT`.
    pub(crate) async fn student(&self) -> Uuid {
        let email = format!("e2e-{}@example.com", Uuid::now_v7().simple());
        let email = EmailAddress::parse(&email).expect("generated email is valid");
        let outcome = self
            .identities
            .create_local_student(
                NewStudentAccount::new(&email, "Sam Student".to_owned()),
                PasswordHash::new(HASH.to_owned()).expect("fixture hash is valid"),
            )
            .await
            .expect("signup should succeed");
        let SignupOutcome::Created(id) = outcome else {
            panic!("expected a new account");
        };
        assert!(self.identities.mark_email_verified(id).await.unwrap());
        id
    }

    /// Creates a verified account with the global instructor role.
    pub(crate) async fn instructor(&self) -> Uuid {
        let id = self.student().await;
        let outcome = self.identities.set_instructor(self.admin, id, true).await;
        assert_eq!(outcome, Ok(InstructorOutcome::Changed));
        id
    }

    /// Sends one request as `user` and returns the status and JSON body.
    pub(crate) async fn call(
        &self,
        method: Method,
        path: &str,
        user: Uuid,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        send(
            &app::router(self.state.clone()),
            &self.token(user),
            method,
            path,
            body,
        )
        .await
    }

    /// An access token for `user`. It always claims `STUDENT`, which shows that
    /// course routes use the stored role.
    fn token(&self, user: Uuid) -> String {
        self.state
            .access_tokens
            .issue(user, Role::Student)
            .expect("the test key signs")
            .token
    }

    pub(crate) async fn get(&self, path: &str, user: Uuid) -> (StatusCode, Value) {
        self.call(Method::GET, path, user, None).await
    }

    pub(crate) async fn post(&self, path: &str, user: Uuid, body: Value) -> (StatusCode, Value) {
        self.call(Method::POST, path, user, Some(body)).await
    }

    async fn join(&self, user: Uuid, code: &str) -> (StatusCode, Value) {
        self.post("/api/courses/join", user, json!({"code": code}))
            .await
    }

    /// Creates a course through the API and publishes it.
    pub(crate) async fn published_course(&self, owner: Uuid) -> String {
        let (status, body) = self
            .post("/api/courses", owner, json!({"title": "Algorithms"}))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["id"]
            .as_str()
            .expect("the course has an id")
            .to_owned();
        self.act(&id, "publish", owner).await;
        id
    }

    /// Runs a lifecycle action that must succeed.
    async fn act(&self, course: &str, action: &str, user: Uuid) -> Value {
        let path = format!("/api/courses/{course}/{action}");
        let (status, body) = self.call(Method::POST, &path, user, None).await;
        assert_eq!(status, StatusCode::OK, "{action}: {body}");
        body
    }

    /// Creates or replaces the join code and returns it.
    async fn new_code(&self, course: &str, user: Uuid, body: Value) -> String {
        let path = format!("/api/courses/{course}/join-code");
        let (status, body) = self.post(&path, user, body).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["join_code"]["code"]
            .as_str()
            .expect("a new code is shown")
            .to_owned()
    }

    /// The member ids of a course, as listed to `user`.
    async fn roster(&self, course: &str, user: Uuid) -> Vec<String> {
        let path = format!("/api/courses/{course}/members?limit=100");
        let (status, body) = self.get(&path, user).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        ids(&body, "user_id")
    }
}

/// Collects one field of every listed item.
fn ids(body: &Value, field: &str) -> Vec<String> {
    body["items"]
        .as_array()
        .expect("listings have items")
        .iter()
        .map(|item| item[field].as_str().unwrap_or_default().to_owned())
        .collect()
}

async fn send(
    app: &Router,
    token: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    };
    let response = app.clone().oneshot(request.unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn code_of(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn a_course_goes_from_draft_to_enrolled_student_and_back() {
    let w = World::new(100).await;
    let teacher = w.instructor().await;
    let student = w.student().await;

    let draft = json!({"title": "Databases", "code": "CSC343", "description": "Joins."});
    let (status, created) = w.post("/api/courses", teacher, draft).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["status"], "DRAFT");
    let id = created["id"].as_str().unwrap().to_owned();
    let path = format!("/api/courses/{id}");

    // A draft has no code to hand out, and nobody else can see it.
    let (status, body) = w
        .post(&format!("{path}/join-code"), teacher, json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code_of(&body), "course_not_published");
    assert_eq!(w.get(&path, student).await.0, StatusCode::NOT_FOUND);

    assert_eq!(w.act(&id, "publish", teacher).await["status"], "PUBLISHED");
    let code = w.new_code(&id, teacher, json!({})).await;
    // Publishing alone does not open the course to nonmembers.
    assert_eq!(w.get(&path, student).await.0, StatusCode::NOT_FOUND);

    let (status, joined) = w.join(student, &code.to_lowercase()).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(joined["course_id"], id);
    assert_eq!(joined["role"], "STUDENT");

    let (_, mine) = w.get("/api/courses/mine", student).await;
    assert_eq!(ids(&mine, "id"), [id.as_str()]);
    let (status, detail) = w.get(&path, student).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["description"], "Joins.");
    assert_eq!(detail["can_manage"], false);
    assert_eq!(
        w.roster(&id, student).await,
        [teacher.to_string(), student.to_string()]
    );

    let leave = format!("{path}/leave");
    let (status, _) = w.call(Method::POST, &leave, student, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(w.get(&path, student).await.0, StatusCode::NOT_FOUND);
    let (_, mine) = w.get("/api/courses/mine", student).await;
    assert!(ids(&mine, "id").is_empty());
    assert_eq!(w.roster(&id, teacher).await, [teacher.to_string()]);

    let (status, body) = w.call(Method::POST, &leave, teacher, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code_of(&body), "owner_must_remain");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn students_and_nonmembers_cannot_read_or_change_what_is_not_theirs() {
    let w = World::new(100).await;
    let teacher = w.instructor().await;
    let other_teacher = w.instructor().await;
    let student = w.student().await;
    let id = w.published_course(teacher).await;
    let code = w.new_code(&id, teacher, json!({})).await;
    assert_eq!(w.join(student, &code).await.0, StatusCode::CREATED);

    let (status, _) = w
        .post("/api/courses", student, json!({"title": "Mine"}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "students create no courses");

    let path = format!("/api/courses/{id}");
    let edit = json!({"version": 1, "title": "Taken over"});
    for (user, expected) in [
        (student, StatusCode::FORBIDDEN),
        (other_teacher, StatusCode::NOT_FOUND),
    ] {
        for (method, suffix, body) in [
            (Method::PATCH, "", Some(edit.clone())),
            (Method::POST, "/publish", None),
            (Method::POST, "/archive", None),
            (Method::GET, "/join-code", None),
            (Method::POST, "/join-code", Some(json!({}))),
            (Method::DELETE, "/join-code", None),
        ] {
            let target = format!("{path}{suffix}");
            let (status, _) = w.call(method.clone(), &target, user, body).await;
            assert_eq!(status, expected, "{method} {suffix}");
        }
    }
    for suffix in ["", "/members"] {
        let (status, body) = w.get(&format!("{path}{suffix}"), other_teacher).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(code_of(&body), "not_found");
    }
    // Only the teacher sees addresses.
    let members = format!("{path}/members");
    let (_, seen) = w.get(&members, student).await;
    assert!(!seen.to_string().contains("@example.com"));
    let (_, seen) = w.get(&members, teacher).await;
    assert!(seen.to_string().contains("@example.com"));

    let (_, course) = w.get(&path, teacher).await;
    assert_eq!(course["title"], "Algorithms");
    assert_eq!(course["status"], "PUBLISHED");
    assert_eq!(w.join(other_teacher, &code).await.0, StatusCode::CREATED);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn concurrent_and_repeated_joins_create_one_membership() {
    let w = World::new(100).await;
    let teacher = w.instructor().await;
    let student = w.student().await;
    let id = w.published_course(teacher).await;
    let code = w.new_code(&id, teacher, json!({})).await;

    let app = app::router(w.state.clone());
    let token = w.token(student);
    let attempts: Vec<_> = (0..16)
        .map(|_| {
            let (app, token, code) = (app.clone(), token.clone(), code.clone());
            tokio::spawn(async move {
                let body = Some(json!({"code": code}));
                send(&app, &token, Method::POST, "/api/courses/join", body).await
            })
        })
        .collect();
    let mut created = 0;
    for attempt in attempts {
        let (status, body) = attempt.await.expect("task should not panic");
        match status {
            StatusCode::CREATED => created += 1,
            StatusCode::OK => assert_eq!(body["already_member"], true),
            other => panic!("unexpected status {other}: {body}"),
        }
    }
    assert_eq!(created, 1);
    assert_eq!(
        w.roster(&id, teacher).await,
        [teacher.to_string(), student.to_string()]
    );

    // The teacher's own code never demotes them.
    let (status, body) = w.join(teacher, &code).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["role"], "INSTRUCTOR");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn unusable_codes_all_get_the_same_refusal() {
    let w = World::new(100).await;
    let teacher = w.instructor().await;
    let student = w.student().await;
    let id = w.published_course(teacher).await;
    let refused = |outcome: (StatusCode, Value), reason: &str| {
        assert_eq!(outcome.0, StatusCode::NOT_FOUND, "{reason}");
        assert_eq!(code_of(&outcome.1), "invalid_join_code", "{reason}");
    };

    let replaced = w.new_code(&id, teacher, json!({})).await;
    let disabled = w.new_code(&id, teacher, json!({})).await;
    refused(w.join(student, &replaced).await, "replaced");
    let path = format!("/api/courses/{id}/join-code");
    let (status, _) = w.call(Method::DELETE, &path, teacher, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    refused(w.join(student, &disabled).await, "disabled");
    refused(w.join(student, "0000-0000-0000").await, "unknown");

    let expiry = now_utc().and_utc().timestamp_millis() + 1_000;
    let expires_at = sea_orm::prelude::ChronoDateTimeUtc::from_timestamp_millis(expiry)
        .unwrap()
        .to_rfc3339();
    let expiring = w
        .new_code(&id, teacher, json!({"expires_at": expires_at}))
        .await;
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    refused(w.join(student, &expiring).await, "expired");
    let (_, body) = w.get(&path, teacher).await;
    assert_eq!(body["join_code"]["state"], "expired");

    let live = w.new_code(&id, teacher, json!({"expires_at": null})).await;
    w.act(&id, "archive", teacher).await;
    refused(w.join(student, &live).await, "archived");
    w.act(&id, "publish", teacher).await;
    refused(w.join(student, &live).await, "restored");

    let fresh = w.new_code(&id, teacher, json!({})).await;
    assert_eq!(w.join(student, &fresh).await.0, StatusCode::CREATED);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn archiving_keeps_members_and_freezes_the_course() {
    let w = World::new(100).await;
    let teacher = w.instructor().await;
    let student = w.student().await;
    let id = w.published_course(teacher).await;
    let code = w.new_code(&id, teacher, json!({})).await;
    w.join(student, &code).await;

    let archived = w.act(&id, "archive", teacher).await;
    let path = format!("/api/courses/{id}");
    let (status, _) = w.get(&path, student).await;
    assert_eq!(status, StatusCode::OK, "members keep their history");
    let (_, mine) = w.get("/api/courses/mine?status=ARCHIVED", student).await;
    assert_eq!(ids(&mine, "id"), [id.as_str()]);
    assert_eq!(w.roster(&id, student).await.len(), 2);

    let edit = json!({"version": archived["version"], "title": "Rewritten"});
    for (method, suffix, user, body) in [
        (Method::PATCH, "", teacher, Some(edit)),
        (Method::POST, "/join-code", teacher, Some(json!({}))),
        (Method::POST, "/leave", student, None),
    ] {
        let (status, body) = w.call(method, &format!("{path}{suffix}"), user, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{suffix}");
        assert_eq!(code_of(&body), "course_archived");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn guessing_codes_is_throttled_per_user() {
    let burst = 5;
    let w = World::new(burst).await;
    let teacher = w.instructor().await;
    let (guesser, classmate) = (w.student().await, w.student().await);
    let id = w.published_course(teacher).await;
    let code = w.new_code(&id, teacher, json!({})).await;

    for _ in 0..burst {
        let (status, _) = w.join(guesser, "0000-0000-0000").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    // Even the right code is refused now, so guessing gains nothing.
    let (status, body) = w.join(guesser, &code).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code_of(&body), "rate_limited");
    assert_eq!(w.join(classmate, &code).await.0, StatusCode::CREATED);
    assert_eq!(
        w.roster(&id, teacher).await,
        [teacher.to_string(), classmate.to_string()]
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the integration-test MySQL and Redis services"]
async fn course_roles_are_independent_of_each_other_and_of_the_global_role() {
    let w = World::new(100).await;
    let (first, second) = (w.instructor().await, w.instructor().await);
    let taught = w.published_course(first).await;
    let taken = w.published_course(second).await;
    let code = w.new_code(&taken, second, json!({})).await;
    assert_eq!(w.join(first, &code).await.0, StatusCode::CREATED);

    let (_, mine) = w.get("/api/courses/mine?role=STUDENT", first).await;
    assert_eq!(ids(&mine, "id"), [taken.as_str()]);
    let (_, mine) = w.get("/api/courses/mine?role=INSTRUCTOR", first).await;
    assert_eq!(ids(&mine, "id"), [taught.as_str()]);
    let edit = json!({"version": 1, "title": "Renamed"});
    for (course, expected) in [(&taught, StatusCode::OK), (&taken, StatusCode::FORBIDDEN)] {
        let path = format!("/api/courses/{course}");
        let (status, _) = w
            .call(Method::PATCH, &path, first, Some(edit.clone()))
            .await;
        assert_eq!(status, expected);
    }

    // Losing the global role stops new courses, not the ones already taught.
    let revoke = format!("/api/admin/users/{first}/instructor");
    let (status, _) = w.call(Method::DELETE, &revoke, w.admin, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = w.post("/api/courses", first, json!({"title": "New"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    w.act(&taught, "archive", first).await;

    // An administrator may manage the course without becoming a member.
    let path = format!("/api/courses/{taken}");
    let (status, body) = w.get(&path, w.admin).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["role"].is_null());
    let (_, mine) = w.get("/api/courses/mine", w.admin).await;
    assert!(ids(&mine, "id").is_empty());
}
