#!/usr/bin/env bash
# Runs the backend against real MySQL, Redis, and OpenSearch containers.

set -Eeuo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BACKEND_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
cd "${BACKEND_DIR}"

# A unique project name prevents this test from touching another Compose stack.
export COMPOSE_PROJECT_NAME="${COMPOSE_PROJECT_NAME:-rust-backend-ci-${GITHUB_RUN_ID:-$$}}"
export MYSQL_PORT="${MYSQL_PORT:-13306}"
export REDIS_PORT="${REDIS_PORT:-16379}"
export OPENSEARCH_PORT="${OPENSEARCH_PORT:-29200}"
export APP_PORT="${APP_PORT:-13000}"

export DATABASE_URL="mysql://app:app@127.0.0.1:${MYSQL_PORT}/app"
export DATABASE_ACQUIRE_TIMEOUT_MS="2000"
export DATABASE_QUERY_TIMEOUT_MS="5000"
export DATABASE_TLS_MODE="disabled"
export REDIS_TLS_MODE="disabled"
export REDIS_URL="redis://127.0.0.1:${REDIS_PORT}"
export OPENSEARCH_URL="http://127.0.0.1:${OPENSEARCH_PORT}"
export APP_HOST="127.0.0.1"
METRICS_PORT="${METRICS_PORT:-19090}"
export METRICS_ADDR="127.0.0.1:${METRICS_PORT}"
export METRICS_BEARER_TOKEN="integration-test-token"
# APP_ENV defaults to production, which refuses the published dev JWT key, so each run
# signs with a fresh ephemeral Ed25519 key.
export JWT_SIGNING_KEY_ID="integration-test"
JWT_SIGNING_KEY="$(openssl genpkey -algorithm ed25519 -outform DER | base64 | tr -d '\n\r')"
export JWT_SIGNING_KEY
export RUST_LOG="backend_api=info"
# The auth flow below signs in several times; keep its own calls under the limits.
export RATE_LIMIT_AUTH_IP_CAPACITY="60"
export RATE_LIMIT_AUTH_ACCOUNT_CAPACITY="30"

TEST_TMP_DIR="$(mktemp -d)"
API_LOG="${TEST_TMP_DIR}/backend-api.log"
RESPONSE_BODY="${TEST_TMP_DIR}/response.json"
API_PID=""

cleanup() {
    local result=$?
    trap - EXIT INT TERM

    if (( result != 0 )); then
        echo "Integration test failed; collecting diagnostics."
        docker compose ps --all || true
        docker compose logs --no-color || true
        if [[ -f "${API_LOG}" ]]; then
            echo "Backend API log:"
            sed -n '1,300p' "${API_LOG}"
        fi
    fi

    if [[ -n "${API_PID}" ]] && kill -0 "${API_PID}" 2>/dev/null; then
        kill "${API_PID}" 2>/dev/null || true
        wait "${API_PID}" 2>/dev/null || true
    fi

    docker compose down --volumes --remove-orphans || true
    rm -rf -- "${TEST_TMP_DIR}"
    exit "${result}"
}
trap cleanup EXIT INT TERM

request_status() {
    local url=$1
    curl \
        --silent \
        --show-error \
        --output "${RESPONSE_BODY}" \
        --write-out '%{http_code}' \
        "${url}" || true
}

# Scrapes the protected metrics listener into RESPONSE_BODY.
scrape_metrics() {
    curl --silent --show-error --fail         --header "Authorization: Bearer ${METRICS_BEARER_TOKEN}"         --output "${RESPONSE_BODY}"         "http://127.0.0.1:${METRICS_PORT}/metrics"
}

# POSTs a JSON body to the API. Prints the status; the body lands in RESPONSE_BODY.
# Extra arguments are passed to curl (for example --header or --cookie-jar).
post_json() {
    local path=$1
    local body=$2
    shift 2
    curl \
        --silent \
        --show-error \
        --output "${RESPONSE_BODY}" \
        --write-out '%{http_code}' \
        --header 'Content-Type: application/json' \
        --data "${body}" \
        "$@" \
        "http://127.0.0.1:${APP_PORT}${path}" || true
}

