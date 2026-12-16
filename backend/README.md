# Rust backend

An Axum backend foundation with SeaORM/MySQL, Redis, and OpenSearch. The HTTP server starts even when a datastore is unavailable; `/health/ready` reports dependency availability and recovers automatically.

## Project layout

```text
backend/
├── crates/api/       Axum application organized as feature-based vertical slices
├── migration/        Versioned SeaORM migrations and migration CLI
├── compose.yaml      Local datastores and optional complete stack
└── Dockerfile        Multi-stage production-style API image
```

Inside the API crate, each product capability lives under `src/features/<feature>/` with its handlers, models, service logic, and feature-local tests. The current `health` feature is the reference slice. Cross-cutting runtime concerns stay outside feature folders:

```text
src/
├── features/
│   └── health/
│       ├── handlers.rs
│       ├── models.rs
│       ├── service.rs
│       └── mod.rs
├── infrastructure/   Shared datastore client construction
├── app.rs             Top-level router composition and middleware
├── config.rs          Environment configuration
├── state.rs           Dependencies shared with feature routers
├── telemetry.rs
├── shutdown.rs
└── main.rs
```

New domain features should expose their router from `features/<feature>/mod.rs`; feature-specific models and business logic should remain within that folder. Move code into shared infrastructure only when multiple features actually consume it.

## Run locally

Requirements: Rust 1.92 or newer, Docker Desktop, and Docker Compose.

```powershell
Copy-Item .env.example .env
docker compose up --detach --wait mysql redis opensearch
cargo run -p migration -- up
cargo run -p backend-api
```

The API listens on `http://127.0.0.1:3000` by default:

```powershell
Invoke-RestMethod http://127.0.0.1:3000/health/live
Invoke-RestMethod http://127.0.0.1:3000/health/ready
```

To deliver verification and password-reset mail locally, start the Mailpit SMTP sink and run the mail worker in a second terminal. Read the messages at `http://localhost:8025`:

```powershell
docker compose up --detach mailpit
cargo run -p backend-api -- worker
```

Liveness returns HTTP 200 whenever the process can serve requests. Readiness checks MySQL, Redis, and OpenSearch concurrently and returns HTTP 503 if any dependency is unavailable. Connection errors are logged internally but are not returned in the response.

## Run the complete stack in Docker

The `full` profile includes the API image and the `mail-worker` service, which runs the same image with the `worker` argument and delivers mail to the always-on `mailpit` container (inbox at `http://localhost:8025`). Inside Compose the relay address comes from `CONTAINER_SMTP_HOST` and `CONTAINER_SMTP_PORT` (default `mailpit:1025`); `SMTP_HOST=localhost` in `.env` is for a worker run on the host. The API intentionally depends only on the datastore containers starting, not becoming healthy, so it can start in an unready state and recover.

```powershell
Copy-Item .env.example .env
docker compose --profile full up --detach --build
docker compose --profile full ps
```

Stop the stack without deleting data:

```powershell
docker compose --profile full down
```

To deliberately reset all local datastore data, run `docker compose --profile full down --volumes`. This permanently deletes the named development volumes.

## Configuration

Configuration comes from environment variables. For local Cargo runs, `dotenvy` loads `.env` when present. The file is ignored by Git.

