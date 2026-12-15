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
export MAILPIT_SMTP_PORT="${MAILPIT_SMTP_PORT:-11025}"
export MAILPIT_UI_PORT="${MAILPIT_UI_PORT:-18025}"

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
# The published development join-code key is refused in production mode too.
COURSE_JOIN_CODE_KEY="$(openssl rand -base64 32 | tr -d '\n\r')"
export COURSE_JOIN_CODE_KEY
export RUST_LOG="backend_api=info"
# The auth flow below signs in several times; keep its own calls under the limits.
export RATE_LIMIT_AUTH_IP_CAPACITY="60"
export RATE_LIMIT_AUTH_ACCOUNT_CAPACITY="30"
# Email-link routes run several times per flow; the per-address email limit keeps
# its default (3) so the throttling check below can reach it.
export RATE_LIMIT_AUTH_RECOVERY_IP_CAPACITY="60"

TEST_TMP_DIR="$(mktemp -d)"
API_LOG="${TEST_TMP_DIR}/backend-api.log"
WORKER_LOG="${TEST_TMP_DIR}/mail-worker.log"
RESPONSE_BODY="${TEST_TMP_DIR}/response.json"
API_PID=""
WORKER_PID=""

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
        if [[ -f "${WORKER_LOG}" ]]; then
            echo "Mail worker log:"
            sed -n '1,200p' "${WORKER_LOG}"
        fi
    fi

    if [[ -n "${WORKER_PID}" ]] && kill -0 "${WORKER_PID}" 2>/dev/null; then
        kill "${WORKER_PID}" 2>/dev/null || true
        wait "${WORKER_PID}" 2>/dev/null || true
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
    mysql redis opensearch mailpit

echo "Checking the complete SeaORM migration lifecycle."
bash scripts/test-migrations.sh

echo "Checking course creation, membership constraints, and concurrent membership writes."
cargo test --locked -p backend-api --bin backend-api \
    features::courses::store::tests::integration:: \
    -- --ignored

echo "Checking ordered course content, membership and publication visibility."
cargo test --locked -p backend-api --bin backend-api \
    features::content::integration:: \
    -- --ignored

echo "Checking the course workflow end to end (create, publish, join, roster, leave)."
cargo test --locked -p backend-api --bin backend-api \
    features::courses::e2e_tests:: \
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

echo "Checking single-use step-up markers."
cargo test --locked -p backend-api --bin backend-api \
    features::auth::step_up::tests::integration:: \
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

echo "Starting the mail worker against Mailpit."
# Plain-text SMTP to the local sink is accepted only in development mode.
APP_ENV=development SMTP_HOST=127.0.0.1 SMTP_PORT="${MAILPIT_SMTP_PORT}" SMTP_TLS=none MAIL_FROM='School <no-reply@school.test>' FRONTEND_BASE_URL=http://localhost:3040 ./target/debug/backend-api worker >"${WORKER_LOG}" 2>&1 &
WORKER_PID=$!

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

echo "Verifying email verification and password reset through the mail worker and Mailpit."
# Prints the newest token for `path` (verify-email or reset-password) mailed to
# `email`, waiting for the worker to deliver it. Prints nothing on timeout.
mailed_token() {
    local email=$1
    local path=$2
    local id token
    for _ in $(seq 1 60); do
        curl --silent --get --data-urlencode "query=to:${email}" --output "${TEST_TMP_DIR}/mailpit-search.json" "http://127.0.0.1:${MAILPIT_UI_PORT}/api/v1/search" || true
        for id in $(grep -o '"ID":"[^"]*"' "${TEST_TMP_DIR}/mailpit-search.json" 2>/dev/null | cut -d'"' -f4); do
            token="$(curl --silent "http://127.0.0.1:${MAILPIT_UI_PORT}/api/v1/message/${id}" | grep -o "${path}#token=[A-Za-z0-9_-]\{43\}" | head -n 1 | cut -d= -f2)"
            if [[ -n "${token}" ]]; then
                echo "${token}"
                return 0
            fi
        done
        sleep 1
    done
}

