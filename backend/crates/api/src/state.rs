//! Dependencies shared with HTTP feature handlers.
//!
//! State contains service contracts rather than concrete adapters so feature routers
//! can be tested without external processes. Every dependency is constructed once at
//! startup; cloning the state only clones cheap handles (`Arc`s and pooled clients),
//! so no request ever builds its own connection or pool.
//!
//! # Adding a dependency
//!
//! 1. Add a field to [`AppState`] and to [`AppStateParts`].
//! 2. Construct it once in `main.rs` and pass it through [`AppState::from_parts`].
//! 3. Extract it in handlers with `State<AppState>`, or with `State<T>` when a
//!    [`FromRef`] implementation exists for `T`.

use std::sync::Arc;

use axum::extract::FromRef;
use opensearch::OpenSearch;

use crate::{
    config::Settings,
    features::{
        auth::{
            access_token::AccessTokenService, oidc::OidcService, recovery::RecoveryService,
            refresh_store::RefreshSessionStore, service::AuthService, step_up::StepUpService,
        },
        content::service::ContentService,
        courses::{cache::CourseCache, service::CourseService},
        health::HealthService,
        users::service::UserService,
    },
    infrastructure::{DatabaseClient, RedisClient},
    metrics::Metrics,
    middleware::rate_limit::RateLimiter,
};

#[derive(Clone)]
/// Cloneable application state injected into Axum handlers.
pub struct AppState {
    /// Validated application configuration, shared without copying.
    pub config: Arc<Settings>,
    /// Shared, bounded access to the application's MySQL pool.
    pub database: DatabaseClient,
    /// Shared, bounded access to the application's Redis connection.
    #[allow(dead_code)] // Consumed by upcoming features; initialized once here.
    pub redis: RedisClient,
    /// Shared OpenSearch client (lazy; nothing connects until first use).
    #[allow(dead_code)] // Consumed by upcoming search features; initialized once here.
    pub opensearch: OpenSearch,
    /// Health service used by liveness and readiness handlers.
    pub(crate) health: Arc<dyn HealthService>,
    /// Refresh-session store; the auth service holds its own handle, and this
    /// one is kept for features that revoke sessions directly (AUTH-12).
    #[allow(dead_code)]
    pub(crate) refresh_sessions: Arc<dyn RefreshSessionStore>,
    /// Stateless access-token signer and verifier; needs no datastore.
    pub(crate) access_tokens: Arc<AccessTokenService>,
    /// Authentication use cases (signup, login, refresh, logout).
    pub(crate) auth: Arc<dyn AuthService>,
    /// Email verification and password recovery use cases.
    pub(crate) recovery: Arc<dyn RecoveryService>,
    /// OpenID Connect sign-in use cases.
    pub(crate) oidc: Arc<dyn OidcService>,
    /// Password reauthentication for sensitive operations.
    pub(crate) step_up: Arc<dyn StepUpService>,
    /// User use cases (current profile).
    pub(crate) users: Arc<dyn UserService>,
    /// Course use cases, also used by the course guard.
    pub(crate) courses: Arc<dyn CourseService>,
    /// Module and material use cases.
    pub(crate) content: Arc<dyn ContentService>,
    /// Fail-open Redis cache for course catalogue reads. The course service holds
    /// its own handle for invalidation.
    #[allow(dead_code)] // Read by the upcoming course search feature.
    pub(crate) course_cache: Arc<CourseCache>,
    /// Prometheus recorder shared by the request middleware and the metrics listener.
    pub(crate) metrics: Metrics,
    /// Distributed rate limiter shared by the global layer and auth routes.
    pub(crate) rate_limiter: RateLimiter,
}

/// Named inputs for [`AppState::from_parts`].
///
/// A struct keeps construction call sites stable when new dependencies are added.
pub(crate) struct AppStateParts {
    /// Validated application configuration.
    pub config: Arc<Settings>,
    /// Shared MySQL client.
    pub database: DatabaseClient,
    /// Shared Redis client.
    pub redis: RedisClient,
    /// Shared OpenSearch client.
    pub opensearch: OpenSearch,
    /// Health service implementation.
    pub(crate) health: Arc<dyn HealthService>,
    /// Refresh-session store implementation.
    pub(crate) refresh_sessions: Arc<dyn RefreshSessionStore>,
    /// Access-token service.
    pub(crate) access_tokens: Arc<AccessTokenService>,
    /// Authentication service implementation.
    pub(crate) auth: Arc<dyn AuthService>,
    /// Recovery service implementation.
    pub(crate) recovery: Arc<dyn RecoveryService>,
    /// OpenID Connect service implementation.
    pub(crate) oidc: Arc<dyn OidcService>,
    /// Step-up service implementation.
    pub(crate) step_up: Arc<dyn StepUpService>,
    /// User service implementation.
    pub(crate) users: Arc<dyn UserService>,
    /// Course service implementation.
    pub(crate) courses: Arc<dyn CourseService>,
    /// Module and material use cases.
    pub(crate) content: Arc<dyn ContentService>,
    /// Course catalogue cache.
    pub(crate) course_cache: Arc<CourseCache>,
    /// Prometheus metrics recorder.
    pub(crate) metrics: Metrics,
    /// Rate limiter.
    pub(crate) rate_limiter: RateLimiter,
}