# Signs in as $signup_email. Sets ACCESS_TOKEN and REFRESH_COOKIE.
sign_in() {
    expect_status "$(post_json /api/auth/login "${login_body}" \
        --dump-header "${TEST_TMP_DIR}/login-headers")" "200" "a valid login"
    ACCESS_TOKEN="$(sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p' "${RESPONSE_BODY}")"
    REFRESH_COOKIE="$(cookie_from "${TEST_TMP_DIR}/login-headers")"
}

# Prints the `school_refresh=<token>` pair from a dumped header file.
cookie_from() {
    sed -n 's/^[Ss]et-[Cc]ookie: \(school_refresh=[^;]*\).*/\1/p' "$1" | tr -d '\r'
}

# POSTs to a cookie-authorized auth route with the CSRF header.
cookie_post() {
    local path=$1
    local cookie=$2
    shift 2
    post_json "${path}" '' --cookie "${cookie}" --header 'X-CSRF-Protection: 1' "$@"
}

# Fails the run unless `actual` equals `expected`.
expect_status() {
    local actual=$1
    local expected=$2
    local description=$3
    if [[ "${actual}" != "${expected}" ]]; then
        echo "Expected ${expected} for ${description}, got ${actual}:" >&2
        cat "${RESPONSE_BODY}" >&2 || true
        return 1
    fi
}

wait_for_status() {
    local url=$1
    local expected=$2
    local description=$3
    local attempts=${4:-60}

    for ((attempt = 1; attempt <= attempts; attempt++)); do
        if [[ "$(request_status "${url}")" == "${expected}" ]]; then
            return 0
        fi

        if [[ -n "${API_PID}" ]] && ! kill -0 "${API_PID}" 2>/dev/null; then
            echo "Backend API exited while waiting for ${description}." >&2
            return 1
        fi

        sleep 1
    done

    echo "Timed out waiting for ${description}; last response:" >&2
    cat "${RESPONSE_BODY}" >&2 || true
    return 1
}

echo "Starting integration-test datastores."
docker compose up \
    --detach \
    --wait \
    --wait-timeout 240 \
    mysql redis opensearch

echo "Checking the complete SeaORM migration lifecycle."
bash scripts/test-migrations.sh

echo "Checking course creation, membership constraints, and concurrent membership writes."
cargo test --locked -p backend-api --bin backend-api \
    features::courses::store::tests::integration:: \
    -- --ignored

echo "Checking MySQL connectivity, query deadlines, and pool exhaustion."
cargo test --locked -p backend-api --bin backend-api \
    infrastructure::database::tests::mysql_pool_enforces_tls_and_timeouts \
    -- --ignored --exact

echo "Checking Redis round trips, TTLs, and command deadlines."
cargo test --locked -p backend-api --bin backend-api \
    infrastructure::redis::tests::redis_round_trips_values_with_ttl \
    -- --ignored --exact

echo "Checking the general cache (NX, counters, JSON, atomic groups, scripts)."
cargo test --locked -p backend-api --bin backend-api \
    infrastructure::cache::tests::integration:: \
    -- --ignored

echo "Checking atomic signup writes, duplicate emails, and concurrent signups."
cargo test --locked -p backend-api --bin backend-api \
    features::auth::identity::store::tests::integration:: \
    -- --ignored

echo "Checking logout, refresh rotation, replay, concurrency, and logout-all in Redis."
cargo test --locked -p backend-api --bin backend-api \
    features::auth::service::tests::integration:: \
    -- --ignored

echo "Checking refresh-session rotation, replay, revocation, concurrency, and expiry."
cargo test --locked -p backend-api --bin backend-api \
    features::auth::refresh_store::service::tests::integration:: \
    -- --ignored

echo "Checking course cache-aside reads, invalidation, and stale-fill protection."
cargo test --locked -p backend-api --bin backend-api \
    features::courses::cache::tests::integration:: \
    -- --ignored

echo "Checking the distributed rate limiter (bursts, refill, expiry, atomicity, replicas)."
cargo test --locked -p backend-api --bin backend-api \
    middleware::rate_limit::limiter::tests::integration:: \
    -- --ignored

echo "Checking email token issuance replaces the previous link."
cargo test --locked -p backend-api --bin backend-api \
    features::auth::email_token::tests::integration:: \
    -- --ignored

