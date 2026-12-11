//! Server-side calls to the provider: code exchange and signing keys.
//!
//! Requests have a short timeout and never follow redirects. Outside development
//! only HTTPS is allowed. Response bodies and provider error text are never logged.

use std::{collections::HashMap, time::Duration};

use jsonwebtoken::DecodingKey;
use serde::Deserialize;
use tokio::{sync::Mutex, time::Instant};
use url::Url;

use crate::config::OidcClientSettings;

/// Timeout for one request to a provider.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Largest response accepted from a provider.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// JWKS lifetime when the provider sends no usable `Cache-Control: max-age`.
const DEFAULT_JWKS_TTL: Duration = Duration::from_secs(60 * 60);
/// Bounds applied to a provider's `max-age`.
const MIN_JWKS_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_JWKS_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Minimum time between two fetches while keys are cached, whether the first one
/// succeeded or failed.
const REFETCH_INTERVAL: Duration = Duration::from_secs(60);
/// Minimum time after a failed fetch when no keys are cached. Shorter, because
/// nobody can sign in until a fetch succeeds.
const EMPTY_RETRY_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Why a provider call failed. Only this label is logged.
pub(crate) enum ProviderCallError {
    /// The provider could not be reached or timed out.
    Unreachable,
    /// The provider answered with an error status.
    Rejected(u16),
    /// The response was too large or not the expected JSON.
    Malformed,
}

impl ProviderCallError {
    /// A fixed label for logs.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Rejected(_) => "rejected",
            Self::Malformed => "malformed",
        }
    }
}

#[derive(Clone)]
/// A published key that verifies ID tokens.
pub(crate) struct SigningKey {
    /// The RSA public key.
    pub decoding: DecodingKey,
    /// The JWK's `issuer` member, when the provider publishes one. Microsoft uses it
    /// to say which tenant's tokens the key may sign.
    pub issuer: Option<String>,
}

#[derive(Clone)]
/// HTTP client for provider endpoints.
pub(crate) struct OidcHttp {
    client: reqwest::Client,
}

impl OidcHttp {
    /// Builds the client. `allow_http` is true only in development and tests.
    ///
    /// # Panics
    ///
    /// Panics if the TLS backend cannot be initialized, which is a deployment
    /// error rather than a runtime condition.
    pub(crate) fn new(allow_http: bool) -> Self {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .https_only(!allow_http)
            .build()
            .expect("the HTTP client's TLS backend initializes");
        Self { client }
    }

    /// Exchanges an authorization code for an ID token.
    pub(crate) async fn exchange_code(
        &self,
        settings: &OidcClientSettings,
        code: &str,
        verifier: &str,
    ) -> Result<String, ProviderCallError> {
        #[derive(Deserialize)]
        struct TokenResponse {
            id_token: String,
        }
        let response = self
            .client
            .post(settings.token_url.clone())
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", settings.redirect_uri.as_str()),
                ("client_id", settings.client_id.as_str()),
                ("client_secret", settings.client_secret.as_str()),
                ("code_verifier", verifier),
            ])
            .send()
            .await
            .map_err(|_| ProviderCallError::Unreachable)?;
        let body: TokenResponse = read_json(response).await?;
        Ok(body.id_token)
    }

    /// Fetches the provider's RS256 signing keys and how long to keep them.
    pub(crate) async fn fetch_jwks(
        &self,
        url: &Url,
    ) -> Result<(HashMap<String, SigningKey>, Duration), ProviderCallError> {
        #[derive(Deserialize)]
        struct Jwks {
            keys: Vec<Jwk>,
        }
        #[derive(Deserialize)]
        struct Jwk {
            kty: String,
            kid: Option<String>,
            #[serde(rename = "use")]
            usage: Option<String>,
            alg: Option<String>,
            n: Option<String>,
            e: Option<String>,
            issuer: Option<String>,
        }
        let response = self
            .client
            .get(url.clone())
            .send()
            .await
            .map_err(|_| ProviderCallError::Unreachable)?;
        let ttl = response
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok())
            .and_then(max_age)
            .map_or(DEFAULT_JWKS_TTL, |ttl| {
                ttl.clamp(MIN_JWKS_TTL, MAX_JWKS_TTL)
            });
        let jwks: Jwks = read_json(response).await?;
        let keys = jwks
            .keys
            .into_iter()
            .filter(|key| key.kty == "RSA")
            .filter(|key| key.usage.as_deref().is_none_or(|usage| usage == "sig"))
            .filter(|key| key.alg.as_deref().is_none_or(|alg| alg == "RS256"))
            .filter_map(|key| {
                let decoding =
                    DecodingKey::from_rsa_components(key.n.as_deref()?, key.e.as_deref()?).ok()?;
                Some((
                    key.kid?,
                    SigningKey {
                        decoding,
                        issuer: key.issuer,
                    },
                ))
            })
            .collect();
        Ok((keys, ttl))
    }
}