impl AppState {
    /// Creates application state from already-constructed dependencies.
    pub(crate) fn from_parts(parts: AppStateParts) -> Self {
        Self {
            config: parts.config,
            database: parts.database,
            redis: parts.redis,
            opensearch: parts.opensearch,
            health: parts.health,
            refresh_sessions: parts.refresh_sessions,
            access_tokens: parts.access_tokens,
            auth: parts.auth,
            recovery: parts.recovery,
            oidc: parts.oidc,
            step_up: parts.step_up,
            users: parts.users,
            courses: parts.courses,
            content: parts.content,
            course_cache: parts.course_cache,
            metrics: parts.metrics,
            rate_limiter: parts.rate_limiter,
        }
    }
}

impl FromRef<AppState> for DatabaseClient {
    fn from_ref(state: &AppState) -> Self {
        state.database.clone()
    }
}

impl FromRef<AppState> for RedisClient {
    fn from_ref(state: &AppState) -> Self {
        state.redis.clone()
    }
}

impl FromRef<AppState> for Arc<Settings> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.config)
    }
}

impl FromRef<AppState> for Arc<dyn UserService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.users)
    }
}

impl FromRef<AppState> for Arc<dyn CourseService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.courses)
    }
}

impl FromRef<AppState> for Arc<AccessTokenService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.access_tokens)
    }
}

/// Test helpers for building [`AppState`] without live datastores.
#[cfg(test)]
pub(crate) mod test_support {
    use std::{sync::Arc, time::Duration};

    use opensearch::{
        OpenSearch,
        http::transport::{SingleNodeConnectionPool, TransportBuilder},
    };

    use super::{AppState, AppStateParts};
    use crate::{
        config::{
            AuthSettings, CourseCacheSettings, DatabaseSettings, DatabaseTlsMode,
            RateLimitSettings, RedisSettings, RedisTlsMode, Settings,
        },
        features::{
            auth::{
                access_token::AccessTokenService,
                email_token::RedisEmailTokenStore,
                identity::MySqlIdentityStore,
                oidc::{DefaultOidcService, OidcHttp, RedisTransactionStore},
                password::PasswordHashing,
                recovery::DefaultRecoveryService,
                refresh_store::RedisRefreshSessionStore,
                service::DefaultAuthService,
                step_up::{DefaultStepUpService, RedisStepUpStore},
            },
            courses::{
                cache::CourseCache, join_code::JoinCodeCipher, service::DefaultCourseService,
            },
            health::{DependencyState, DependencyStatuses, HealthService, ReadinessReport},
            mail::outbox::RedisMailOutbox,
            users::service::DefaultUserService,
        },
        infrastructure::{DatabaseClient, RedisClient},
        metrics::Metrics,
        middleware::rate_limit::RateLimiter,
    };