echo "Checking the mail outbox consumer group (delivery, retry claims, dead letters)."
# These tests share the real outbox stream, so they run one at a time.
cargo test --locked -p backend-api --bin backend-api \
    features::mail::queue::tests::integration:: \
    -- --ignored --test-threads=1

echo "Starting the backend API."
cargo build --locked -p backend-api
./target/debug/backend-api >"${API_LOG}" 2>&1 &
API_PID=$!

wait_for_status \
    "http://127.0.0.1:${APP_PORT}/health/live" \
    "200" \
    "the liveness endpoint"
grep -q '"status":"ok"' "${RESPONSE_BODY}"

wait_for_status \
    "http://127.0.0.1:${APP_PORT}/health/ready" \
    "200" \
    "all datastores to become ready" \
    120
grep -q '"mysql":"up"' "${RESPONSE_BODY}"
grep -q '"redis":"up"' "${RESPONSE_BODY}"
grep -q '"opensearch":"up"' "${RESPONSE_BODY}"

echo "Verifying the metrics endpoint is protected and reports healthy dependencies."
unauthenticated_status="$(curl --silent --output /dev/null --write-out '%{http_code}'     "http://127.0.0.1:${METRICS_PORT}/metrics" || true)"
if [[ "${unauthenticated_status}" != "401" ]]; then
    echo "Expected 401 without a scrape token, got ${unauthenticated_status}." >&2
    exit 1
