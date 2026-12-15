//! Backend API executable.
//!
//! This crate wires configuration, shared infrastructure, feature services, HTTP
//! routing, telemetry, and graceful shutdown into one Axum server process.
//!
//! `backend-api` serves HTTP. `backend-api worker` runs the mail delivery worker
//! from the same image instead.
#![warn(missing_docs)]
#![warn(rustdoc::broken_intra_doc_links)]

mod app;
mod config;
mod error;
mod extract;
mod features;
mod infrastructure;
mod metrics;
mod middleware;
mod shutdown;
mod state;
mod telemetry;

use std::sync::Arc;

use anyhow::Context;
use features::{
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
    courses::{cache::CourseCache, join_code::JoinCodeCipher, service::DefaultCourseService},
    health::DatastoreHealthService,
    mail::{
        outbox::RedisMailOutbox,
        queue::RedisMailQueue,
        sender::SmtpMailSender,
        templates::Templates,
        worker::{MailWorker, WorkerConfig},
    },
    users::service::DefaultUserService,
};
use infrastructure::Datastores;
use state::{AppState, AppStateParts};

#[tokio::main]
/// Loads the configuration and runs the requested process until a shutdown signal.
async fn main() -> anyhow::Result<()> {
    let settings = config::Settings::from_env().context("failed to load configuration")?;
    telemetry::init(&settings).context("failed to initialize tracing")?;

    match std::env::args().nth(1).as_deref() {
        None => serve(settings).await,
        Some("worker") => run_mail_worker(settings).await,
        Some(_) => anyhow::bail!("unknown command; expected no argument or `worker`"),
    }
}

/// Runs the mail worker until a shutdown signal arrives, then lets the current round
/// finish within the shutdown timeout.
async fn run_mail_worker(settings: config::Settings) -> anyhow::Result<()> {
    let from = settings
        .mail
        .from
        .clone()
        .context("MAIL_FROM is required to run the mail worker")?;
    let frontend = settings
        .frontend_base_url
        .clone()
        .context("FRONTEND_BASE_URL is required to run the mail worker")?;
    let sender = SmtpMailSender::new(&settings.mail, &from).context("invalid SMTP settings")?;
    let datastores = Datastores::initialize(&settings)
        .await
        .context("failed to initialize datastore clients")?;
    let database = datastores.mysql.clone();
    let redis = datastores.redis.clone();
    let consumer = std::env::var("HOSTNAME")
        .ok()
        .filter(|name| !name.is_empty() && name.len() <= 64)
        .unwrap_or_else(|| format!("worker-{}", uuid::Uuid::new_v4().simple()));
    let worker = MailWorker::new(
        Arc::new(RedisMailQueue::new(redis.clone())),
        Arc::new(MySqlIdentityStore::new(database.clone())),
        Arc::new(RedisEmailTokenStore::new(redis, settings.email_tokens)),
        Arc::new(sender),
        Templates::new(frontend, settings.email_tokens),
        WorkerConfig::new(
            consumer,
            settings.mail.max_delivery_attempts,
            settings.redis.command_timeout,
            settings.mail.smtp_timeout,
        ),
    );

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut task = tokio::spawn(async move { worker.run(stop_rx).await });
    tokio::select! {
        result = &mut task => result.context("mail worker task failed")?,
        () = shutdown::signal() => {
            let _ = stop_tx.send(true);
            match tokio::time::timeout(settings.shutdown_timeout, task).await {
                Ok(result) => result.context("mail worker task failed")?,
                Err(_) => tracing::warn!("timed out waiting for the mail worker to stop"),
            }
        }
    }

    match tokio::time::timeout(settings.shutdown_timeout, database.close()).await {
        Ok(Ok(())) => tracing::info!("database pool closed"),
        Ok(Err(error)) => tracing::warn!(%error, "failed to close database pool"),
        Err(_) => tracing::warn!("timed out closing database pool"),
    }
    Ok(())
}