# Counts messages to `email` whose subject contains `subject`.
mail_count() {
    curl --silent --get --data-urlencode "query=to:$1 subject:\"$2\"" "http://127.0.0.1:${MAILPIT_UI_PORT}/api/v1/search" | grep -o '"messages_count":[0-9]*' | cut -d: -f2
}

verify_token="$(mailed_token "${signup_email}" verify-email)"
if [[ -z "${verify_token}" ]]; then
    echo "The signup verification link was not delivered." >&2
    exit 1
fi
if [[ "$(mail_count "${signup_email}" "already have a School account")" != "1" ]]; then
    echo "The duplicate signup should notify the existing owner once." >&2
    exit 1
fi
expect_status "$(post_json /api/auth/verify-email "{\"token\":\"${verify_token}\"}")" "204" "a verification link"
expect_status "$(post_json /api/auth/verify-email "{\"token\":\"${verify_token}\"}")" "400" "a reused verification link"
grep -q '"invalid_token"' "${RESPONSE_BODY}"
sign_in
grep -q '"email_verified":true' "${RESPONSE_BODY}"
before_reset_cookie="${REFRESH_COOKIE}"

expect_status "$(post_json /api/auth/forgot-password "{\"email\":\"${signup_email}\"}")" "202" "a reset request"
cp "${RESPONSE_BODY}" "${TEST_TMP_DIR}/forgot-known.json"
expect_status "$(post_json /api/auth/forgot-password "{\"email\":\"nobody-${signup_email}\"}")" "202" "a reset request for an unknown address"
cmp --silent "${TEST_TMP_DIR}/forgot-known.json" "${RESPONSE_BODY}"
reset_token="$(mailed_token "${signup_email}" reset-password)"
if [[ -z "${reset_token}" ]]; then
    echo "The password-reset link was not delivered." >&2
    exit 1
fi
expect_status "$(post_json /api/auth/reset-password "{\"token\":\"${reset_token}\",\"password\":\"short\"}")" "422" "a reset to a weak password"
expect_status "$(post_json /api/auth/reset-password "{\"token\":\"${reset_token}\",\"password\":\"a different integration password\"}")" "204" "a password reset"
expect_status "$(post_json /api/auth/reset-password "{\"token\":\"${reset_token}\",\"password\":\"yet another long password\"}")" "400" "a reused reset link"
expect_status "$(cookie_post /api/auth/refresh "${before_reset_cookie}")" "401" "a session from before the reset"
expect_status "$(post_json /api/auth/login "${login_body}")" "401" "the old password after a reset"
login_body="{\"email\":\"${signup_email}\",\"password\":\"a different integration password\"}"
sign_in