    /// Builds state backed by lazy clients that never connect, using `health` as the
    /// readiness service so tests control dependency status.
    pub(crate) async fn lazy_state(health: Arc<dyn HealthService>) -> AppState {
        let database = DatabaseClient::initialize(&DatabaseSettings {
            url: "mysql://test:test@localhost/test".to_owned(),
            min_connections: 0,
            max_connections: 1,
            connect_timeout: Duration::from_secs(1),
            acquire_timeout: Duration::from_secs(1),
            query_timeout: Duration::from_secs(1),
            tls_mode: DatabaseTlsMode::Disabled,
            tls_ca_path: None,
        })
        .await
        .expect("lazy test database should initialize");
        let redis = RedisClient::initialize(&RedisSettings {
            url: "redis://localhost:6379".to_owned(),
            connect_timeout: Duration::from_secs(1),
            command_timeout: Duration::from_secs(1),
            tls_mode: RedisTlsMode::Disabled,
            tls_ca_path: None,
        })
        .await
        .expect("lazy test redis client should initialize");
        let opensearch = OpenSearch::new(
            TransportBuilder::new(SingleNodeConnectionPool::new(
                "http://localhost:9200"
                    .parse()
                    .expect("fixed test URL is valid"),
            ))
            .build()
            .expect("lazy test opensearch client should build"),
        );
        let refresh_sessions = Arc::new(RedisRefreshSessionStore::new(
            redis.clone(),
            AuthSettings {
                refresh_token_ttl: Duration::from_secs(60),
                refresh_family_max_lifetime: Duration::from_secs(120),
                refresh_cookie_secure: true,
            },
        ));
        let course_cache = Arc::new(CourseCache::new(
            redis.clone(),
            CourseCacheSettings::default(),
        ));
        let settings = Settings::for_tests();
        let access_tokens = Arc::new(AccessTokenService::new(&settings.jwt));
        let identities = Arc::new(MySqlIdentityStore::new(database.clone()));
        let outbox = Arc::new(RedisMailOutbox::new(redis.clone()));
        let auth = Arc::new(DefaultAuthService::new(
            identities.clone(),
            PasswordHashing::new(),
            refresh_sessions.clone(),
            access_tokens.clone(),
            outbox.clone(),
        ));
        let recovery = Arc::new(DefaultRecoveryService::new(
            identities.clone(),
            Arc::new(RedisEmailTokenStore::new(
                redis.clone(),
                settings.email_tokens,
            )),
            outbox,
            PasswordHashing::new(),
            refresh_sessions.clone(),
        ));
        let step_ups = Arc::new(RedisStepUpStore::new(redis.clone()));
        let oidc = Arc::new(DefaultOidcService::new(
            &settings.oauth,
            OidcHttp::new(true),
            Arc::new(RedisTransactionStore::new(redis.clone())),
            identities.clone(),
            refresh_sessions.clone(),
            step_ups.clone(),
        ));
        let step_up = Arc::new(DefaultStepUpService::new(
            identities.clone(),
            PasswordHashing::new(),
            step_ups.clone(),
        ));
        let users = Arc::new(DefaultUserService::new(
            identities,
            step_ups,
            refresh_sessions.clone(),
        ));
        let courses = Arc::new(DefaultCourseService::new(
            database.clone(),
            course_cache.clone(),
            JoinCodeCipher::new(&settings.join_codes),
        ));
        let metrics = Metrics::new().expect("fixed metric buckets are valid");
        // Effectively unlimited so unrelated router tests are never throttled.
        let rate_limiter = RateLimiter::new(
            redis.clone(),
            metrics.clone(),
            &RateLimitSettings {
                enabled: false,
                ..settings.rate_limit.clone()
            },
        );
        AppState::from_parts(AppStateParts {
            config: Arc::new(settings),
            content: Arc::new(crate::features::content::service::DefaultContentService(
                database.clone(),
            )),
            database,
            redis,
            opensearch,
            health,
            refresh_sessions,
            access_tokens,
            auth,
            recovery,
            oidc,
            step_up,
            users,
            courses,
            course_cache,
            metrics,
            rate_limiter,
        })
    }

    /// [`lazy_state`] with a readiness service that always reports every
    /// dependency up. Feature tests replace individual services on the result
    /// (for example `state.auth = Arc::new(stub)`).
    pub(crate) async fn default_state() -> AppState {
        lazy_state(Arc::new(AlwaysUp)).await
    }

    /// Readiness stub reporting every dependency as up.
    struct AlwaysUp;

    #[async_trait::async_trait]
    impl HealthService for AlwaysUp {
        async fn check(&self, _database: &DatabaseClient) -> ReadinessReport {
            ReadinessReport {
                dependencies: DependencyStatuses::all(DependencyState::Up),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use axum::{
        Router,
        body::Body,
        extract::State,
        http::{Request, StatusCode},
        routing::get,
    };
    use tower::ServiceExt;

    use super::*;
    use crate::features::health::{DependencyState, DependencyStatuses, ReadinessReport};

    struct StubHealth;

    #[async_trait]
    impl HealthService for StubHealth {
        async fn check(&self, _database: &DatabaseClient) -> ReadinessReport {
            ReadinessReport {
                dependencies: DependencyStatuses::all(DependencyState::Up),
            }
        }
    }

    fn assert_shareable<T: Clone + Send + Sync + 'static>() {}

    #[test]
    fn state_is_cloneable_and_thread_safe() {
        assert_shareable::<AppState>();
    }

    #[tokio::test]
    async fn sub_state_is_extracted_from_app_state() {
        async fn handler(State(settings): State<Arc<Settings>>) -> String {
            settings.service_name.clone()
        }

        let state = test_support::lazy_state(Arc::new(StubHealth)).await;
        let expected = state.config.service_name.clone();
        let response = Router::new()
            .route("/", get(handler))
            .with_state(state)
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(bytes, expected.as_bytes());
    }
}