fi
if [[ "$(request_status "http://127.0.0.1:${APP_PORT}/metrics")" != "404" ]]; then
    echo "The public API port must not serve /metrics." >&2
    exit 1
fi
scrape_metrics
grep -q 'dependency_up{dependency="mysql"} 1' "${RESPONSE_BODY}"
grep -q 'dependency_up{dependency="redis"} 1' "${RESPONSE_BODY}"
grep -q 'dependency_up{dependency="opensearch"} 1' "${RESPONSE_BODY}"
grep -q 'http_requests_total{method="GET",route="/health/live",status="200"}' "${RESPONSE_BODY}"

# Authentication checks run before the general rate-limit probe exhausts this
# client's budget.
echo "Verifying signup is non-enumerating and rejects privileged fields."
signup_email="student-$(date +%s%N)@example.com"
signup_body="{\"email\":\"${signup_email}\",\"password\":\"integration password\",\"display_name\":\"Integration Student\"}"
expect_status "$(post_json /api/auth/signup "${signup_body}")" "202" "a new signup"
cp "${RESPONSE_BODY}" "${TEST_TMP_DIR}/first-signup.json"
duplicate_body="{\"email\":\"${signup_email^^}\",\"password\":\"another password\",\"display_name\":\"Duplicate\"}"
expect_status "$(post_json /api/auth/signup "${duplicate_body}")" "202" "a duplicate signup"
cmp --silent "${TEST_TMP_DIR}/first-signup.json" "${RESPONSE_BODY}"
admin_body="{\"email\":\"admin-${signup_email}\",\"password\":\"integration password\",\"display_name\":\"Admin\",\"role\":\"ADMIN\"}"
expect_status "$(post_json /api/auth/signup "${admin_body}")" "422" "a signup requesting ADMIN"
grep -q '"unknown_field"' "${RESPONSE_BODY}"

echo "Verifying login, the current-user profile, and enumeration-safe failures."
login_body="{\"email\":\"${signup_email^^}\",\"password\":\"integration password\"}"
sign_in
grep -q '"token_type":"Bearer"' "${RESPONSE_BODY}"
grep -q '"role":"STUDENT"' "${RESPONSE_BODY}"
grep -q '"email_verified":false' "${RESPONSE_BODY}"
if grep -q 'school_refresh' "${RESPONSE_BODY}"; then
    echo "The refresh token must only travel in the cookie." >&2
    exit 1
fi
grep -qi '^set-cookie: school_refresh=[A-Za-z0-9_-]\{43\};.*HttpOnly' "${TEST_TMP_DIR}/login-headers"
grep -qi '^set-cookie: .*SameSite=Strict' "${TEST_TMP_DIR}/login-headers"

me_status="$(curl --silent --output "${RESPONSE_BODY}" --write-out '%{http_code}' \
    --header "Authorization: Bearer ${ACCESS_TOKEN}" \
    "http://127.0.0.1:${APP_PORT}/api/users/me" || true)"
expect_status "${me_status}" "200" "the current-user profile"
grep -q "\"email\":\"${signup_email}\"" "${RESPONSE_BODY}"
expect_status "$(request_status "http://127.0.0.1:${APP_PORT}/api/users/me")" "401" "the profile without a token"

wrong_body="{\"email\":\"${signup_email}\",\"password\":\"wrong password\"}"
expect_status "$(post_json /api/auth/login "${wrong_body}")" "401" "a wrong password"
cp "${RESPONSE_BODY}" "${TEST_TMP_DIR}/wrong-password.json"
unknown_body="{\"email\":\"nobody-${signup_email}\",\"password\":\"integration password\"}"
expect_status "$(post_json /api/auth/login "${unknown_body}")" "401" "an unknown email"
# Identical apart from the request id.
diff <(sed 's/"request_id":"[^"]*"//' "${TEST_TMP_DIR}/wrong-password.json") \
    <(sed 's/"request_id":"[^"]*"//' "${RESPONSE_BODY}")

echo "Verifying refresh rotation, replay detection, and family revocation."
first_cookie="${REFRESH_COOKIE}"
expect_status "$(post_json /api/auth/refresh '' --cookie "${first_cookie}")" "403" "a refresh without the CSRF header"
expect_status "$(cookie_post /api/auth/refresh "${first_cookie}" \
    --dump-header "${TEST_TMP_DIR}/refresh-headers")" "200" "a refresh"
grep -q '"access_token":"' "${RESPONSE_BODY}"
second_cookie="$(cookie_from "${TEST_TMP_DIR}/refresh-headers")"
if [[ -z "${second_cookie}" || "${second_cookie}" == "${first_cookie}" ]]; then
    echo "Refresh must rotate the refresh cookie." >&2
    exit 1
fi
expect_status "$(cookie_post /api/auth/refresh "${first_cookie}" \
    --dump-header "${TEST_TMP_DIR}/replay-headers")" "401" "a replayed refresh token"
grep -qi '^set-cookie: school_refresh=;.*Max-Age=0' "${TEST_TMP_DIR}/replay-headers"
expect_status "$(cookie_post /api/auth/refresh "${second_cookie}")" "401" "the successor after a replay"

echo "Verifying logout revokes the session and clears the cookie."
sign_in
expect_status "$(post_json /api/auth/logout '' --cookie "${REFRESH_COOKIE}")" "403" "a logout without the CSRF header"
expect_status "$(cookie_post /api/auth/logout "${REFRESH_COOKIE}" \
    --dump-header "${TEST_TMP_DIR}/logout-headers")" "204" "a logout"
grep -qi '^set-cookie: school_refresh=;.*Max-Age=0' "${TEST_TMP_DIR}/logout-headers"
expect_status "$(cookie_post /api/auth/refresh "${REFRESH_COOKIE}")" "401" "a refresh after logout"

echo "Verifying logout-all revokes every session."
sign_in
phone_cookie="${REFRESH_COOKIE}"
sign_in
expect_status "$(post_json /api/auth/logout-all '' \
    --header "Authorization: Bearer ${ACCESS_TOKEN}")" "204" "logout-all"
expect_status "$(cookie_post /api/auth/refresh "${phone_cookie}")" "401" "another session after logout-all"
expect_status "$(cookie_post /api/auth/refresh "${REFRESH_COOKIE}")" "401" "this session after logout-all"

echo "Verifying the general per-IP limit returns 429 with Retry-After."
rate_limited=0
for _ in $(seq 1 400); do
    code="$(curl --silent --output /dev/null --dump-header "${TEST_TMP_DIR}/headers"         --write-out '%{http_code}' "http://127.0.0.1:${APP_PORT}/rate-limit-probe" || true)"
    if [[ "${code}" == "429" ]]; then
        rate_limited=1
        break
    fi
done
if [[ "${rate_limited}" != "1" ]]; then
    echo "Expected the general rate limit to return 429." >&2
    exit 1
fi
grep -qi '^retry-after: [1-9]' "${TEST_TMP_DIR}/headers"
scrape_metrics
grep -q 'rate_limit_decisions_total{policy="general_ip",outcome="limited"}' "${RESPONSE_BODY}"
grep -q 'rate_limiter_redis_duration_seconds_count' "${RESPONSE_BODY}"

echo "Verifying degraded readiness when Redis is unavailable."
docker compose stop redis
wait_for_status \
    "http://127.0.0.1:${APP_PORT}/health/ready" \
    "503" \
    "Redis to be reported down"
grep -q '"mysql":"up"' "${RESPONSE_BODY}"
grep -q '"redis":"down"' "${RESPONSE_BODY}"
grep -q '"opensearch":"up"' "${RESPONSE_BODY}"
scrape_metrics
grep -q 'dependency_up{dependency="redis"} 0' "${RESPONSE_BODY}"
grep -q 'dependency_probe_failures_total{dependency="redis"}' "${RESPONSE_BODY}"

echo "Verifying refresh fails closed while Redis is down."
# A well-formed but unknown token, so the store must ask Redis.
expect_status "$(cookie_post /api/auth/refresh "school_refresh=$(printf 'A%.0s' {1..43})" \
    --dump-header "${TEST_TMP_DIR}/outage-headers")" "503" "a refresh during a Redis outage"
grep -q '"service_unavailable"' "${RESPONSE_BODY}"
if grep -qi '^set-cookie:' "${TEST_TMP_DIR}/outage-headers"; then
    echo "A refresh during an outage must leave the cookie untouched." >&2
    exit 1
fi

echo "Verifying general traffic degrades to the local limiter while Redis is down."
if [[ "$(request_status "http://127.0.0.1:${APP_PORT}/rate-limit-probe")" != "404" ]]; then
    echo "Expected the local fallback to admit a request while Redis is down." >&2
    exit 1
fi
scrape_metrics
grep -q 'rate_limit_decisions_total{policy="general_ip",outcome="fallback_allowed"}' "${RESPONSE_BODY}"
grep -q 'rate_limiter_redis_errors_total{kind=' "${RESPONSE_BODY}"

echo "Verifying readiness recovery after Redis restarts."
docker compose start redis
wait_for_status \
    "http://127.0.0.1:${APP_PORT}/health/ready" \
    "200" \
    "Redis readiness to recover" \
    120
grep -q '"redis":"up"' "${RESPONSE_BODY}"
scrape_metrics
grep -q 'dependency_up{dependency="redis"} 1' "${RESPONSE_BODY}"

echo "Verifying degraded readiness when MySQL is unavailable."
docker compose stop mysql
wait_for_status \
    "http://127.0.0.1:${APP_PORT}/health/live" \
    "200" \
    "liveness to remain available while MySQL is stopped"
wait_for_status \
    "http://127.0.0.1:${APP_PORT}/health/ready" \
    "503" \
    "MySQL to be reported down"
grep -q '"mysql":"down"' "${RESPONSE_BODY}"
grep -q '"redis":"up"' "${RESPONSE_BODY}"
grep -q '"opensearch":"up"' "${RESPONSE_BODY}"

echo "Verifying readiness recovery after MySQL restarts."
docker compose start mysql
wait_for_status \
    "http://127.0.0.1:${APP_PORT}/health/ready" \
    "200" \
    "MySQL readiness to recover" \
    120
grep -q '"mysql":"up"' "${RESPONSE_BODY}"

echo "Verifying graceful shutdown on SIGTERM."
kill -TERM "${API_PID}"
shutdown_status=0
for _ in $(seq 1 30); do
    kill -0 "${API_PID}" 2>/dev/null || break
    sleep 1
done
if kill -0 "${API_PID}" 2>/dev/null; then
    echo "API did not exit within 30 seconds of SIGTERM." >&2
    exit 1
fi
wait "${API_PID}" || shutdown_status=$?
API_PID=""
if (( shutdown_status != 0 )); then
    echo "API exited with status ${shutdown_status} after SIGTERM." >&2
    exit 1
fi
grep -q 'shutdown signal received' "${API_LOG}"
grep -q 'shutdown complete' "${API_LOG}"

echo "Integration tests passed."