| Variable | Required | Default | Purpose |
| --- | --- | --- | --- |
| `APP_HOST` | No | `0.0.0.0` | HTTP bind host |
| `APP_PORT` | No | `3000` | HTTP bind port |
| `DATABASE_URL` | Yes | — | MySQL connection URL |
| `DATABASE_MIN_CONNECTIONS` | No | `0` | Minimum lazy pool size |
| `DATABASE_MAX_CONNECTIONS` | No | `10` | Maximum pool size |
| `DATABASE_CONNECT_TIMEOUT_MS` | No | `2000` | MySQL connection timeout |
| `DATABASE_ACQUIRE_TIMEOUT_MS` | No | `2000` | Maximum wait for a pooled MySQL connection |
| `DATABASE_QUERY_TIMEOUT_MS` | No | `5000` | Maximum duration of one bounded database operation |
| `DATABASE_TLS_MODE` | No | `verify_identity` | MySQL TLS policy: `disabled`, `preferred`, `required`, `verify_ca`, or `verify_identity` |
| `DATABASE_TLS_CA_PATH` | No | — | Optional additional CA bundle for `verify_ca` or `verify_identity` |
| `REDIS_URL` | Yes | — | Redis URL (`redis://`, or `rediss://` when TLS is enabled); may contain a password |
| `REDIS_CONNECT_TIMEOUT_MS` | No | `2000` | Redis connection timeout |
| `REDIS_COMMAND_TIMEOUT_MS` | No | `1000` | Maximum duration of one Redis command, including reconnection |
| `REDIS_TLS_MODE` | No | `verify` | Redis TLS policy: `disabled`, `required`, or `verify` |
| `REDIS_TLS_CA_PATH` | No | — | Optional additional CA for `verify` |
| `OPENSEARCH_URL` | Yes | — | OpenSearch HTTP(S) endpoint |
| `OPENSEARCH_USERNAME` | No | — | Optional basic-auth username |
| `OPENSEARCH_PASSWORD` | No | — | Optional basic-auth password; must accompany username |
| `HEALTH_CHECK_TIMEOUT_MS` | No | `2000` | Per-dependency readiness timeout |
| `SHUTDOWN_TIMEOUT_MS` | No | `10000` | Maximum time in-flight requests may drain after SIGTERM/SIGINT before connections are dropped; see [Graceful shutdown](#graceful-shutdown) |
| `REFRESH_TOKEN_TTL_SECONDS` | No | `604800` | Lifetime of each refresh token (1 second to 30 days) |
| `REFRESH_FAMILY_MAX_LIFETIME_SECONDS` | No | `2592000` | Absolute lifetime of a refresh-session family; at least the token TTL, at most 30 days |
| `AUTH_REFRESH_COOKIE_SECURE` | No | `true` | `Secure` attribute of the refresh cookie; `false` is refused unless `APP_ENV=development` (browsers already treat `http://localhost` as secure) |
| `JWT_SIGNING_KEY_ID` | Yes | — | `kid` of the active signing key: 1-64 characters of `A-Z a-z 0-9 . _ -` |
| `JWT_SIGNING_KEY` | Yes | — | Base64 Ed25519 PKCS#8 DER private key; never logged. The published dev key is refused unless `APP_ENV=development`; see [Access tokens](#access-tokens) |
| `JWT_VERIFICATION_KEYS` | No | empty | Extra public keys accepted during rotation: comma-separated `kid:base64-SPKI-DER`, at most 4, unique kids |
| `JWT_ISSUER` | No | `school-api` | `iss` claim issued and required; no whitespace, at most 256 characters |
| `JWT_AUDIENCE` | No | `school-api` | `aud` claim issued and required; same rules as the issuer |
| `JWT_ACCESS_TOKEN_TTL_SECONDS` | No | `900` | Access-token lifetime, 60 to 3600 seconds |
| `JWT_CLOCK_SKEW_SECONDS` | No | `30` | Clock-skew allowance for `exp` and `iat` checks, 0 to 120 seconds |
| `COURSE_JOIN_CODE_KEY` | Yes | — | Base64 of 32 random bytes (`openssl rand -base64 32`) protecting stored join codes; never logged. The published dev key is refused unless `APP_ENV=development`. Changing it makes every existing join code stop working. The mail worker loads the same configuration and needs it too |
| `COURSE_CACHE_DETAIL_TTL_SECONDS` | No | `300` | Lifetime of a cached course read (1 second to 30 days); also the staleness bound if an invalidation is missed |
| `COURSE_CACHE_LIST_TTL_SECONDS` | No | `60` | Lifetime of a cached catalogue page; must not exceed the detail TTL |
| `COURSE_CACHE_NEGATIVE_TTL_SECONDS` | No | `30` | Lifetime of a cached "course not found"; must not exceed the detail TTL |
| `RUST_LOG` | No | `backend_api=info,tower_http=info` | Tracing filter |
| `APP_ENV` | No | `production` | `development` (readable logs), `staging` or `production` (JSON logs) |
| `SERVICE_NAME` | No | `school-api` | Service name attached to every log event |
| `HTTP_HTTPS_ENABLED` | No | `false` | Set `true` when served over HTTPS (e.g. behind a TLS proxy) to send HSTS |
| `HTTP_HSTS_MAX_AGE_SECS` | No | `31536000` | `max-age` of the HSTS header |
| `HTTP_MAX_BODY_BYTES` | No | `1048576` | Maximum request body size; larger bodies get `413` |
| `CORS_ALLOWED_ORIGINS` | No | empty | Comma-separated exact frontend origins; empty disables CORS; `*` and paths are rejected |
| `CORS_ALLOWED_METHODS` | No | `GET,POST,PUT,PATCH,DELETE,OPTIONS` | Methods allowed cross-origin |
| `CORS_ALLOWED_HEADERS` | No | `authorization,content-type,x-csrf-protection,x-request-id` | Request headers allowed cross-origin; keep `x-csrf-protection` for browser logout and refresh |
| `CORS_ALLOW_CREDENTIALS` | No | `false` | Allow credentialed CORS; never combined with a wildcard origin |
| `CORS_MAX_AGE_SECS` | No | `600` | Preflight cache lifetime |
| `RATE_LIMIT_ENABLED` | No | `true` | Master switch for rate limiting (a startup warning is logged when off) |
| `RATE_LIMIT_GENERAL_IP_CAPACITY` / `_REFILL_PER_MINUTE` | No | `120` / `120` | Per-IP burst size and refill rate for all traffic |
| `RATE_LIMIT_AUTH_IP_CAPACITY` / `_REFILL_PER_MINUTE` | No | `10` / `6` | Per-IP limit for authentication routes; may not exceed the general limit |
| `RATE_LIMIT_AUTH_ACCOUNT_CAPACITY` / `_REFILL_PER_MINUTE` | No | `5` / `1` | Per-account limit for authentication attempts |
| `RATE_LIMIT_AUTH_REFRESH_IP_CAPACITY` / `_REFILL_PER_MINUTE` | No | `120` / `120` | Per-IP limit for refresh, logout and logout-all; may not exceed the general limit |
| `RATE_LIMIT_AUTH_RECOVERY_IP_CAPACITY` / `_REFILL_PER_MINUTE` | No | `10` / `10` | Per-IP limit for verify-email, resend-verification, forgot-password and reset-password; may not exceed the general limit |
| `RATE_LIMIT_AUTH_EMAIL_CAPACITY` / `_REFILL_PER_MINUTE` | No | `3` / `1` | Per-address limit for requests that send email (resend-verification, forgot-password) |
| `RATE_LIMIT_COURSE_JOIN_CAPACITY` / `_REFILL_PER_MINUTE` | No | `10` / `5` | Per-user limit for redeeming course join codes |
| `RATE_LIMIT_FALLBACK_MAX_ENTRIES` | No | `10000` | Cap on in-process buckets used while Redis is down |
| `TRUSTED_PROXY_CIDRS` | No | empty | Proxy IPs/CIDRs whose `X-Forwarded-For` is trusted; empty trusts no header |
| `METRICS_ENABLED` | No | `true` | Start the Prometheus metrics listener |
| `METRICS_ADDR` | No | `127.0.0.1:9090` | Metrics listener address; must differ from the API address |
| `METRICS_BEARER_TOKEN` | When `METRICS_ADDR` is not loopback | unset | Bearer token scrapers must send; never logged |
| `FRONTEND_BASE_URL` | For the mail worker | unset | Browser-app origin used in email links; https outside development; no path |
| `MAIL_FROM` | For the mail worker | unset | `From` mailbox, for example `School <no-reply@example.edu>` |
| `SMTP_HOST` / `SMTP_PORT` | No | `localhost` / `587` | SMTP relay |
| `SMTP_TLS` | No | `starttls` | `starttls`, `tls` (implicit, usually port 465), or `none`; `none` is refused unless `APP_ENV=development` |
| `SMTP_USERNAME` / `SMTP_PASSWORD` | No | unset | Relay credentials; set both or neither; the password is never logged |
| `SMTP_TIMEOUT_MS` | No | `10000` | Connect and command timeout for one delivery attempt |
| `MAIL_MAX_DELIVERY_ATTEMPTS` | No | `5` | Deliveries attempted (1 to 20) before a message moves to the dead-letter stream |
| `EMAIL_VERIFICATION_TTL_SECONDS` | No | `86400` | Lifetime of a verification link (1 hour to 7 days) |
| `PASSWORD_RESET_TTL_SECONDS` | No | `1800` | Lifetime of a password-reset link (5 minutes to 24 hours) |
| `OAUTH_GOOGLE_CLIENT_ID` / `_CLIENT_SECRET` / `_REDIRECT_URI` | No | unset | Google sign-in; set all three or none. The secret is never logged. The redirect URI must be the exact registered callback (`https://<api>/api/auth/oauth/google/callback`), https outside development, with no query. Requires `FRONTEND_BASE_URL` |
| `OAUTH_GOOGLE_ISSUER` / `_AUTHORIZATION_URL` / `_TOKEN_URL` / `_JWKS_URL` | No | Google's production endpoints | Overrides for tests against a fake provider; https outside development |
| `OAUTH_MICROSOFT_CLIENT_ID` / `_CLIENT_SECRET` / `_REDIRECT_URI` | No | unset | Microsoft sign-in; same rules as Google. The callback is `https://<api>/api/auth/oauth/microsoft/callback` |
| `OAUTH_MICROSOFT_AUTHORITY` | No | `https://login.microsoftonline.com` | Base of every Microsoft endpoint and issuer; an override for tests; https outside development |

### HTTP hardening, errors and logging

- **Security headers:** every response carries `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and `X-Frame-Options: DENY`; `Strict-Transport-Security` is added only when `HTTP_HTTPS_ENABLED=true`. No `Server`/`X-Powered-By` header is set. **Content-Security-Policy is the frontend's responsibility**: this API returns JSON, so the Next.js app that serves HTML must set its own CSP.
- **Errors:** failures use `AppError` and return `{"error": {"code", "message", "request_id"}}` with 400/401/403/404/405/409/413/422/429/500/503. 422 responses (`validation_failed`) add a `fields` array of `{field, code, message}`; malformed input (bad JSON, wrong content type, bad query/path) is 400 `validation_error`. Use the `ValidatedJson`/`ValidatedQuery`/`ValidatedPath` extractors in `crates/api/src/extract/` with `serde` + `validator` DTOs (shared length limits and rules in `extract/rules.rs`); the body size limit is `HTTP_MAX_BODY_BYTES`. Internal errors are logged server-side and never returned. Unknown routes, wrong methods and oversized bodies use the same body.
- **Request IDs:** every response carries `x-request-id`. A client-supplied value is kept only if it is 1-64 characters of `A-Z a-z 0-9 - _ .`; otherwise a fresh UUID is generated. The ID is also in the span and in error bodies.
- **Logging:** one `tracing` subscriber is installed at startup. Request spans record only method, route template (for example `/health/live`, or `unmatched` when no route matched; raw paths are never logged) and request ID, and the response event adds status and latency (no headers, bodies or query strings). Fields whose names contain `authorization`, `cookie`, `token`, `password`, `secret`, `email`, `student` and similar are logged as `[REDACTED]`; redaction is name-based, so never interpolate secrets into a log message.

The example environment explicitly disables MySQL TLS only for the localhost/isolated Compose development service. When the mode is omitted, the API and migration CLI require TLS with certificate and hostname verification. `verify_ca` verifies the certificate chain without checking the hostname; `required` encrypts transport without authenticating the server; `preferred` can fall back to plaintext. Configure TLS only through the dedicated variables; `DATABASE_URL` must not contain `ssl-mode` or `ssl-ca`. A supplied CA path must identify a readable file and is accepted only by a verifying mode. If the API runs in a container, mount that file and configure its container path.

### Rate limiting

Code: `crates/api/src/middleware/rate_limit/`. Each client IP (and, on auth routes, each account) owns a token bucket in Redis, updated by one atomic Lua script, so limits hold across every replica. A bucket allows a burst of `capacity` and refills continuously; idle buckets expire. Redis keys are `app:v1:ratelimit:<sha256>`, so raw IPs and account names never reach Redis, logs or metrics. Redis supplies the clock (`TIME`), so replica clock skew is irrelevant.

- **Responses:** `429` (`rate_limited`) with `Retry-After` in whole seconds (rounded up, at least 1). `Retry-After` is exposed to cross-origin callers. `/health/*` is exempt.
- **Policies:** `general_ip` applies to every request. Authentication routes add stricter, fail-closed policies (AUTH-14):

  | Policy | Key | Default | Routes |
  | --- | --- | --- | --- |
  | `auth_ip` | IP | 10 burst, 6/min | signup, login, reauthenticate, OAuth start and callback |
  | `auth_account` | normalised address or user id | 5 burst, 1/min | signup, login (address); reauthenticate (user) |
  | `auth_recovery_ip` | IP | 10 burst, 10/min | verify-email, resend-verification, forgot-password, reset-password |
  | `auth_email` | normalised address | 3 burst, 1/min | resend-verification, forgot-password (on top of the outbox's per-account cooldown) |
  | `auth_refresh` | IP | 120 burst, 120/min | refresh, logout, logout-all (as generous as general traffic, because a campus NAT refreshes for many users) |

  Joining a course uses `course_join` (10 burst, 5/min per user id), which also fails closed. It is deliberately not per IP, because a whole class may join from one campus address; `general_ip` still applies, and a join code has 60 random bits.

  Per-IP policies are added with `route_layer(from_fn_with_state(limiter.ip_limit(policy), limit_by_ip))`; per-account policies with `limiter.enforce_account(&policy, subject)` after the body is validated (extractors consume the body, so a layer cannot see the account). A router test (`features/auth/security_tests.rs`) sends every auth route through a limiter whose Redis is unreachable and requires `503` `rate_limit_unavailable`, so a route added without a fail-closed limit fails CI.
- **Failure policy:** auth policies **fail closed** (`503` `rate_limit_unavailable` with `Retry-After`) when Redis errors or times out; this is not configurable and is never silent. The general policy degrades to a bounded in-process limiter (`RATE_LIMIT_FALLBACK_MAX_ENTRIES`; each replica enforces independently, so the cluster-wide limit is looser during an outage). When the table is full, new subjects are refused rather than evicting existing buckets, so a key flood cannot reset limits. Outages log at most one warning per 10 seconds.
- **Trusted client IP:** the TCP peer is used by default. `X-Forwarded-For` is read only when the peer is in `TRUSTED_PROXY_CIDRS`, and then from the right: trusted hops are skipped and the first untrusted address is the client. Entries to its left are client-controlled and ignored. Malformed, oversized (over 2 KiB) or long (over 32 hops) headers fall back to the peer, which shares the proxy's bucket (strict). `X-Real-IP` and `Forwarded` are never read. IPv6 clients are bucketed per /64 and IPv4-mapped addresses are unwrapped. **Leave `TRUSTED_PROXY_CIDRS` empty unless every request reaches the API through proxies you control** and that overwrite or append to `X-Forwarded-For`; otherwise clients can spoof their address. If the proxy hides client addresses entirely, all traffic shares one bucket.
- **Metrics:** `rate_limit_decisions_total{policy,outcome}`, `rate_limiter_redis_errors_total{kind}` and `rate_limiter_redis_duration_seconds`. See below.

### Metrics and observability

Metrics use the `metrics` facade with a per-process Prometheus recorder (`crates/api/src/metrics.rs`).

**Endpoint.** `GET /metrics` is served only on a dedicated listener (`METRICS_ADDR`, default `127.0.0.1:9090`), never on the public API port (which returns 404 for `/metrics`). The listener is loopback by default; binding any other address requires `METRICS_BEARER_TOKEN`, otherwise startup fails. When a token is set, scrapers must send `Authorization: Bearer <token>` (compared in constant time). Responses: `200` Prometheus text format, `401` with `WWW-Authenticate: Bearer` for a missing or wrong token, `404` for any other path. Scrapes are not counted in request metrics. The Compose `api` service binds `0.0.0.0:9090` inside the container with a token (default `local-dev-metrics-token`, override `METRICS_BEARER_TOKEN`) and does not publish the port. Keep it on a private network in real deployments.

| Metric | Type | Labels |
| --- | --- | --- |
| `http_requests_total` | counter | `method`, `route`, `status` |
| `http_request_duration_seconds` | histogram | `method`, `route`, `status_class` |
| `http_request_errors_total` | counter (4xx/5xx) | `route`, `status_class` |
| `http_requests_in_flight` | gauge | none |
| `rate_limit_decisions_total` | counter | `policy`, `outcome` (`allowed`, `limited`, `fallback_allowed`, `fallback_limited`, `fail_closed`) |
| `rate_limiter_redis_errors_total` | counter | `kind` (`unavailable`, `timeout`, `failed`) |
| `rate_limiter_redis_duration_seconds` | histogram | none |
| `dependency_up` | gauge (1 up, 0 down) | `dependency` = `mysql`, `redis`, `opensearch` |
| `dependency_probe_duration_seconds` | histogram | `dependency` |
| `dependency_probe_failures_total` | counter | `dependency` |

**Low cardinality.** `route` is the matched route template (for example `/health/live`) or `unmatched`; raw paths, path parameters, query strings and user or student IDs are never labels. `method` is a standard HTTP method or `OTHER`. When adding metrics, only use labels drawn from a fixed, small set.

**Dependency health.** Each scrape runs the same readiness probes as `/health/ready` (bounded by `HEALTH_CHECK_TIMEOUT_MS`) and sets `dependency_up`, so a down datastore shows as `0` rather than failing the scrape. Probes also feed the duration and failure series.

**Prometheus.**

```yaml
scrape_configs:
  - job_name: school-api
    metrics_path: /metrics
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/school-api-token
    static_configs:
      - targets: ["api:9090"]
```

**OpenTelemetry.** The service exposes Prometheus metrics rather than exporting OTLP itself. Scrape it with an OpenTelemetry Collector and forward to any OTLP backend:

```yaml
receivers:
  prometheus:
    config:
      scrape_configs:
        - job_name: school-api
          authorization:
            credentials_file: /etc/otelcol/school-api-token
          static_configs:
            - targets: ["api:9090"]
exporters:
  otlphttp:
    endpoint: https://otlp.example.com
service:
  pipelines:
    metrics:
      receivers: [prometheus]
      exporters: [otlphttp]
```

### Application state

`AppState` (`crates/api/src/state.rs`) is the single cloneable container handed to Axum. It holds the validated `Settings` (`Arc`), the MySQL, Redis, and OpenSearch clients, and feature service contracts (`Arc<dyn Trait>`), all built once in `main.rs`; cloning it copies only handles, so requests never create connections or pools. Handlers take `State<AppState>`, or a narrower `State<DatabaseClient>`, `State<RedisClient>`, or `State<Arc<Settings>>` through `FromRef`. To add a dependency, add it to `AppState` and `AppStateParts`, construct it in `main.rs`, and use `state::test_support::lazy_state` in router tests with a stub service.

The API creates one lazy SeaORM pool and shares its cloneable handle through application state. Startup validates the connection URL, TLS policy, pool bounds, and timeout values without contacting MySQL or logging the URL. Database-backed features should run operations through the bounded database client so pool exhaustion and query deadlines become sanitized typed errors rather than raw SQLx or SeaORM failures.

The API creates one lazy, auto-reconnecting Redis connection manager at startup and shares its cloneable handle through `AppState`. `REDIS_TLS_MODE` defaults to `verify` (certificate and hostname checks, optional custom CA); `required` encrypts without authenticating the server; `disabled` is for the isolated local stack only. `rediss://` must be used exactly when TLS is enabled. Startup validates the URL and TLS settings without contacting Redis or logging the URL. Every command runs through `RedisClient`, so connection, command, and TTL failures become sanitized typed errors (`RedisError`) that never include the URL, password, keys, or values.

### Graceful shutdown

On SIGTERM (or SIGINT/Ctrl+C) the API:

1. Stops accepting new connections and starts draining in-flight requests.
2. Waits up to `SHUTDOWN_TIMEOUT_MS` (default 10 seconds, measured from the signal). Anything still running after that is abandoned and its connections are dropped, with a `shutdown timeout elapsed` warning.
3. Closes the MySQL pool (bounded by the same timeout). Redis and OpenSearch clients hold no state that needs flushing and are released on exit.
4. Logs `shutdown complete` and exits with status 0.

**Deployment requirement:** the orchestrator's termination grace period must be longer than `SHUTDOWN_TIMEOUT_MS` plus a few seconds for pool close, otherwise the process is SIGKILLed mid-drain. The Compose `api` service sets `stop_grace_period: 15s` for the default 10s; raise both together. On Kubernetes set `terminationGracePeriodSeconds` accordingly and let readiness fail or remove the pod from the Service endpoints before SIGTERM (for example with a short `preStop` sleep). The container runs the binary as PID 1 via exec-form `ENTRYPOINT`, so it receives the signal directly; do not wrap it in a shell script.

### Redis keys and TTLs

All keys are built with `Key::new(KeyNamespace, id)` as `app:v1:<namespace>:<id>`; identifiers are opaque (ASCII alphanumerics, `-`, `_`, `.`, up to 128 bytes) and must never contain secrets or token contents. Bump `v1` to invalidate all stored data after an incompatible format change. Features use the general-purpose `Cache` (`infrastructure/cache.rs`) rather than hand-written Lua for common needs: raw and JSON get/set, `set_nx`, `get_del`, `delete_many`, `exists`, `ttl`, `expire`, `incr` (atomic INCR + EXPIRE), fail-open `get_or_load`, and `atomic` (a `MULTI`/`EXEC` group). A TTL is mandatory on every write, at least one second, and at most 30 days. Lua is reserved for logic that is both atomic and conditional (refresh-token rotation and revocation, the course guarded fill) and always runs through the single shared `Cache::eval` invoker.

| Namespace | Prefix | Default TTL | Purpose |
| --- | --- | --- | --- |
| `Session` | `app:v1:session:` | 24 hours | Server-side session state |
| `Cache` | `app:v1:cache:` | 5 minutes | Rebuildable cached data |
| `RateLimit` | `app:v1:ratelimit:` | 1 minute | Rate-limit counters |
| `Lock` | `app:v1:lock:` | 30 seconds | Short-lived distributed locks |
| `RefreshToken` | `app:v1:refresh_token:` | `REFRESH_TOKEN_TTL_SECONDS` | One refresh token, keyed by its SHA-256 hash |
| `RefreshFamily` | `app:v1:refresh_family:` | `REFRESH_FAMILY_MAX_LIFETIME_SECONDS` | Live session family; deleting it revokes the session |
| `UserSessions` | `app:v1:user_sessions:` | `REFRESH_FAMILY_MAX_LIFETIME_SECONDS` | Set of a user's family ids, used by logout-all |
| `Course` | `app:v1:course:` | `COURSE_CACHE_*_TTL_SECONDS` | Course catalogue read cache and its invalidation counters |
| `MailOutbox` | `app:v1:mail_outbox:` | 30 days, refreshed on each enqueue | Outbox stream read by the mail worker's consumer group |
| `MailDeadLetter` | `app:v1:mail_dead_letter:` | 30 days | Messages that exhausted their delivery attempts |
| `EmailToken` | `app:v1:email_token:` | `EMAIL_VERIFICATION_TTL_SECONDS` / `PASSWORD_RESET_TTL_SECONDS` | One verification or reset token, keyed by its SHA-256 hash |
| `EmailTokenUser` | `app:v1:email_token_user:` | same as the token | Pointer to a user's current token per purpose, so a new link replaces the old one |
| `MailCooldown` | `app:v1:mail_cooldown:` | 60 seconds (links) / 15 minutes (notices) | Per-account, per-kind send cooldown |
| `StepUp` | `app:v1:step_up:` | 5 minutes | Single-use proof of a recent reauthentication |
| `OAuthTransaction` | `app:v1:oauth_transaction:` | 10 minutes | One pending provider sign-in (PKCE verifier, nonce, binding hash), keyed by the SHA-256 of its `state`; taken once by the callback |

### Redis operations

Refresh sessions are auth-critical and share Redis with disposable caches. Full requirements are in [docs/redis-operations.md](docs/redis-operations.md): AOF persistence (`appendfsync everysec`) plus a replica in production, `maxmemory-policy noeviction` on any instance holding sessions (every key has a TTL, so `volatile-*` policies do not protect them), explicit `maxmemory` and alert thresholds, backup and restore rules, restart and session-loss behaviour, and the recommendation to isolate auth sessions from cache workloads on a separate instance. The Compose Redis service applies the development baseline, with the memory cap set by `REDIS_MAXMEMORY` (default `256mb`).

### Mail delivery

Transactional email goes through an outbox, so a slow or failed SMTP relay never delays or fails an API request. Code lives in `crates/api/src/features/mail/`.

- **Enqueue.** The API appends `{kind, user, enqueued_at}` to the `app:v1:mail_outbox:stream` Redis stream (`XADD … MAXLEN ~ 10000`), in one script with a per-account, per-kind cooldown (`app:v1:mail_cooldown:*`): a second request inside the cooldown queues nothing. Kinds are `verify_email`, `password_reset`, `account_exists` and `oauth_only_recovery`. Entries hold no address and no token.
- **Deliver.** `backend-api worker` reads the stream through the `mail-workers` consumer group (`XREADGROUP`). For each entry it re-reads the account from MySQL and skips messages the account no longer needs (for example, a verification link for an already-verified account). It then mints any one-time token, renders the message (plain text plus HTML, Canadian English) and sends it over SMTP. Run any number of workers; the group gives each entry to one of them.
- **Tokens.** Verification and reset tokens are minted when the message is sent: 256 random bits, stored only as a SHA-256 hash with a TTL, with the user id and a fingerprint of the destination address. Issuing a token for a user and purpose replaces the previous one, so only the newest link works. Links carry the token in the URL fragment (`/verify-email#token=…`, `/reset-password#token=…`), which browsers never send to a server or in a `Referer`.
- **Retry.** A failed send (an SMTP `4xx`, a timeout, or MySQL or the token store being unavailable) leaves the entry pending. The worker claims entries idle for 60 seconds (`XPENDING` + `XCLAIM`) and tries again; Redis counts the deliveries. A resent message carries a fresh token. Each worker takes one entry at a time and abandons an attempt after 45 seconds, so an entry never becomes claimable while a worker is still sending it. A larger `SMTP_TIMEOUT_MS` or `REDIS_COMMAND_TIMEOUT_MS` raises both limits together.
- **Dead letters.** After `MAIL_MAX_DELIVERY_ATTEMPTS`, after an SMTP `5xx` or invalid address, or for a malformed entry, the worker copies the entry to `app:v1:mail_dead_letter:stream` with a reason and acknowledges it. Inspect it with `XRANGE app:v1:mail_dead_letter:stream - +`; the user can always request a new link.
- **Logging.** Logs carry the message kind, user id and attempt number only, never an address, token or relay reply text.
- **Shutdown.** On SIGTERM or Ctrl+C the worker finishes the current entry and exits. An entry it read but did not settle is retried by another worker.

### Course catalogue cache

`features/courses/cache.rs` provides cache-aside reads for the course catalogue. MySQL is the source of truth; Redis only speeds up display reads and is **never** consulted for authorization or access decisions (for example "is this course published?"), which must read MySQL directly.

**Read path.** `CourseCache::detail` and `CourseCache::list` look up Redis, and on a miss call the caller's database loader, then fill the cache best-effort. Any Redis failure (unavailable, timeout, undecodable payload) is logged without keys or values and the read falls back to the loader, so a Redis outage degrades performance but not correctness or availability. Loader (database) errors propagate and are never cached. A "course not found" result is cached for the shorter negative TTL.

**Keys** (all in the `Course` namespace, with a payload schema version):

| Key id | TTL | Purpose |
| --- | --- | --- |
| `detail.v1.<course_id>` | `COURSE_CACHE_DETAIL_TTL_SECONDS` (`COURSE_CACHE_NEGATIVE_TTL_SECONDS` for not-found) | One course |
| `list.v1.<generation>.<query hash>` | `COURSE_CACHE_LIST_TTL_SECONDS` | One catalogue page |
| `ver.v1.<course_id>` | 24 hours | Per-course change counter that guards fills |
| `gen.v1` | 24 hours | Catalogue generation embedded in listing keys |

**Invalidation.** After the database change commits, writers call `CourseCache::invalidate_course(id)` for any create, update, or status change (publish, archive, restore). It atomically deletes the detail entry and bumps the course counter and the catalogue generation, which orphans every cached listing page without scanning (orphans expire by TTL). `invalidate_catalogue()` is available for bulk changes. Invalidation is retried once; if Redis is still down, the error is returned and logged, and staleness is bounded by the TTLs above.

**Stale-fill protection.** Readers record the counter before querying MySQL and fill the cache with a Lua script that writes only if the counter is unchanged. A read that overlaps a status change, such as archiving, therefore cannot re-cache the earlier row. Invalidation itself is an unconditional `MULTI`/`EXEC` group built with `Cache::atomic`. The scripts assume a single Redis node; a clustered deployment would need hash tags.

### Authentication API

Routes live in `crates/api/src/features/auth/` and are mounted below `/api/auth`. Every route has a fail-closed rate limit; see [Rate limiting](#rate-limiting) for which policy applies where. Responses set `Cache-Control: no-store`. A MySQL or Redis outage returns `503` `service_unavailable`, and no partial state is left behind.

**Token transport.** The access token is returned in the JSON body. Browsers keep it in memory only and send it as `Authorization: Bearer`. The refresh token is never in a body; it travels only in the `school_refresh` cookie: `HttpOnly; Secure; SameSite=Strict; Path=/api/auth`, no `Domain`, and `Max-Age` set to the session lifetime. The browser calls the API origin directly with `credentials: "include"`. That requires:

- `CORS_ALLOWED_ORIGINS` listing the exact frontend origin and `CORS_ALLOW_CREDENTIALS=true`;
- the frontend and API on the same site (for example `app.example.com` and `api.example.com`, or two `localhost` ports), because `SameSite=Strict` cookies are not sent cross-site.

**CSRF.** Cookie-authorized routes require the header `X-CSRF-Protection: 1` and otherwise return `403` `forbidden`. A form or navigation cannot set a custom header. A cross-origin `fetch` that sets one triggers a CORS preflight, which the exact-origin allowlist refuses for any other origin. Together with `SameSite=Strict`, this blocks forged logout and refresh requests. Bearer routes need no CSRF header, because browsers never attach `Authorization` automatically.

**`POST /api/auth/signup`** registers a student.

- Body: `{"email", "password", "display_name"}`. Unknown fields such as `role` or `account_status` are rejected with `422` `unknown_field`, so a client can never choose its role. The account is always `STUDENT` / `UNVERIFIED`.
- Email: trimmed, at most 254 characters, syntactically valid. Uniqueness and lookup use the Unicode lower-case of the trimmed address (`EmailAddress` in `identity/email.rs`). Rate limits use the same form.
- Password policy: 12 to 128 characters, not only whitespace. Field error codes are `too_short`, `too_long` and `blank`. There are no composition rules (NIST SP 800-63B). The password is hashed with Argon2id (`m=19456 KiB, t=2, p=1`, random salt) on the blocking pool. The number of concurrent hashes is bounded by CPU parallelism. Only the PHC string is stored.
- Display name: 1 to 120 characters, not blank; stored trimmed.
- Response: `202 Accepted` with `{"status":"verification_pending"}` for **every** valid request, including an address that is already registered. The password is hashed in both cases, so neither the body nor the timing reveals whether an account exists. No session or cookie is issued.
- Atomicity: the `users` and `local_credentials` rows are inserted in one transaction. Concurrent signups for one address are decided by `uq_users_normalized_email`: exactly one wins and the others are treated as duplicates.
- Errors: `400` for non-JSON, `422` for invalid fields, `429`/`503` from the rate limiter, `503` `service_unavailable` when MySQL is unavailable.
- **Mail.** A new account is sent a verification link ([Mail delivery](#mail-delivery)). A signup with an already registered address sends that address's owner a "you already have an account" notice instead, so the real owner learns of it while the caller sees the same `202`. Queuing never fails the request: if the outbox is down, the account is still created and the user can ask for a new link.
- **Unverified accounts.** Unverified accounts may sign in; responses expose `email_verified: false`. No operation is gated on verification yet. Features that need a confirmed address check `email_verified` from MySQL (for example through `ActiveAccount`).

**`POST /api/auth/login`** exchanges email and password for tokens.

- Body: `{"email", "password"}`, unknown fields rejected. The password is checked only for presence (at most 1024 characters), not against the signup policy, so a policy change never locks out existing users.
- Account policy: `UNVERIFIED` and `ACTIVE` accounts may sign in. `DISABLED`, `PENDING_DELETION` and `DELETED` accounts may not.
- Success: `200` with `{"access_token", "token_type": "Bearer", "expires_in", "user": {"id", "email", "display_name", "role", "email_verified"}}`, plus the refresh cookie. The token's role is read from MySQL, never from the request.
- Failure: an unknown email, an OAuth-only account, a wrong password and a refused account state all return the same `401` `invalid_credentials` ("invalid email or password"). Each path performs one Argon2id verification, so timing does not distinguish them. The cause is logged at debug level only, without the email.
- `422` for a malformed body, `429`/`503` from the rate limiters, `503` `service_unavailable` when MySQL or Redis is down. No session is created on failure.

**`POST /api/auth/logout`** ends the current session.

- Requires `X-CSRF-Protection: 1`. Reads the refresh cookie and revokes its whole session family in Redis, so that token and any successor can never refresh again.
- Returns `204` and expires the cookie, also when no cookie or an unknown token was sent (idempotent).
- If Redis is down the session cannot be revoked: the response is `503` and the cookie is kept so the client can retry. Fail closed.
- An access token issued before logout stays valid until it expires (at most `JWT_ACCESS_TOKEN_TTL_SECONDS`); see [Access tokens](#access-tokens).

**`POST /api/auth/refresh`** trades the refresh cookie for a new access token.

- Requires `X-CSRF-Protection: 1` (otherwise `403`). Takes no body.
- Rotation is one atomic Redis script: the presented token is spent and a successor is stored in the same family. Its TTL is `REFRESH_TOKEN_TTL_SECONDS`, capped by the family's remaining `REFRESH_FAMILY_MAX_LIFETIME_SECONDS`, so no session outlives the family limit however often it rotates.
- The account is then re-read from MySQL. The new access token carries the **current** role. An account that is now disabled, pending deletion, deleted or missing loses **every** session (`revoke_all`) and gets `401`.
- The session must carry the account's current `session_version`. Replacing the password increments it, so a session opened with the old password gets `401` and is revoked, even if its sign-in finished after the reset.
- `200` returns the same body as login and sets the successor cookie.
- `401` `unauthorized`, with the cookie cleared, when the cookie is missing, unknown, expired, revoked or **replayed**. Presenting an already rotated token is treated as theft: the store revokes the whole family, so the attacker's and the victim's successors both stop working and the user must sign in again.
- Concurrent refreshes with one token: exactly one succeeds. The others count as replays and revoke the family. Clients must therefore refresh single-flight, including across browser tabs (for example with the Web Locks API).
- `503` `service_unavailable` when Redis is down. Nothing changed and the cookie is kept (fail closed).
- `503` when the token rotated but MySQL could not confirm the account. The response still sets the successor cookie, so a retry succeeds instead of the session being lost.

**`POST /api/auth/logout-all`** revokes every session of the caller ("sign out everywhere").

- Requires `Authorization: Bearer <access token>`. No CSRF header is needed, because browsers never attach bearer tokens automatically.
- `204`, and clears this browser's cookie. `401` without a valid token. `503` when Redis is down.

**Session lifecycle and outages.**

- The frontend keeps the access token in memory. It refreshes shortly before `expires_in`, and once on page load to restore a session.
- When refresh returns `401`, the session is over: send the user to sign in.
- When it returns `503` (`service_unavailable`, or `rate_limit_unavailable` when Redis is down before the limiter can answer), keep the user on the page and retry with backoff. The cookie is still valid, or was already replaced by the successor. If Redis stays down, users cannot refresh or log out, and must sign in again once it recovers if their session expired meanwhile.
- Access tokens keep working during a Redis outage until they expire, because they are verified without Redis.

**Email verification and password reset** (`features/auth/recovery.rs`). These routes take no cookie and need no CSRF header. They sit behind the fail-closed `auth_ip` limit, and the two that name an address also consume one `auth_account` token for it. Links are single-use, expire (`EMAIL_VERIFICATION_TTL_SECONDS`, default 24 hours; `PASSWORD_RESET_TTL_SECONDS`, default 30 minutes), are bound to one purpose, and stop working if the account's address changes or the account is closed. Requesting a new link invalidates the previous one.

- **`POST /api/auth/verify-email`** `{"token"}` redeems a verification link. `204`; an `UNVERIFIED` account becomes `ACTIVE`, and an already verified account is unchanged. `400` `invalid_token` ("this link is invalid or has expired") for an unknown, expired, reused, wrong-purpose or mismatched link; the causes are not distinguished.
- **`POST /api/auth/resend-verification`** `{"email"}` queues a new verification link when the address belongs to an unverified account.
- **`POST /api/auth/forgot-password`** `{"email"}` queues a reset link when the address belongs to an account that may sign in and has a password. An account that signs in only with Google or Microsoft is instead sent a message explaining how it signs in, never a link.
- Both address routes return `202` `{"status":"accepted"}` for **every** valid address, known or not, and whether or not mail could be queued, so neither the body nor the status reveals an account. A per-account cooldown (60 seconds for links, 15 minutes for notices a third party can trigger) stops one inbox being flooded; a suppressed request still returns `202`.
- **`POST /api/auth/reset-password`** `{"token", "password"}` sets a new password. The password must meet the signup policy (`422` otherwise, without spending the link). In order, the service checks the link without spending it, hashes the password, revokes **every** refresh session, spends the link (exactly one of several concurrent requests wins), stores the new hash together with an incremented `session_version`, and revokes sessions once more. A sign-in that read the old password but finishes after the reset gets a session with the old version, which can never be refreshed; its access token expires within `JWT_ACCESS_TOKEN_TTL_SECONDS`. `204` on success; an `UNVERIFIED` account also becomes `ACTIVE`, because receiving the link proved control of the address. `400` `invalid_token` for an unusable link. `503` when Redis or MySQL is unavailable; if Redis fails before the link is spent, the same link can be retried.

**Sign in with Google** (`features/auth/oidc/`, AUTH-08). The steps below apply to every provider; Microsoft's differences follow. OpenID Connect authorization code flow with PKCE (S256), a nonce, and a browser binding cookie. The provider is enabled only when `OAUTH_GOOGLE_*` is configured.

1. **`POST /api/auth/oauth/google/start`** `{"intent":"signin"}` requires the CSRF header, so another site cannot start a sign-in in the user's browser. It stores a single-use transaction in Redis for 10 minutes (PKCE verifier, nonce, hash of a binding value), sets the binding cookie `school_oauth` (`HttpOnly; Secure; SameSite=Lax; Path=/api/auth/oauth; Max-Age=600`), and returns `200` `{"authorization_url"}`. The frontend then navigates there. `404` for an unknown or unconfigured provider, `503` when Redis is down. The cookie is `Lax` because Google's redirect back is a cross-site navigation, on which a `Strict` cookie would not be sent.
2. **`GET /api/auth/oauth/google/callback`** takes the transaction by `state` (so a callback works once) and requires the binding cookie to match (so a callback cannot be completed in another browser). It exchanges the code server-side with the client secret and PKCE verifier, then verifies the ID token against Google's JWKS: RS256 only, a published key id, issuer (`https://accounts.google.com` or `accounts.google.com`), audience equal to the client id, `exp` and `iat` with 60 seconds of skew, the nonce, and a non-empty `sub`. Signing keys are cached for the provider's `max-age` (5 minutes to 24 hours); an unknown key id triggers at most one refetch a minute. If a refresh fails, expired keys stay in use and the next attempt waits a minute (10 seconds when no keys are cached), so a provider outage does not make every sign-in wait for a timeout.
3. **Account resolution** uses `(GOOGLE, sub)` only, never the email.
   - A linked identity signs in if the account may sign in (`UNVERIFIED` or `ACTIVE`); otherwise `account_unavailable`.
   - A new identity whose email already belongs to any account is refused with `conflict`. Nothing is linked or merged; the user signs in with their existing method and links Google from account settings.
   - Otherwise a `STUDENT` without a password is created with the identity in one transaction. It is `ACTIVE` when Google sets `email_verified`, else `UNVERIFIED`. The display name comes from the `name` claim (or the address's local part). An ID token without an email gives `email_required`.
4. The callback always answers `303 See Other` to `FRONTEND_BASE_URL/auth/callback?result=<code>` and clears the binding cookie. The URL carries only the result code, never a code, token or claim, and the response sends `Referrer-Policy: no-referrer`. A successful sign-in sets the normal refresh cookie; the frontend then calls `POST /api/auth/refresh` for an access token. Result codes: `signed_in`, `denied` (consent refused), `expired` (unknown, used or timed-out sign-in), `failed` (anything that did not verify), `conflict`, `email_required`, `account_unavailable`, `unsupported_tenant` (Microsoft only), `unavailable` (Redis or MySQL down; try again).

**Sign in with Microsoft** (AUTH-09) uses the same routes with `microsoft` in place of `google`, with these differences:

- **Tenant policy: any Microsoft account.** The flow uses the multi-tenant `common` endpoints (`{authority}/common/oauth2/v2.0/authorize` and `/token`, keys from `{authority}/common/discovery/v2.0/keys`), so personal Microsoft accounts and work or school accounts from any Entra tenant can sign in. Register the app for "Accounts in any organizational directory and personal Microsoft accounts".
- **Issuer.** A `common` token is issued by the user's own tenant. The `tid` claim must be a GUID, and `iss` must equal `{authority}/{tid}/v2.0` for that same `tid`. Personal accounts use the consumer tenant `9188040d-6c67-4c5b-b112-36a304b66dad`. The signing key must also be published for that issuer: Microsoft's shared key set includes keys for a single tenant, so the key's `issuer` (with `{tenantid}` replaced by the token's `tid`) must equal `iss`. A key without an `issuer` is refused.
- **Identity.** The account is matched by `(MICROSOFT, sub)`; `sub` is unique per user and application. The `tid` is stored in `external_identities.tenant_id`. Email, UPN and `oid` are never used as the identifier.
- **Email.** Entra does not guarantee that a work or school account's `email` claim was verified, so new Microsoft accounts start `UNVERIFIED` and confirm their address through School's own verification email. A missing `email` claim gives `email_required`.
- **Errors.** Consent refusals give `denied`. When an organization blocks the application or a guest is not allowed (`AADSTS50020`, `AADSTS50177`, `AADSTS50194`, `AADSTS90072`), the result is `unsupported_tenant`; the provider's description is only matched against these codes and is never logged or shown.

Provider codes, tokens, claims and the client secret are never logged; failures log a fixed reason label. Register the redirect URI exactly as configured, and add the frontend origin to the OAuth consent screen. CI and local tests use an in-process fake provider, never a real Google account.

**Step-up reauthentication** (`features/auth/step_up.rs`, AUTH-12). Sensitive operations (account deletion, and changing sign-in methods) need proof that the caller authenticated again within the last five minutes; a valid access token alone is not enough. Proof is a single-use marker in Redis (`app:v1:step_up:<user>`, 5 minutes), granted by:

- **`POST /api/auth/reauthenticate`** `{"password"}` with `Authorization: Bearer`. It consumes one `auth_account` token for the user and checks the account's current password with the same Argon2id work as login. `204` on success. A wrong password, an account without a password, or a closed account all give `401` `invalid_credentials`. `503` when Redis or MySQL is down.
- **A fresh provider sign-in**, for accounts that sign in with Google or Microsoft: `POST /api/auth/oauth/{provider}/start` with `{"intent":"reauthenticate"}`, a bearer token and the CSRF header. The provider is asked to authenticate the user again and to report when it did. The callback grants the marker only if the returned identity is linked to the signed-in account (`wrong_account` otherwise) and the ID token has an `auth_time` within the last five minutes. Anything else gives `fresh_login_required`: the browser can edit the authorization URL, so only the signed claim proves a fresh sign-in, and a token without it is refused. On success it redirects with `result=reauthenticated` and opens no new session.

  Both providers omit `auth_time` by default, so **enable it or accounts without a password cannot reauthenticate**:
  - **Google:** in the Google Auth Platform console, under Settings → Advanced settings, enable "Session age claims". Google requires the app to be published and verified first. Google never forces a new sign-in, so a user whose Google session is older than five minutes must sign out of Google and confirm again.
  - **Microsoft:** add `auth_time` to the ID token's optional claims (`optionalClaims.idToken`) in the app registration. `prompt=login` makes Microsoft ask for credentials again.

The operation that needs the marker spends it, so one reauthentication authorizes one sensitive operation.

**`GET /api/users/me`** (`features/users/`) returns the caller's own profile.

- Requires `Authorization: Bearer <access token>`. The user id comes only from the verified token.
- `200` with `{"id", "email", "display_name", "role", "email_verified", "created_at"}`. Role and verification are read from MySQL. Credentials and lifecycle fields are never included.
- `401` `unauthorized` for a missing, malformed, expired or wrongly signed token. Also `401` when the account no longer exists or may not sign in, so a still-valid token cannot read a closed account. `503` when MySQL is down.

**`PATCH /api/users/me`** (AUTH-11) updates the caller's own profile.

- Requires `Authorization: Bearer <access token>` and goes through `ActiveAccount`, so the account is re-read and must still be allowed to sign in. No CSRF header is needed (bearer route). The user id comes only from the token; there is no way to name another user.
- Body: `{"display_name"}`, the only editable field today. It is trimmed, 1 to 120 characters, not blank. An absent field is left unchanged, so `{}` returns the current profile.
- The request DTO is an allow-list with `deny_unknown_fields`: `role`, `email`, `account_status`, `password`, `id`, linked identities and audit fields are rejected with `422` `unknown_field`, never ignored, so mass assignment is impossible.
- The update is a single conditional statement (`WHERE id = ? AND account_status IN ('UNVERIFIED','ACTIVE')`), so an account closed between the guard and the write is not edited.
- `200` with the same body as `GET /api/users/me`, `Cache-Control: no-store`. `401` without a valid token or for a closed account, `422` for invalid values, `503` when MySQL is down.
- Changing the primary email is deliberately not supported here. It will be a separate flow that verifies the new address before replacing the current one.

**Sign-in methods and linking** (AUTH-17). A signed-in user can add a Google or Microsoft identity to their account explicitly. Accounts are never merged by email.

- **`GET /api/users/me/sign-in-methods`** (bearer, `ActiveAccount`) returns `{"password": bool, "identities": [{"provider": "google" | "microsoft", "linked_at"}]}`. Provider subjects and tenants are never returned.
- **Link.** `POST /api/auth/oauth/{provider}/start` with `{"intent":"link"}`, a bearer token, the CSRF header and a recent reauthentication, which starting the flow spends (`403` `reauthentication_required` without one). The callback links the returned identity to the signed-in account in one transaction holding the user row lock, and redirects with `linked`, or `already_linked` when it was already this account's. An identity that belongs to another account, or a second identity for a provider the account already has, gives `conflict`; nothing is moved or merged. Linking opens no new session.
- **`DELETE /api/users/me/sign-in-methods/{provider}`** (bearer, `ActiveAccount`, recent reauthentication) unlinks the account's identity for that provider. `204`; `403` `reauthentication_required`; `404` for an unknown or unlinked provider; `409` `last_sign_in_method` when it is the only way left to sign in (no password and no other identity). The check and the delete run in one transaction holding the user row lock, so concurrent unlinks cannot remove the last method.
- There is no way yet to remove a password; an account with a password always keeps a way to sign in.

**`DELETE /api/users/me`** (AUTH-12) deletes the caller's own account.

- Requires `Authorization: Bearer`, the body `{"acknowledged": true}` (anything else is `422`; the acknowledgement records that the user saw the consequences and is not proof of identity), and a step-up marker from the last five minutes. Without the marker the answer is `403` `reauthentication_required`. There is no way to name another user.
- In one MySQL transaction that locks the user row, the account becomes a tombstone: status `DELETED`, `deleted_at` and `deletion_requested_at` set, both email columns cleared (the address is free for a new signup at once), the display name replaced with "Deleted user", and the `local_credentials` and `external_identities` rows deleted. Owned courses and course memberships are kept and still reference the tombstone, so course history stays consistent. Nothing is hard-deleted.
- Then every refresh session is revoked. The response is `204` and clears the refresh cookie.
- Afterwards login cannot find the account (no email), refresh refuses it and revokes any session left, `/me` and every `ActiveAccount` route return `401`. An access token issued before deletion stays cryptographically valid until it expires (at most `JWT_ACCESS_TOKEN_TTL_SECONDS`), but every route that reads the account refuses it.
- **Retries and outages.** If Redis or MySQL is unavailable before anything changes, the answer is `503` and the marker is untouched or the account unchanged. If the session revocation fails after the transaction committed, the request still returns `204`: refresh re-reads the account and revokes its sessions on first use. Repeating the request after a successful deletion (for example after a lost response) returns `204` without a new reauthentication and repeats the revocation.
- `PENDING_DELETION` is reserved for a future grace-period workflow; self-service deletion is immediate.

**Instructor provisioning** (AUTH-16). Only users with the global `INSTRUCTOR` or `ADMIN` role may create courses. Administrators grant and revoke the instructor role below `/api/admin/users` (`features/users/admin.rs`). Every route requires the caller's **current** role to be `ADMIN`, read from MySQL; anyone else gets `403`.

- **`GET /api/admin/users?email=`** finds one live account by exact address (any letter case) and returns `{"id", "email", "display_name", "role", "email_verified"}`. `404` when there is none, `422` for an invalid address. There is no user listing or partial search.
- **`PUT /api/admin/users/{id}/instructor`** grants the role and **`DELETE /api/admin/users/{id}/instructor`** revokes it. Both return `204` and are idempotent. `404` for a missing or closed account; `409` `email_unverified` when granting to an unverified account; `409` `administrator_role` when the target is an administrator, whose role no endpoint can change.
- **Effect.** A change applies to the next request, because course creation reads the role from MySQL. The `role` in the user's access token catches up at the next refresh.
- **Revocation policy.** Revoking stops the user from creating courses. Their course memberships are untouched, so they keep teaching the courses they are an `INSTRUCTOR` member of.
- **Audit trail.** Each actual change writes one `account_role_changes` row (account, administrator, old and new role, time) in the same transaction, plus an `audit` log event with the same ids. A request that changes nothing records nothing. All audit events use the log target `backend_api::audit`, which the default `RUST_LOG` includes; keep it at `info` or lower, and route or retain it separately if you need a longer trail.
- **First administrator.** Administrators are provisioned out-of-band: sign up, verify the address, then run `UPDATE users SET role = 'ADMIN' WHERE normalized_email = '<address>';` against MySQL.

### Course API

Routes live in `crates/api/src/features/courses/` and are mounted below `/api/courses`. Every route needs `Authorization: Bearer` and re-reads the account from MySQL, so a closed account gets `401`. Responses set `Cache-Control: no-store`; times are RFC 3339 in UTC. Who may see or change a course is defined in [Course-scoped authorization](#course-scoped-authorization). Membership is the only way into a course, and a join code is the only way for a student to get one.

> **Out of scope for the LMS MVP:** course applications, waiting lists, seat limits and administrator approval of enrolments. The former application workflow was removed and must not be reintroduced. Students join a published course directly with a join code.

**Visibility.** A `DRAFT` course is visible only to its instructors. `PUBLISHED` and `ARCHIVED` courses are visible to every member; an archived course stays readable so members keep their history. Nonmembers see nothing, even of a published course: there is no public catalogue. Global administrators can open any course, which is audited.

**Pagination.** Listings take `limit` (1 to 100, default 20) and `cursor`, and return `{"items": […], "next_cursor": "…" | null}`. Pass `next_cursor` back unchanged to get the next page; `null` means the last page. Cursors are opaque and point after the last returned row, so rows added in the meantime cause no gaps or repeats. A malformed cursor is `400`, an out-of-range limit `422`.

**`GET /api/courses/mine`** lists the caller's courses, most recently joined first.

- Optional filters: `role` (`INSTRUCTOR` or `STUDENT`) and `status` (`DRAFT`, `PUBLISHED` or `ARCHIVED`). Unknown values are `400`.
- Items: `{"id", "title", "code", "term", "status", "role", "joined_at"}`, where `role` is the caller's role in that course. `code` and `term` can be `null`.
- Only memberships count, so an administrator sees the courses they belong to, not every course.

**`GET /api/courses/{id}`** returns one course: `{"id", "title", "code", "term", "description", "status", "owner": {"id", "display_name"}, "role", "can_manage", "published_at", "archived_at", "version", "created_at", "updated_at"}`. Every endpoint below returns the same body.

- `role` is `null` for an administrator who is not a member. `can_manage` is for display only; the API authorizes every operation again.
- `404` for a missing course and for one the caller may not see, with the same body.

**`POST /api/courses`** creates a course.

- The caller's current global role must be `INSTRUCTOR` or `ADMIN`; a student gets `403`. The caller becomes the owner and an `INSTRUCTOR` member in the same transaction.
- Body: `title` (required, 1 to 200 characters), `code` (1 to 32), `term` (1 to 64) and `description` (up to 10 000). Unknown fields such as `status` or `owner_user_id` are `422` `unknown_field`.
- `201` with `Location`. The course is always a `DRAFT`. `409` `duplicate_course_code` when the caller already owns a course with this code in this term.

**`PATCH /api/courses/{id}`** edits `title`, `code`, `term` or `description`. It needs a manager of the course (an instructor member, or an audited administrator).

- `version` is required: send the value from the course you loaded. If the course has changed since, the answer is `409` `stale_version` and nothing is written, so co-instructors cannot silently overwrite each other. Reload and apply the edit again.
- An omitted field stays unchanged. `null` removes `code` or `term`, and is `422` for the other fields.
- `409` `course_archived` for an archived course, `409` `duplicate_course_code` as above.

**`POST /api/courses/{id}/publish`** and **`POST /api/courses/{id}/archive`** move a course through its lifecycle; both need a manager and take no body.

- `publish` publishes a `DRAFT` or restores an `ARCHIVED` course. `archive` accepts a `DRAFT` or `PUBLISHED` course. Any other move, including repeating one, is `409` `invalid_transition`. There is no way back to `DRAFT`.
- Archiving keeps every membership and all coursework, and members can still read the course. It only stops changes.
- The status and version checks run again under the course row lock, so concurrent requests cannot both succeed.

**Join codes** are how students get into a course. A course has at most one live code, and only while it is `PUBLISHED`. All three endpoints need a manager of the course.

- **`GET /api/courses/{id}/join-code`** returns `{"join_code": {"code", "state", "expires_at", "created_at"}}`, or `{"join_code": null}` when joining is disabled. `state` is `active`, `expired`, or `unusable` (with `code: null`) when `COURSE_JOIN_CODE_KEY` has changed since the code was created.
- **`POST /api/courses/{id}/join-code`** creates a code and returns `201` with the same body. Any previous code stops working at once. Codes are never created automatically. Body: `{"expires_at"}`, an RFC 3339 time at most 365 days away; omitted means 30 days, and `null` means the code does not expire. `{}` is a valid body. `409` `course_not_published` for a draft, `409` `course_archived` for an archived course.
- **`DELETE /api/courses/{id}/join-code`** disables joining. `204`, also when there is no code. Existing members stay.
- Archiving a course deletes its code in the same transaction. Restoring the course does not bring it back.

**`POST /api/courses/join`** joins a course. Any signed-in user may call it, including one whose email address is not verified yet.

- Body: `{"code"}`. Letter case, spaces and hyphens do not matter, and `O` is read as `0`, `I` and `L` as `1`.
- `201` with `Location` and `{"course_id", "role": "STUDENT", "already_member": false}` for a new member. A caller who already is a member gets `200` with `already_member: true` and keeps their role, so retrying is safe.
- `404` `invalid_join_code` for **every** unusable code: unknown, mistyped, replaced, disabled or expired, or the course is not published. The reason is never disclosed.
- `429` over the per-user limit and `503` `rate_limit_unavailable` when Redis is down, so codes cannot be guessed during an outage. Failed and successful attempts both count.

**`GET /api/courses/{id}/members`** lists who teaches and takes a course.

- Every member may read it, also after the course is archived. Nonmembers get `404`.
- Instructors come first, then members by join time. Optional filter `role`; paginated like the other listings.
- Items: `{"user_id", "display_name", "role", "joined_at"}`. Managers of the course also get `email`; for everyone else the field is absent.
- Accounts that are deleted or awaiting deletion are left out. Their memberships stay in the database.

**`POST /api/courses/{id}/leave`** ends the caller's own membership. `204`.

- `409` `owner_must_remain` for the course owner. The owner is always an instructor, so a course can never lose its last one.
- `409` `course_archived` for an archived course, whose memberships are frozen so coursework and grades keep their context.
- `403` for an administrator who is not a member. A caller who has already left gets `404`, like any nonmember.
- A student who left can join again with a valid code. Leaving emits a `course_left` audit event.

**How codes are stored.** A code is 12 characters of Crockford base32 (60 random bits), shown as `XXXX-XXXX-XXXX`. MySQL never holds it in clear text: `course_join_codes` has an HMAC-SHA-256 digest for lookup, and the code under AES-256-GCM, bound to its course, so instructors can read it again. Both keys are derived from `COURSE_JOIN_CODE_KEY`, so a copy of the database alone reveals no code.

**Concurrency.** A redemption locks the course row shared and then reads the code again with a lock, so it cannot slip past a concurrent replacement, disabling or archiving. The membership primary key decides concurrent redemptions by one user. A generated code that collides, and a redemption that MySQL picks as a deadlock victim, are retried at most three times in total.

Joining emits `course_joined` or `join_code_rejected` audit events, and managing codes emits `join_code_created` and `join_code_disabled`. Events carry ids only, never the code.

Each successful course change emits an `audit` log event (`course_created`, `course_updated`, `course_published`, `course_archived`) with the caller and course ids, and invalidates the [course catalogue cache](#course-catalogue-cache).

### Modules and materials

All requests use a bearer token. The server resolves a material collection's course from its module ID. Only a current course `INSTRUCTOR` may write, including when the caller is a global administrator. Audited administrators may read drafts. Archiving freezes all edits and keeps previously released history readable. An archived course that was never published has no student-visible content.

| Method | Collection | Result |
| --- | --- | --- |
| GET | `/api/courses/{course_id}/modules` | `200` with `{"modules":[...]}` |
| POST | `/api/courses/{course_id}/modules` | Append a draft module, return `201` with the item |
| POST | `/api/modules/{module_id}/materials` | Append a draft material, return `201` with the item |
| PATCH | Either collection | Edit one item or reorder siblings, return `200` |
| DELETE | Either collection with `?id={item_id}&version={version}` | Delete the item, return `204` |

**Reading.** Each module has `id`, `title`, `position`, `visibility`, UTC RFC 3339 `created_at` and `updated_at`, and an ordered `materials` array. Materials have the same item fields and a `payload` instead of children. Students see only published modules and their published, available materials. Empty published modules remain visible. Student positions start at zero with no gaps. Instructors also receive each item's `version`, a root `order_token` for modules and an `order_token` on each module for its materials. JSON responses use `Cache-Control: no-store`.

**Creating.** Send `{"title":"Week 1"}` for a module. A material also requires exactly one typed payload. Examples follow.

```json
{"title":"Notes","payload":{"material_type":"TEXT","body":"Read chapters 1 and 2."}}
```

```json
{"title":"Reference","payload":{"material_type":"LINK","link_url":"https://example.org/guide"}}
```

```json
{"title":"Slides","payload":{"material_type":"FILE","file_id":"019b32bc-6db4-7000-8000-000000000001"}}
```

The server chooses IDs and positions. Titles must contain 1–200 characters after trimming and no control characters. Text preserves formatting and requires nonblank content of at most 10,000 characters. Links must be absolute HTTP(S) URLs within 2,048 characters after normalization.

**Editing and publishing.** PATCH accepts the item's `id`, its current `version` and at least one of `title`, `visibility` (`DRAFT` or `PUBLISHED`), or an entire replacement material `payload`. Omitted fields stay unchanged. Explicit nulls and unknown fields are invalid. Edits to published items go live immediately. Hiding a module preserves the publication state of its children. Item versions start at zero and advance independently on each accepted edit.

```json
{"id":"019b32bc-6db4-7000-8000-000000000002","version":0,"visibility":"PUBLISHED"}
```

**Reordering.** PATCH the parent collection with the token from GET and every sibling ID exactly once, including drafts. The response contains the new order and token. The server validates scope, locks the parent and applies both position updates in one transaction. Reordering leaves item versions unchanged. Refresh the hierarchy after creating or deleting an item to get the current token.

```json
{"ordered_ids":["019b32bc-6db4-7000-8000-000000000003","019b32bc-6db4-7000-8000-000000000002"],"order_token":"<current order_token>"}
```

**Private files.** Only the uploader may attach a new, unexpired `CLEAN` course resource belonging to this course. Co-instructors can maintain and publish a verified existing attachment. Students lose access as soon as the asset becomes ineligible. Deleting a material leaves its asset intact. A file ID grants no download access. The [file pipeline](https://github.com/thomastran117x/School/issues/90) owns uploads, scan verdicts and authorized downloads. These routes never accept a client-supplied verdict or storage key.

**Failures.** Malformed requests return `400`, missing authentication or closed accounts `401`, unauthorized edits `403`, and hidden, missing or mismatched targets `404`. Invalid fields or permutations return `422`. A `409` reports `stale_version`, `stale_order`, `course_archived`, `module_not_empty` or `file_unavailable`. Reload after a stale conflict. Remove materials before deleting their module. A database failure returns `503`.

### Authorization

Every protected route authorizes through a shared extractor in `crates/api/src/features/auth/guard.rs`. No handler parses tokens itself. User ids and roles are never taken from a request body, query or path: they come from the verified access token or from MySQL.

| Extractor | Checks | `401` | `403` | Use for |
| --- | --- | --- | --- | --- |
| `AuthenticatedPrincipal` | valid access token | missing, malformed, expired, wrong key, issuer or audience | never | any signed-in user |
| `AdminPrincipal` / `StudentPrincipal` | token, plus the token's role (exact match) | as above | role differs | role-gated reads |
| `ActiveAccount` | token, plus the account re-read through `UserService::current_user` | as above, or the account is missing, disabled, pending deletion or deleted | `require_role` fails against the **current** role | mutations and other sensitive operations |

A MySQL outage makes `ActiveAccount` return `503` `service_unavailable`.

```rust
async fn list_courses(admin: AdminPrincipal) -> … { … }

async fn publish_course(account: ActiveAccount, …) -> Result<…, AppError> {
    let admin = account.require_role(Role::Admin)?; // current role, from MySQL
    …
}
```

- **Token roles are snapshots.** A demoted admin keeps passing `AdminPrincipal`, and a disabled account keeps passing token-only guards, until the access token expires (at most `JWT_ACCESS_TOKEN_TTL_SECONDS`). Mutations must therefore use `ActiveAccount`, which sees the change on the next request. Refresh also re-reads the account, so the next access token carries the new role, or no token is issued for a closed account.
- **Roles match exactly.** An admin does not pass `StudentPrincipal`. Routes open to every signed-in user take `AuthenticatedPrincipal`, and routes open to several roles use `ActiveAccount::require_any_role`.
- **Object ownership is enforced in queries**, not only at the route. Load rows filtered by `principal.user_id()`, for example `/api/users/me` reads only the caller's row. Never accept an owner id from the client.
- **Course permissions** come from memberships, through the course guard described next, never from a global role alone.
- **No elevation path.** Signup rejects `role` and every other unknown field, and accounts are created as `STUDENT`. No endpoint assigns `ADMIN`. Only an administrator can assign the global `INSTRUCTOR` role (see "Instructor provisioning" above), and it only allows creating courses. Course-scoped instructor and student permissions come from memberships through the course guard (#117), not from global roles.

#### Course-scoped authorization

Routes with a course ID use the `CourseAccess` extractor from `features/courses/access.rs`. It needs a `{course_id}` path segment. It runs `ActiveAccount`, then reads the course and the caller's membership from MySQL in one query. The course role never comes from the request or the access token.

| Caller | Draft course | Published or archived course | `require_manager` |
| --- | --- | --- | --- |
| Course `INSTRUCTOR` | visible | visible | allowed |
| Course `STUDENT` | `404` | visible | `403` |
| Not a member, including a global `INSTRUCTOR` | `404` | `404` | `404` |
| Global `ADMIN` | visible, audited | visible, audited | allowed, audited |

```rust
async fn create_module(access: CourseAccess, …) -> Result<…, AppError> {
    if access.require_member()? != CourseRole::Instructor { return Err(AppError::Forbidden); }
    access.require_writable()?;  // 409 course_archived
    …
}
```

- **Predicates.** `require_member` (any membership), `require_student` (takes the course; instructors and administrators do not pass), `require_manager` and `require_writable`. `can_manage` answers the same question as `require_manager` without auditing, for shaping a response.
- **No existence disclosure.** A hidden course and a missing one return the same `404` `not_found`. `403` is used only when the caller can already see the course. A missing or invalid token, or a closed account, is `401` before the path is read; a malformed id is `400`; a MySQL outage is `503`.
- **Roles are per course.** A user can be an `INSTRUCTOR` in one course and a `STUDENT` in another. A course role grants nothing outside the course.
- **Administrator override.** It is the only way a global role opens a course. Each use emits an `audit` log event (`admin_course_access`, `admin_course_manage`) with the administrator and course ids. It does not make the administrator a member.
- **Recheck on write.** The guard's view can be stale by the time a write runs. Writes that depend on the course status must check it again under the course row lock.

### Identity model

`features/auth/identity` holds the SeaORM entities and value types for users, password credentials, and linked OAuth identities, plus the `IdentityStore` contract and its MySQL implementation. Handlers and services depend on the trait, so router tests run without MySQL. Its rules are described in [Identity schema](#identity-schema).

### Refresh sessions

The refresh-session store (`features/auth/refresh_store`) issues opaque 256-bit tokens and stores only their SHA-256 hash. Rotation, logout, and logout-all each run as one Lua script, so concurrent use of the same token yields at most one successor. Presenting an already-rotated token revokes its whole session family. The scripts derive family keys from stored ids, which assumes a single Redis node; a clustered deployment needs hash tags. Every Redis failure surfaces as `RefreshStoreError::Unavailable`, which callers must treat as a denial (fail closed).

### Access tokens

`features/auth/access_token` issues and verifies short-lived, stateless JWT access tokens. Verification uses only the configured public keys. `AccessTokenService` holds no datastore client, so a valid token is accepted without any Redis or MySQL lookup and keeps working during a datastore outage.

**Contract.** Tokens are compact JWS signed with **EdDSA (Ed25519)**, the only accepted algorithm.

- Header: `{"alg": "EdDSA", "typ": "at+jwt", "kid": "<JWT_SIGNING_KEY_ID>"}`.
- Claims:
  - `iss` (`JWT_ISSUER`) and `aud` (`JWT_AUDIENCE`, a single string);
  - `sub`, the user's UUID;
  - `iat` and `exp`, in Unix seconds;
  - `jti`, a random UUID;
  - `role`, `STUDENT` or `ADMIN`.

`issue(user_id, role)` must be given values read from the database, never from the request.

**Using it in handlers.** Add `principal: AuthenticatedPrincipal` as a handler argument. It reads exactly one `Authorization: Bearer <token>` header (the scheme is case-insensitive) and never reads the body, query or cookies, so a client cannot supply its own user ID or role. The principal has no public constructor. Router tests can use `AuthenticatedPrincipal::for_tests`. Every failure returns the same `401` `unauthorized` body with `WWW-Authenticate: Bearer`, so clients cannot tell which check failed. The server logs only a static reason at debug level (`access token rejected`, `reason=expired`), never the token or its claims.

**Rejected tokens.** A token is rejected when it has:

- any `alg` other than `EdDSA`, including `none`, HS256 signed with a public key, and RS256;
- a `typ` other than `at+jwt`;
- a missing or unknown `kid`, or any `crit` header;
- an invalid signature;
- a wrong `iss` or `aud`, or claims of the wrong JSON type (for example `aud` as an array);
- `exp` at or before `now - JWT_CLOCK_SKEW_SECONDS`, or `iat` after `now + JWT_CLOCK_SKEW_SECONDS`;
- a lifetime (`exp - iat`) that is not positive or exceeds 3600 seconds;
- a missing claim, a non-UUID or nil `sub`, or an unknown `role`;
- a length over 4 KiB, or anything that is not three base64url segments.

Header URLs and embedded keys (`jku`, `x5u`, `jwk`) are never used. Refresh tokens are opaque strings rather than JWTs, so one can never pass as an access token. The refresh store is never consulted for access-token validation.

**Keys.** Generate a key pair with OpenSSL:

```bash
openssl genpkey -algorithm ed25519 -outform DER -out jwt-key.der
base64 -w0 jwt-key.der                                              # JWT_SIGNING_KEY
openssl pkey -inform DER -in jwt-key.der -pubout -outform DER | base64 -w0   # public key for JWT_VERIFICATION_KEYS
```

Store the private key in your secret manager, never in the repository. `.env.example` and `compose.yaml` ship a published dev-only key (`kid` `dev-only`). Startup fails if that key is configured as the signing key or a verification key when `APP_ENV` is not `development`. Startup validation errors name the variable but never echo its value. The integration script generates a fresh key for each run.

**Key rotation.** Every replica signs with one key and accepts that key plus `JWT_VERIFICATION_KEYS`:

1. Generate a new key pair. Add `<new-kid>:<new-public>` to `JWT_VERIFICATION_KEYS` on every replica and roll out, so all replicas accept the new key before any replica signs with it.
2. Set `JWT_SIGNING_KEY_ID`/`JWT_SIGNING_KEY` to the new key, replace the new entry in `JWT_VERIFICATION_KEYS` with `<old-kid>:<old-public>`, and roll out. Tokens issued before the switch keep verifying.
3. After `JWT_ACCESS_TOKEN_TTL_SECONDS + JWT_CLOCK_SKEW_SECONDS` (at most about an hour), remove the old key.

If a key is compromised, skip the overlap: remove the key everywhere at once. Every token it signed fails immediately, and clients must use their refresh token to get a new access token.

**Limitation: no revocation before expiry.** Access tokens are deliberately stateless. A token stays valid until `exp`, even if the user logs out, is disabled or deleted, or changes role. The role in a principal is a snapshot taken when the token was issued. Exposure is bounded by `JWT_ACCESS_TOKEN_TTL_SECONDS + JWT_CLOCK_SKEW_SECONDS` (15.5 minutes by default). Sensitive operations must also check the account's current status and role in MySQL, through the `ActiveAccount` guard (see [Authorization](#authorization)). Logout and revocation act on refresh sessions, which stops any further access tokens from being issued.

The Compose OpenSearch service disables its security plugin for local development only. Do not expose it to an untrusted network or copy that setting into a production deployment.

## Migrations

The migration crate owns the authoritative MySQL schema for users, credentials, external identities, courses, memberships, join codes and [course content](#course-content-schema). Run migrations explicitly before deploying application instances that depend on the new schema. API startup never runs migrations.

All primary and foreign keys use application-generated UUIDv7 values stored as `BINARY(16)`. Application timestamps are UTC `DATETIME(6)` values. The database enforces account roles and states, the course lifecycle, per-owner course code uniqueness, course roles, unique emails, one membership per user and course, and audit-preserving foreign keys. The identity tables are described in [Identity schema](#identity-schema), courses in [Course schema](#course-schema), and memberships in [Course membership schema](#course-membership-schema).

> **Schema rewrites.** Migrations `000001_create_users`, `000002_create_external_identities`, and `000003_create_courses` were rewritten in place, and `000006_create_local_credentials` was added. The legacy application workflow was then removed: `000004_create_applications` was replaced by `000004_create_course_memberships`, and `000005_create_application_reviews` was deleted. A local database that applied the earlier versions must be rebuilt with `cargo run -p migration -- fresh`. Do this only against a disposable development database, because it drops all data.

### Identity schema

| Table | Purpose | Key constraints |
| --- | --- | --- |
| `users` | One row per account, including anonymized tombstones | `uq_users_normalized_email` (byte-exact; NULLs allowed only for `DELETED`), role `STUDENT`/`INSTRUCTOR`/`ADMIN` (default `STUDENT`), lifecycle checks below |
| `account_role_changes` | Append-only audit trail of global role changes | `old_role` and `new_role` must be valid and differ; FKs `fk_account_role_changes_user` and `fk_account_role_changes_actor` `RESTRICT` |
| `local_credentials` | Optional password credential; PK `user_id`, so at most one per user | Argon2id PHC strings only (`$argon2id$…`, `password_algorithm = 'ARGON2ID'`); FK `ON DELETE CASCADE` |
| `external_identities` | Google / Microsoft OpenID Connect identities | `UNIQUE (provider, provider_subject)` so an identity links to at most one user; `UNIQUE (user_id, provider)` so a user has at most one per provider; `provider IN ('GOOGLE','MICROSOFT')`; `tenant_id` only for `MICROSOFT`; FK `ON DELETE CASCADE` |

A user with no `local_credentials` row is OAuth-only. `users` holds no secret material. `users.session_version` (default 0) ties refresh sessions to the current password: each session stores the version it was opened with, and replacing the password increments it in the same transaction. Rust entities and value types live in `crates/api/src/features/auth/identity/`:

- `PasswordHash` accepts only Argon2id PHC strings. Its `Debug` output prints `[REDACTED]`, and it implements neither `Display` nor `Serialize`.
- No identity entity derives `Serialize`, so password hashes cannot reach responses or logs by accident.
- `NewStudentAccount` has no role field. It always inserts `STUDENT` / `UNVERIFIED`.
- `NewExternalIdentity` rejects a tenant for any provider other than Microsoft.

**Account lifecycle.** `UNVERIFIED → ACTIVE ⇄ DISABLED`, and any live state may move to `PENDING_DELETION → DELETED`. The database enforces:

- `ACTIVE` requires `email_verified_at`, and `UNVERIFIED` forbids it.
- `deletion_requested_at` is set exactly for `PENDING_DELETION` and `DELETED`.
- `deleted_at` is set exactly for `DELETED`.
- `email` and `normalized_email` are both set or both `NULL`, and may be `NULL` only for `DELETED`.
- `idx_users_deletion_queue (account_status, deletion_requested_at)` serves the cleanup job.

**Deletion and retention (AUTH-12).**

- `courses` (owner) and `course_memberships` reference `users` with `RESTRICT`, so a user with history is never hard-deleted.
- Deletion (`DELETE /api/users/me`) runs in one transaction. It sets `DELETED`, `deleted_at` and `deletion_requested_at`, clears both email columns (which frees the address for a new signup), replaces `display_name` with "Deleted user", and deletes the user's `local_credentials` and `external_identities` rows.
- Owned courses and course memberships are retained and still point to the tombstone.
- Self-service deletion always keeps the tombstone row, even for an account with no history, so there is one code path and the id is never reused. The `CASCADE` foreign keys on the auth-only tables exist for an operator hard-deleting an account that has no history.

**Roles.** No API path creates or elevates `ADMIN`. Administrators are provisioned out-of-band, and only they can grant or revoke `INSTRUCTOR`. Rolling back migration `000008` demotes every instructor to `STUDENT` and drops the audit trail. Signup must build its insert from `NewStudentAccount` and reject unknown request fields.

**Federated login and linking.**

- A login is matched only by `(provider, provider_subject)`, where the subject is the ID token's immutable `sub` claim. For Microsoft, also record `tid` in `tenant_id`. Never use email, UPN, or other mutable claims as the identifier.
- An unknown identity is never merged into an existing account by email. If its email matches an existing user, the login is refused, and the user is told to sign in with their existing method and link the provider explicitly.
- Linking is allowed only from an authenticated session after recent reauthentication.
- A user cannot unlink their last remaining sign-in method.
- `users.id` and `provider_subject` are immutable. `ON UPDATE RESTRICT` protects referenced IDs, and the Rust layer exposes no update path. Triggers are not used, because creating them on servers with binary logging requires elevated privileges.

### Course schema

A course is a learning course owned by a user, not an application-only offering. Who teaches or takes a course is recorded in [`course_memberships`](#course-membership-schema); there is no application workflow.

| Column | Type | Rules |
| --- | --- | --- |
| `id` | `BINARY(16)` | Immutable application-generated UUIDv7 |
| `owner_user_id` | `BINARY(16)` | FK `fk_courses_owner` → `users.id`, `ON UPDATE RESTRICT ON DELETE RESTRICT` |
| `title` | `VARCHAR(200)` | Required; not blank after trimming |
| `code` | `VARCHAR(32)`, case/accent-insensitive | Optional (for example `CSC101`); not blank when present |
| `term` | `VARCHAR(64)`, case/accent-insensitive | Optional (for example `Fall 2026`); not blank when present |
| `term_key` | generated, `COALESCE(term, '')` | Internal uniqueness key; never written and not mapped by the entity |
| `description` | `TEXT` | Required, may be empty; at most 10 000 characters |
| `status` | `VARCHAR(16)` | `DRAFT` (default), `PUBLISHED`, or `ARCHIVED` |
| `published_at`, `archived_at` | `DATETIME(6)` | Lifecycle timestamps, below |
| `version` | `INT UNSIGNED` | Default 0; incremented by every edit and lifecycle change to detect lost updates |
| `created_at`, `updated_at` | `DATETIME(6)` | Maintained by MySQL |

Indexes: `idx_courses_owner_status (owner_user_id, status, created_at)` serves "my courses" listings and also covers the owner FK, and `idx_courses_status_created_at (status, created_at)` serves catalogue listings by status.

**Lifecycle.** `DRAFT → PUBLISHED ⇄ ARCHIVED`. A draft may also be archived directly. A published course never returns to `DRAFT`, so it cannot disappear from its members. The database enforces:

- `PUBLISHED` requires `published_at`, and `DRAFT` forbids it. `published_at` records the first publication and is kept through archive and restore.
- `archived_at` is set exactly while the course is `ARCHIVED`, and it is cleared on restore.

**Uniqueness (`uq_courses_owner_code_term`).**

- One owner cannot have two courses with the same `code` in the same `term`.
- Comparison is case- and accent-insensitive, so `CSC101`/`csc101` and `Fall 2026`/`fall 2026` collide.
- A missing term is its own value: an owner can have one termless `MAT200`. The generated `term_key` exists because MySQL `UNIQUE` ignores `NULL`.
- Courses without a code are never constrained.
- Different owners may share a code and term, for example parallel sections.
- The rule also covers archived courses, so an archived offering keeps its code and term.

**Retention.** Publishing, archiving, and restoring are status changes only and never delete rows. A course owner is tombstoned like any other user and cannot be hard-deleted while owning courses. Future coursework and membership tables must reference `courses` with `ON DELETE RESTRICT`, so archiving keeps their history intact.

**Rust model** (`crates/api/src/features/courses/`):

- `entities::course` maps the table. It does not derive `Serialize`, and it relates to the owning `user`.
- `NewCourse` trims and bounds title, code, and term (counted in characters, with control characters rejected) and bounds the description. It always inserts `DRAFT` with a fresh UUIDv7, with no ID or status input.
- `CourseChanges` is the allow-list of editable fields, with the same rules as `NewCourse`.
- `transition_status` applies `CourseStatus::can_transition_to` and sets only `status`, `published_at`, `archived_at`, and `version`, consistent with the checks above.
- `store::update_course` and `store::change_status` apply both under the course row lock.

**Future extensions.** Application deadlines, seat capacity, and enrollment policy are intentionally absent from the initial LMS. If they are needed, add them through a forward migration, either as nullable columns or a separate enrollment-policy table, and do not revive the legacy application workflow.

### Course content schema

Migration `000011_create_course_content` adds three tables. Each row has a UUIDv7 primary key, a nonblank title of up to 200 characters, `visibility` (`DRAFT` by default or `PUBLISHED`), and database-maintained UTC `created_at` and `updated_at` timestamps. The SeaORM entities and scoped queries live in `crates/api/src/features/content/`. This migration adds no HTTP routes.

| Table | Ownership and payload | Read order |
| --- | --- | --- |
| `course_modules` | `course_id` references the course | Ascending `position` within a course |
| `course_materials` | `module_id` references the module. Each `material_type` selects exactly one payload below. | Ascending `position` within a module |
| `course_announcements` | `course_id` references the course and `author_user_id` references the original user. A nonblank plain text `body` is required. | Descending `published_at`, then descending `id` for ties |

**Ordering.** Positions start at zero, may have gaps and are unique per parent, including drafts. Each ordered table also indexes its parent ID, visibility and position. The feed index covers `(course_id, visibility, published_at, id)`.

**Payloads.** `TEXT` uses `body` (nonblank, up to 10,000 characters, also the announcement limit). `LINK` uses `link_url` (absolute HTTP or HTTPS, up to 2,048 characters). Rust parses and normalizes the URL before storage. `FILE` uses an opaque binary UUID in `file_id`. All other payload columns must be NULL. Migration `000012_course_material_assets` adds independent item versions and the course-resource portion of [#107](https://github.com/thomastran117x/School/issues/107). Apply it explicitly before deploying the content API. Two restrictive foreign keys use `file_course_id` to bind the material's module and private asset to the same course. Legacy placeholder UUIDs remain unbound drafts until explicitly replaced with a verified reference. A rollback demotes file materials to drafts and drops asset metadata and item versions. Back up the database before rollback.

The `file_assets` registry records the uploader, course, purpose, unique private object key, display name, size, detected MIME type, SHA-256 digest, expiry and timestamps. The trusted pipeline owns status values `INITIATED`, `UPLOADED`, `SCANNING`, `CLEAN`, `REJECTED` and `DELETED`. Only `CLEAN` assets with verified metadata and purpose `COURSE_MATERIAL` are eligible. The application checks eligibility during attachment, publication and student reads. Integration tests seed metadata directly in the disposable database.

**Visibility.** Reads take [course access](#course-scoped-authorization) and recheck the account and applicable membership or administrator role in the same query as the content. Instructors and audited administrators can review drafts. Students see only published modules and independently published materials inside them. A published module with no visible materials remains in the list. Draft announcements have no publication time. Published announcements require a UTC publication time and appear to students only once that time arrives. Archived courses retain released history. Archiving a course that was never published exposes no content to students.

**Retention.** All content and asset foreign keys restrict deletes and ID changes. Remove materials explicitly before deleting a module. An author leaving the course or being anonymized leaves their posts intact. Module and material writes recheck the account, course instructor membership, parent scope and course writability inside the transaction. These tables have no cascading path to submitted work or file assets. Rolling back migration `000011` drops the three content tables and their data.

### Course join code schema

`course_join_codes` holds the live join code of a course (see [Course API](#course-api)).

| Column | Type | Rules |
| --- | --- | --- |
| `course_id` | `BINARY(16)` | Primary key, so a course has at most one code; FK → `courses.id`, `RESTRICT` |
| `code_digest` | `BINARY(32)` | HMAC-SHA-256 of the code; unique (`uq_course_join_codes_digest`) |
| `nonce`, `ciphertext` | `BINARY(12)`, `VARBINARY(64)` | The code under AES-256-GCM, with the course id as associated data |
| `expires_at` | `DATETIME(6)` | `NULL` means the code does not expire |
| `created_by_user_id` | `BINARY(16)` | The manager who created it; FK → `users.id`, `RESTRICT` |
| `created_at` | `DATETIME(6)` | When it was created or last replaced |

Replacing a code overwrites the row, and disabling or archiving deletes it, so no history of old codes is kept. The audit log records who did what.

### Course membership schema

`course_memberships` records who belongs to a course and in what role. It replaces the legacy `applications` and `application_reviews` tables.

| Column | Type | Rules |
| --- | --- | --- |
| `course_id` | `BINARY(16)` | FK `fk_course_memberships_course` → `courses.id`, `ON UPDATE RESTRICT ON DELETE RESTRICT` |
| `user_id` | `BINARY(16)` | FK `fk_course_memberships_user` → `users.id`, `ON UPDATE RESTRICT ON DELETE RESTRICT` |
| `role` | `VARCHAR(16)` | `INSTRUCTOR` or `STUDENT` (`ck_course_memberships_role`); required, no default |
| `created_at` | `DATETIME(6)` | Maintained by MySQL |

The primary key `pk_course_memberships (course_id, user_id)` is the uniqueness rule: a user holds at most one role per course, so changing a role updates the row instead of adding one. There is no surrogate ID.

| Access path | Served by |
| --- | --- |
| Membership authorization (`course_id` and `user_id`) | Primary-key point lookup |
| My Courses: all, teaching, or enrolled (`user_id`, optional `role`, by `created_at`) | `idx_course_memberships_user_role_created (user_id, role, created_at)`, which also covers the user FK |
| Instructor or student roster (`course_id`, `role`, by `created_at`) | `idx_course_memberships_course_role_created (course_id, role, created_at)` |

InnoDB appends the primary key to secondary indexes, so both listings can join to `courses` or `users` without reading the membership rows.

**Course roles and global roles are distinct.** `users.role` (`STUDENT`/`INSTRUCTOR`/`ADMIN`) is an account-wide role; global `INSTRUCTOR` only allows creating courses. `course_memberships.role` applies to one course only. A globally `STUDENT` account can be the `INSTRUCTOR` of a course it owns, and an `ADMIN` has no course role unless it is a member. In Rust, `CourseRole` and `identity::Role` are separate enums with no conversion between them, and a global role change never touches memberships.

**Owner invariant.** The owner of a course always holds an `INSTRUCTOR` membership of it. The schema cannot express this rule without circular foreign keys or triggers, and the project uses neither. `features/courses/store.rs` enforces it instead:

- `create_course` inserts the course and the owner's `INSTRUCTOR` membership in one transaction. If either insert fails, nothing is written.
- `change_member_role` and `remove_member` refuse to demote or remove the owner (`OwnerMustRemainInstructor`). `remove_member` also refuses any removal from an archived course (`CourseArchived`).
- `transfer_ownership` first makes the new owner an `INSTRUCTOR`, inserting a membership or promoting a `STUDENT`, then updates `courses.owner_user_id`. The previous owner stays an `INSTRUCTOR` until removed separately.

Course writes must go through these functions. Any other path that writes `courses.owner_user_id` or the owner's membership must keep the invariant.

**Concurrency.** Every store operation that reads the owner first locks the course row with `SELECT … FOR UPDATE`, so ownership and membership changes to one course are serialized. `add_member` takes no lock: the primary key decides concurrent duplicates, exactly one insert succeeds, and the others return `AlreadyMember` whatever role they requested. Unique and foreign-key violations map to typed `MembershipError` values. Each store function returns `Result<Result<T, MembershipError>, DbErr>` so callers can run it through `DatabaseClient::run` and keep its deadline and sanitized errors.

**Retention.** Archiving and restoring a course leave its memberships untouched. A course or user that has memberships cannot be hard-deleted, and IDs cannot be changed while referenced. Account anonymization (AUTH-12) keeps the member's rows, which then point to the tombstone.

For local development, apply and inspect migrations with:

```powershell
cargo run -p migration -- generate create_example_table
cargo run -p migration -- up
cargo run -p migration -- status
cargo run -p migration -- down --num 1
```

The migration CLI reads `DATABASE_URL`, `DATABASE_TLS_MODE`, and optional `DATABASE_TLS_CA_PATH` from the environment. It applies the same secure TLS default as the API.

The production image includes the same migration executable as the workspace. After building the image, the Compose-backed equivalent of a deployment migration job is:

```powershell
docker compose up --detach --wait mysql
docker compose --profile full build api
docker compose --profile full run --rm --no-deps --entrypoint migration api up
```

For another deployment platform, run `/usr/local/bin/migration up` from the release image as a one-off job with the same database URL and TLS environment used by the API. Run only one migration job at a time and wait for it to succeed before rolling out the corresponding API release.

### Rollback and recovery

Prefer a forward corrective migration after a release has reached a shared environment. Before any rollback, take a verified database backup and roll back application instances that depend on the newer schema. `migration down --num 1` reverses only the latest migration; the initial domain migrations drop their tables and therefore destroy the data in those tables.

Use `migration reset`, `migration refresh`, and `migration fresh` only against disposable local or CI databases. MySQL commits data-definition statements implicitly. If a migration fails, inspect `migration status` and the actual schema before retrying. Do not expect API restarts to repair the schema. For an ambiguous or destructive partial failure, stop deployment and restore the verified backup or ship a reviewed corrective migration.

The migration contract test uses the isolated Compose database to exercise clean apply, idempotent reapply, constraints, index coverage, full rollback, and reapplication. `scripts/integration-test.sh` also runs the MySQL-backed course and content tests. These cover transactional creation, membership races, join codes, rosters, ownership transfer, content ordering, draft isolation, feed release times and access after a role change or removal. It then runs the course workflow end to end (`features/courses/e2e_tests.rs`) through the router on real MySQL and Redis with injected access tokens, and once more with `curl` against the running API. To run only the migration contract against an isolated disposable database, use the following command.

```bash
bash scripts/test-migrations.sh
```

## Production checklist (authentication)

- **TLS everywhere.** Serve the API and frontend over HTTPS and set `HTTP_HTTPS_ENABLED=true` for HSTS. Keep `AUTH_REFRESH_COOKIE_SECURE=true` (it can only be turned off in development). Use `SMTP_TLS=starttls` or `tls`, and `rediss://` and `DATABASE_TLS_MODE=verify_identity` for datastores.
- **CORS.** `CORS_ALLOWED_ORIGINS` lists the exact frontend origin(s), with `CORS_ALLOW_CREDENTIALS=true`. Wildcards are rejected. The frontend and API must share a registrable domain (for example `app.` and `api.` subdomains), because the refresh cookie is `SameSite=Strict`.
- **Trusted proxies.** Set `TRUSTED_PROXY_CIDRS` to exactly the load balancers and reverse proxies in front of the API, and nothing else. Otherwise every client shares the proxy's rate-limit bucket, or clients can spoof `X-Forwarded-For`.
- **Keys and secrets.** Generate a fresh `JWT_SIGNING_KEY` and `COURSE_JOIN_CODE_KEY` (the published development keys are refused outside development) and keep both, along with `SMTP_PASSWORD`, `OAUTH_*_CLIENT_SECRET` and `METRICS_BEARER_TOKEN` in a secret store, never in `.env` files checked into Git.
- **Providers.** Register `https://<api>/api/auth/oauth/google/callback` and `https://<api>/api/auth/oauth/microsoft/callback` exactly, set `FRONTEND_BASE_URL`, and list the same providers in the frontend's `NEXT_PUBLIC_OAUTH_PROVIDERS`. Register the Microsoft application for "Accounts in any organizational directory and personal Microsoft accounts". Enable the `auth_time` claim at both providers (Google: "Session age claims"; Microsoft: an ID token optional claim), or accounts without a password cannot delete themselves or change sign-in methods.
- **Mail.** Point `SMTP_*` at a real provider with SPF, DKIM and DMARC for the `MAIL_FROM` domain. Run at least one `backend-api worker` replica, and alert on the dead-letter stream (`XLEN app:v1:mail_dead_letter:stream`).
- **Redis.** Auth data (sessions, email tokens, step-up markers, OAuth transactions, the mail outbox) needs `noeviction` and AOF; see [docs/redis-operations.md](docs/redis-operations.md).
- **Regression suite.** `bash scripts/integration-test.sh` exercises signup → verify (through Mailpit) → login → refresh → replay → logout → forgot/reset → reauthenticate → delete, plus throttling, CSRF and Redis/MySQL outages, without any real OAuth or email credentials.

## Quality checks

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps --document-private-items
docker compose config --quiet
```

## Continuous integration

The GitHub Actions workflow at `.github/workflows/backend-ci.yml` runs for backend changes on pull requests and pushes, and can also be started manually. It performs these gates in order:

1. Rust formatting and strict Clippy checks.
2. Locked compile checks and a complete workspace build.
3. Unit tests for library and binary targets.
4. Docker-backed migration and integration tests against clean MySQL, Redis, and OpenSearch services.
5. A production image build and smoke test of its packaged migration CLI.

The integration suite applies, rolls back, and reapplies migrations while checking schema constraints, then verifies required-TLS MySQL connectivity, bounded queries, pool exhaustion, liveness, healthy readiness, degraded readiness while Redis or MySQL is stopped, and automatic recovery after each service restarts. Run the same suite locally from a Bash-compatible shell:

```bash
bash scripts/integration-test.sh
```

The script uses a unique Compose project name and alternate host ports by default. It always removes its own containers, network, and ephemeral test volumes when complete. Ports and `COMPOSE_PROJECT_NAME` can be overridden through environment variables when necessary.