echo "Verifying step-up reauthentication and account deletion."
# DELETEs /api/users/me with a JSON body and the current access token.
delete_me() {
    curl --silent --show-error --output "${RESPONSE_BODY}" --write-out '%{http_code}' --request DELETE --header 'Content-Type: application/json' --header "Authorization: Bearer ${ACCESS_TOKEN}" --data "$1" "http://127.0.0.1:${APP_PORT}/api/users/me" || true
}
reauthenticate() {
    post_json /api/auth/reauthenticate "{\"password\":\"$1\"}" --header "Authorization: Bearer ${ACCESS_TOKEN}"
}
survivor_login_body="${login_body}"
delete_email="leaver-$(date +%s%N)@example.com"
expect_status "$(post_json /api/auth/signup "{\"email\":\"${delete_email}\",\"password\":\"leaving password here\",\"display_name\":\"Leaver\"}")" "202" "a signup to delete"
login_body="{\"email\":\"${delete_email}\",\"password\":\"leaving password here\"}"
sign_in
deleted_cookie="${REFRESH_COOKIE}"
expect_status "$(delete_me '{"acknowledged":true}')" "403" "a deletion without reauthentication"
grep -q '"reauthentication_required"' "${RESPONSE_BODY}"
expect_status "$(reauthenticate 'not the password')" "401" "a wrong reauthentication password"
expect_status "$(reauthenticate 'leaving password here')" "204" "a reauthentication"
expect_status "$(delete_me '{"acknowledged":false}')" "422" "a deletion without acknowledgement"
expect_status "$(delete_me '{"acknowledged":true}')" "204" "account deletion"
expect_status "$(delete_me '{"acknowledged":true}')" "204" "a repeated deletion"
expect_status "$(post_json /api/auth/login "${login_body}")" "401" "a login after deletion"
me_status="$(curl --silent --output "${RESPONSE_BODY}" --write-out '%{http_code}' --header "Authorization: Bearer ${ACCESS_TOKEN}" "http://127.0.0.1:${APP_PORT}/api/users/me" || true)"
expect_status "${me_status}" "401" "the profile of a deleted account"
expect_status "$(cookie_post /api/auth/refresh "${deleted_cookie}")" "401" "a refresh after deletion"
expect_status "$(post_json /api/auth/signup "{\"email\":\"${delete_email}\",\"password\":\"a fresh start password\",\"display_name\":\"Again\"}")" "202" "a signup reusing the freed address"
login_body="${survivor_login_body}"
sign_in

echo "Verifying the course workflow against the running API."
# Sends a request with the bearer token in $1. The JSON body is optional.
as_user() {
    local token=$1
    local method=$2
    local path=$3
    local body=${4:-}
    local data=()
    if [[ -n "${body}" ]]; then
        data=(--header 'Content-Type: application/json' --data "${body}")
    fi
    curl --silent --show-error --output "${RESPONSE_BODY}" --write-out '%{http_code}' \
        --request "${method}" --header "Authorization: Bearer ${token}" "${data[@]}" \
        "http://127.0.0.1:${APP_PORT}${path}" || true
}
# Prints the first string value of field $1 in the last response.
field() {
    grep -o "\"$1\":\"[^\"]*\"" "${RESPONSE_BODY}" | head -n 1 | cut -d'"' -f4
}
mysql_exec() {
    docker compose exec -T --env "MYSQL_PWD=${MYSQL_PASSWORD:-app}" mysql mysql \
        --user="${MYSQL_USER:-app}" --database="${MYSQL_DATABASE:-app}" --execute "$1"
}
# Signs up and signs in a fresh account. Sets ACCESS_TOKEN.
new_session() {
    expect_status "$(post_json /api/auth/signup "{\"email\":\"$1\",\"password\":\"course workflow password\",\"display_name\":\"Workflow\"}")" "202" "a workflow signup"
    login_body="{\"email\":\"$1\",\"password\":\"course workflow password\"}"
    sign_in
}

teacher_token="${ACCESS_TOKEN}"
admin_email="course-admin-$(date +%s%N)@example.com"
new_session "${admin_email}"
admin_token="${ACCESS_TOKEN}"
new_session "course-student-$(date +%s%N)@example.com"
student_token="${ACCESS_TOKEN}"

expect_status "$(as_user "${teacher_token}" POST /api/courses '{"title":"Too early"}')" "403" "a course by a user without the instructor role"
# Administrators are provisioned out-of-band, as documented in the README.
mysql_exec "UPDATE users SET role = 'ADMIN', account_status = 'ACTIVE', email_verified_at = CURRENT_TIMESTAMP(6) WHERE normalized_email = '${admin_email}';"
expect_status "$(as_user "${admin_token}" GET "/api/admin/users?email=${signup_email}")" "200" "an administrator looking up the teacher"
teacher_id="$(field id)"
expect_status "$(as_user "${student_token}" PUT "/api/admin/users/${teacher_id}/instructor")" "403" "a student granting the instructor role"
expect_status "$(as_user "${admin_token}" PUT "/api/admin/users/${teacher_id}/instructor")" "204" "an administrator granting the instructor role"