/// Reads a bounded JSON body from a successful response.
async fn read_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, ProviderCallError> {
    let status = response.status();
    if !status.is_success() {
        return Err(ProviderCallError::Rejected(status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(ProviderCallError::Malformed);
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| ProviderCallError::Unreachable)?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(ProviderCallError::Malformed);
    }
    serde_json::from_slice(&bytes).map_err(|_| ProviderCallError::Malformed)
}

/// Extracts `max-age` from a `Cache-Control` header.
fn max_age(header: &str) -> Option<Duration> {
    header.split(',').find_map(|directive| {
        directive
            .trim()
            .strip_prefix("max-age=")
            .and_then(|seconds| seconds.trim().parse().ok())
            .map(Duration::from_secs)
    })
}

/// The cached signing keys of one provider.
struct KeySet {
    keys: HashMap<String, SigningKey>,
    expires: Option<Instant>,
    /// No fetch may start before this time; `None` before the first one.
    next_fetch: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Why no key was found for a token.
pub(crate) enum KeyLookupError {
    /// The key id is not published, even after a refetch.
    UnknownKey,
    /// The key set could not be fetched, now or moments ago, and none is cached.
    Unavailable,
}

/// In-memory JWKS cache with bounded refetching.
///
/// Keys are cached for the provider's `max-age` (5 minutes to 24 hours). An
/// unknown key id triggers at most one refetch per minute, which picks up key
/// rotation without letting forged `kid` values hammer the provider.
///
/// Callers wait for each other while one fetches, so a provider outage must not make
/// each of them time out in turn. A failed fetch is therefore not repeated for a
/// minute (10 seconds with nothing cached): meanwhile expired keys stay usable, and
/// without any the lookup fails at once.
pub(crate) struct JwksCache {
    http: OidcHttp,
    url: Url,
    state: Mutex<KeySet>,
}

impl JwksCache {
    /// Creates an empty cache for the key set at `url`.
    pub(crate) fn new(http: OidcHttp, url: Url) -> Self {
        Self {
            http,
            url,
            state: Mutex::new(KeySet {
                keys: HashMap::new(),
                expires: None,
                next_fetch: None,
            }),
        }
    }

    /// Returns the verification key for `kid`.
    pub(crate) async fn key(&self, kid: &str) -> Result<SigningKey, KeyLookupError> {
        let mut set = self.state.lock().await;
        let fresh = set.expires.is_some_and(|expires| Instant::now() < expires);
        if fresh && let Some(key) = set.keys.get(kid) {
            return Ok(key.clone());
        }
        // Every cache lifetime exceeds the interval, so an expired set is refreshed
        // without delay unless the last attempt failed.
        if set.next_fetch.is_none_or(|next| Instant::now() >= next) {
            let fetched = self.http.fetch_jwks(&self.url).await;
            // Measured from the end of the attempt, which may have been a timeout.
            let now = Instant::now();
            set.next_fetch = Some(now + REFETCH_INTERVAL);
            match fetched {
                Ok((keys, ttl)) => {
                    set.keys = keys;
                    set.expires = Some(now + ttl);
                }
                Err(error) => {
                    tracing::warn!(
                        error = error.label(),
                        "could not fetch provider signing keys"
                    );
                    if set.keys.is_empty() {
                        set.next_fetch = Some(now + EMPTY_RETRY_INTERVAL);
                    }
                }
            }
        }
        if set.keys.is_empty() {
            return Err(KeyLookupError::Unavailable);
        }
        set.keys.get(kid).cloned().ok_or(KeyLookupError::UnknownKey)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::get};

    use super::{super::test_keys, *};

    /// A key-set endpoint that can be taken down and counts its requests.
    #[derive(Clone, Default)]
    struct Endpoint {
        down: Arc<AtomicBool>,
        hits: Arc<AtomicUsize>,
    }

    impl Endpoint {
        async fn cache(&self) -> JwksCache {
            let endpoint = self.clone();
            let app = Router::new().route(
                "/jwks",
                get(move || async move {
                    endpoint.hits.fetch_add(1, Ordering::SeqCst);
                    if endpoint.down.load(Ordering::SeqCst) {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    Json(serde_json::json!({"keys": [{
                        "kty": "RSA", "use": "sig", "alg": "RS256", "kid": "primary",
                        "n": test_keys::PRIMARY_MODULUS, "e": test_keys::EXPONENT,
                    }]}))
                    .into_response()
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let url = Url::parse(&format!("http://{address}/jwks")).unwrap();
            JwksCache::new(OidcHttp::new(true), url)
        }

        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
    }

    #[tokio::test]
    async fn an_outage_after_expiry_is_probed_once_and_serves_cached_keys() {
        let endpoint = Endpoint::default();
        let cache = endpoint.cache().await;
        assert!(cache.key("primary").await.is_ok());

        // The set expires during an outage, long after the last fetch.
        endpoint.down.store(true, Ordering::SeqCst);
        {
            let mut set = cache.state.lock().await;
            set.expires = Some(Instant::now());
            set.next_fetch = Some(Instant::now());
        }
        for _ in 0..3 {
            assert!(cache.key("primary").await.is_ok());
        }
        assert_eq!(endpoint.hits(), 2, "one fetch, then one failed refresh");

        // After the interval the refresh is tried again and succeeds.
        endpoint.down.store(false, Ordering::SeqCst);
        cache.state.lock().await.next_fetch = Some(Instant::now());
        assert!(cache.key("primary").await.is_ok());
        assert!(cache.key("primary").await.is_ok());
        assert_eq!(endpoint.hits(), 3);
    }

    #[tokio::test]
    async fn an_outage_with_nothing_cached_fails_fast_and_retries_soon() {
        let endpoint = Endpoint::default();
        endpoint.down.store(true, Ordering::SeqCst);
        let cache = endpoint.cache().await;
        for _ in 0..3 {
            assert_eq!(
                cache.key("primary").await.err(),
                Some(KeyLookupError::Unavailable)
            );
        }
        assert_eq!(endpoint.hits(), 1);
        let next = cache.state.lock().await.next_fetch.unwrap();
        assert!(next <= Instant::now() + EMPTY_RETRY_INTERVAL);

        endpoint.down.store(false, Ordering::SeqCst);
        cache.state.lock().await.next_fetch = Some(Instant::now());
        assert!(cache.key("primary").await.is_ok());
    }

    #[test]
    fn reads_max_age_from_cache_control() {
        assert_eq!(
            max_age("public, max-age=19905, must-revalidate"),
            Some(Duration::from_secs(19_905))
        );
        assert_eq!(max_age("no-cache"), None);
        assert_eq!(max_age("max-age=abc"), None);
    }
}
