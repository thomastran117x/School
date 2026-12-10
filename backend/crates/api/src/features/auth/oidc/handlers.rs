//! HTTP routes for provider sign-in, mounted below `/api/auth/oauth`.

use axum::{
    Json, Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::from_fn_with_state,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use super::{
    provider::Provider,
    service::{CallbackOutcome, CallbackParams, StartError},
    transaction::{Intent, TRANSACTION_TTL},
};
use crate::{
    error::AppError,
    extract::ValidatedJson,
    features::auth::{access_token::principal_from_headers, cookie, csrf::CsrfProtected},
    middleware::rate_limit::{RateLimiter, limit_by_ip},
    state::AppState,
};

/// Builds the provider sign-in router.
///
/// Both routes are behind the fail-closed `auth_ip` limit.
pub(crate) fn router(limiter: &RateLimiter) -> Router<AppState> {
    Router::new()
        .route("/{provider}/start", post(start))
        .route("/{provider}/callback", get(callback))
        .route_layer(from_fn_with_state(
            limiter.ip_limit(limiter.policies().auth_ip),
            limit_by_ip,
        ))
}

/// Body of `POST /api/auth/oauth/{provider}/start`.
#[derive(Deserialize, validator::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartRequest {
    /// What the sign-in is for: `signin`, or `reauthenticate` or `link` (bearer
    /// token required; `link` also needs a recent reauthentication).
    pub intent: Intent,
}

/// Body of a started sign-in.
#[derive(Serialize)]
struct StartResponse {
    /// The provider URL to send the browser to.
    authorization_url: String,
}

/// `POST /api/auth/oauth/{provider}/start`: begins a provider sign-in.
///
/// Requires the CSRF header, so another site cannot start a sign-in in this
/// browser. Returns `200 {"authorization_url"}` and sets the binding cookie;
/// `404` for an unknown or unconfigured provider; `503` when Redis is down.
async fn start(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    _csrf: CsrfProtected,
    ValidatedJson(request): ValidatedJson<StartRequest>,
) -> Result<Response, AppError> {
    let provider = Provider::from_slug(&slug).ok_or(AppError::NotFound)?;
    // Intents that act on an account take the user only from a bearer token.
    let user_id = if request.intent.requires_session() {
        Some(principal_from_headers(&headers, &state.access_tokens)?.user_id())
    } else {
        None
    };
    let started = state
        .oidc
        .start(provider, request.intent, user_id)
        .await
        .map_err(|error| match error {
            StartError::NotConfigured => AppError::NotFound,
            StartError::SessionRequired => AppError::Unauthorized,
            StartError::ReauthenticationRequired => AppError::ReauthenticationRequired,
            StartError::Unavailable => AppError::DependencyUnavailable,
        })?;
    let mut response = Json(StartResponse {
        authorization_url: started.authorization_url.into(),
    })
    .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::SET_COOKIE,
        cookie::set_oauth_binding(
            &started.binding,
            TRANSACTION_TTL,
            state.config.auth.refresh_cookie_secure,
        ),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// `GET /api/auth/oauth/{provider}/callback`: completes a provider sign-in.
///
/// Always answers `303 See Other` to `FRONTEND_BASE_URL/auth/callback?result=…`
/// (except `404` for an unconfigured provider). The URL carries only the result
/// code. The binding cookie is cleared; a successful sign-in sets the refresh
/// cookie.
async fn callback(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let provider = Provider::from_slug(&slug)
        .filter(|provider| state.oidc.is_enabled(*provider))
        .ok_or(AppError::NotFound)?;
    let frontend = state
        .config
        .frontend_base_url
        .clone()
        .ok_or(AppError::NotFound)?;
    let outcome = state
        .oidc
        .callback(
            provider,
            parse_params(query.as_deref()),
            cookie::read_oauth_binding(&headers),
        )
        .await;
    let secure = state.config.auth.refresh_cookie_secure;

    let mut target = frontend.join("/auth/callback").expect("static path joins");
    target
        .query_pairs_mut()
        .append_pair("result", outcome.code());
    let mut response = StatusCode::SEE_OTHER.into_response();
    let response_headers = response.headers_mut();
    response_headers.insert(
        header::LOCATION,
        HeaderValue::from_str(target.as_str()).expect("a parsed URL is a valid header"),
    );
    response_headers.append(header::SET_COOKIE, cookie::clear_oauth_binding(secure));
    if let CallbackOutcome::SignedIn(session) = &outcome {
        response_headers.append(
            header::SET_COOKIE,
            cookie::set_refresh(&session.token, session.expires_in, secure),
        );
    }
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response_headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(response)
}

/// Reads `code`, `state` and `error`; repeated parameters make the value unusable.
fn parse_params(query: Option<&str>) -> CallbackParams {
    let mut params = CallbackParams::default();
    let mut seen = std::collections::HashSet::new();
    for (name, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let slot = match name.as_ref() {
            "code" => &mut params.code,
            "state" => &mut params.state,
            "error" => &mut params.error,
            "error_description" => &mut params.error_description,
            _ => continue,
        };
        *slot = if seen.insert(name.clone().into_owned()) {
            Some(value.into_owned())
        } else {
            None
        };
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicated_parameters_are_discarded() {
        let params = parse_params(Some("code=a&state=s&code=b&scope=openid"));
        assert_eq!(params.code, None);
        assert_eq!(params.state.as_deref(), Some("s"));
        let params = parse_params(Some("error=access_denied&state=s"));
        assert_eq!(params.error.as_deref(), Some("access_denied"));
        assert!(parse_params(None).state.is_none());
    }
}