expect_status "$(as_user "${teacher_token}" POST /api/courses '{"title":"Integration Course"}')" "201" "a course by an instructor"
grep -q '"status":"DRAFT"' "${RESPONSE_BODY}"
course_path="/api/courses/$(field id)"
expect_status "$(as_user "${teacher_token}" POST "${course_path}/publish")" "200" "publishing the course"
expect_status "$(as_user "${teacher_token}" POST "${course_path}/join-code" '{}')" "201" "creating a join code"
join_body="{\"code\":\"$(field code)\"}"
expect_status "$(as_user "${student_token}" GET "${course_path}")" "404" "the course before joining"
expect_status "$(as_user "${student_token}" POST /api/courses/join "${join_body}")" "201" "joining with the code"
expect_status "$(as_user "${student_token}" POST /api/courses/join "${join_body}")" "200" "joining again"
expect_status "$(as_user "${student_token}" GET /api/courses/mine)" "200" "the student's courses"
grep -q '"title":"Integration Course"' "${RESPONSE_BODY}"
expect_status "$(as_user "${student_token}" GET "${course_path}/members")" "200" "the roster"
if grep -q '@example.com' "${RESPONSE_BODY}"; then
    echo "Students must not see email addresses in the roster." >&2
    exit 1
fi
expect_status "$(as_user "${student_token}" POST "${course_path}/leave")" "204" "leaving the course"
expect_status "$(as_user "${teacher_token}" POST "${course_path}/archive")" "200" "archiving the course"
expect_status "$(as_user "${student_token}" POST /api/courses/join "${join_body}")" "404" "joining an archived course"
grep -q '"invalid_join_code"' "${RESPONSE_BODY}"
if grep -q "$(cut -d'"' -f4 <<<"${join_body}")" "${API_LOG}"; then
    echo "Join codes must never be logged." >&2
    exit 1
fi
grep -q 'course_joined' "${API_LOG}"
login_body="${survivor_login_body}"
ACCESS_TOKEN="${teacher_token}"

echo "Verifying the per-address email limit throttles reset requests."
throttled_email="throttled-$(date +%s%N)@example.com"
for attempt in 1 2 3; do
    expect_status "$(post_json /api/auth/forgot-password "{\"email\":\"${throttled_email}\"}")" "202" "reset request ${attempt}"
done
expect_status "$(post_json /api/auth/forgot-password "{\"email\":\"${throttled_email}\"}" \
    --dump-header "${TEST_TMP_DIR}/email-limit-headers")" "429" "a fourth reset request for one address"
grep -qi '^retry-after: [1-9]' "${TEST_TMP_DIR}/email-limit-headers"
expect_status "$(post_json /api/auth/forgot-password '{"email":"someone-else@example.com"}')" "202" "another address is unaffected"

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
# The refresh limiter fails closed before the session store is asked.
grep -q '"rate_limit_unavailable"' "${RESPONSE_BODY}"
grep -qi '^retry-after: [1-9]' "${TEST_TMP_DIR}/outage-headers"
if grep -qi '^set-cookie:' "${TEST_TMP_DIR}/outage-headers"; then
    echo "A refresh during an outage must leave the cookie untouched." >&2
    exit 1
fi

echo "Verifying recovery and step-up routes fail closed while Redis is down."
expect_status "$(post_json /api/auth/forgot-password '{"email":"outage@example.com"}')" "503" "a reset request during a Redis outage"
grep -q '"rate_limit_unavailable"' "${RESPONSE_BODY}"
expect_status "$(post_json /api/auth/verify-email "{\"token\":\"$(printf 'A%.0s' {1..43})\"}")" "503" "a verification during a Redis outage"
expect_status "$(post_json /api/auth/reauthenticate '{"password":"x"}' --header "Authorization: Bearer ${ACCESS_TOKEN}")" "503" "a reauthentication during a Redis outage"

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