/// Serves HTTP requests until a shutdown signal arrives.
async fn serve(settings: config::Settings) -> anyhow::Result<()> {
    let datastores = Datastores::initialize(&settings)
        .await
        .context("failed to initialize datastore clients")?;
    let database = datastores.mysql.clone();
    let database_for_shutdown = database.clone();
    let redis = datastores.redis.clone();
    let refresh_sessions = Arc::new(RedisRefreshSessionStore::new(
        redis.clone(),
        settings.auth.clone(),
    ));
    let access_tokens = Arc::new(AccessTokenService::new(&settings.jwt));
    tracing::info!(
        signing_kid = access_tokens.signing_key_id(),
        accepted_keys = 1 + settings.jwt.verification_keys.len(),
        ttl_seconds = access_tokens.token_ttl().as_secs(),
        "access token service ready"
    );
    let identities = Arc::new(MySqlIdentityStore::new(database.clone()));
    let passwords = PasswordHashing::new();
    let outbox = Arc::new(RedisMailOutbox::new(redis.clone()));
    let auth = Arc::new(DefaultAuthService::new(
        identities.clone(),
        passwords.clone(),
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
        passwords.clone(),
        refresh_sessions.clone(),
    ));
    let step_ups = Arc::new(RedisStepUpStore::new(redis.clone()));
    let oidc = Arc::new(DefaultOidcService::new(
        &settings.oauth,
        OidcHttp::new(settings.environment == config::Environment::Development),
        Arc::new(RedisTransactionStore::new(redis.clone())),
        identities.clone(),
        refresh_sessions.clone(),
        step_ups.clone(),
    ));
    let step_up = Arc::new(DefaultStepUpService::new(
        identities.clone(),
        passwords,
        step_ups.clone(),
    ));
    for (provider, configured) in [
        ("google", settings.oauth.google.is_some()),
        ("microsoft", settings.oauth.microsoft.is_some()),
    ] {
        if configured {
            tracing::info!(provider, "OpenID Connect provider enabled");
        }
    }
    let users = Arc::new(DefaultUserService::new(
        identities,
        step_ups,
        refresh_sessions.clone(),
    ));
    let course_cache = Arc::new(CourseCache::new(
        redis.clone(),
        settings.course_cache.clone(),
    ));
    let courses = Arc::new(DefaultCourseService::new(
        database.clone(),
        course_cache.clone(),
        JoinCodeCipher::new(&settings.join_codes),
    ));
    let opensearch = datastores.opensearch.clone();
    let metrics = metrics::Metrics::new().context("failed to build metrics recorder")?;
    let health = Arc::new(
        DatastoreHealthService::new(datastores, settings.health_check_timeout)
            .with_metrics(metrics.clone()),
    );
    let http_settings = settings.http.clone();
    let rate_limiter = middleware::rate_limit::RateLimiter::new(
        redis.clone(),
        metrics.clone(),
        &settings.rate_limit,
    );
    if !settings.rate_limit.enabled {
        tracing::warn!("rate limiting is disabled; authentication routes are unthrottled");
    }
    let state = AppState::from_parts(AppStateParts {
        config: Arc::new(settings.clone()),
        content: Arc::new(features::content::service::DefaultContentService(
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
        metrics: metrics.clone(),
        rate_limiter,
    });
    let metrics_settings = settings.metrics.clone();
    let metrics_state = state.clone();
    let app = app::router_with(state, &http_settings);

    let bind_address = settings
        .server_address()
        .context("configured HTTP address is invalid")?;
    let listener = tokio::net::TcpListener::bind(bind_address)
        .await
        .context("failed to bind HTTP listener")?;
    let address = listener
        .local_addr()
        .context("failed to read HTTP listener address")?;
    tracing::info!(%address, "HTTP server listening");

    let shutdown_timeout = settings.shutdown_timeout;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let metrics_server = if metrics_settings.enabled {
        let listener = tokio::net::TcpListener::bind(metrics_settings.address)
            .await
            .context("failed to bind metrics listener")?;
        tracing::info!(
            address = %metrics_settings.address,
            protected = metrics_settings.bearer_token.is_some(),
            "metrics server listening"
        );
        let router = metrics::router(metrics_state, metrics_settings.bearer_token.as_deref());
        let mut stop = stop_rx.clone();
        let upkeep = metrics.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                tick.tick().await;
                upkeep.run_upkeep();
            }
        });
        Some(tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = stop.wait_for(|stopped| *stopped).await;
                })
                .await
        }))
    } else {
        None
    };

    let signal = async move {
        shutdown::signal().await;
        let _ = stop_tx.send(true);
    };
    let outcome = shutdown::serve_with_deadline(signal, shutdown_timeout, |trigger| async move {
        // Connection info exposes the TCP peer to the rate limiter's client-IP logic.
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(trigger)
        .await
    })
    .await;

    match outcome {
        Some(result) => result.context("HTTP server stopped unexpectedly")?,
        None => tracing::warn!(
            timeout_ms = u64::try_from(shutdown_timeout.as_millis()).unwrap_or(u64::MAX),
            "shutdown timeout elapsed; dropping remaining connections"
        ),
    }

    if let Some(server) = metrics_server {
        match tokio::time::timeout(shutdown_timeout, server).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(error))) => tracing::warn!(%error, "metrics server stopped with an error"),
            Ok(Err(error)) => tracing::warn!(%error, "metrics server task failed"),
            Err(_) => tracing::warn!("timed out stopping the metrics server"),
        }
    }

    match tokio::time::timeout(shutdown_timeout, database_for_shutdown.close()).await {
        Ok(Ok(())) => tracing::info!("database pool closed"),
        Ok(Err(error)) => tracing::warn!(%error, "failed to close database pool"),
        Err(_) => tracing::warn!("timed out closing database pool"),
    }
    tracing::info!("shutdown complete");

    Ok(())
}
