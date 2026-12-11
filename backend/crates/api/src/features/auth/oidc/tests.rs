//! OpenID Connect tests against an in-process fake identity provider.
//!
//! The fake serves a token endpoint and a JWKS on `127.0.0.1:0`. Tests play the
//! browser: they start a sign-in, "authorize" at the fake (which records the PKCE
//! challenge and nonce from the authorization URL and returns a code), then call
//! back. No real provider or credential is involved.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    Form, Json, Router,
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use jsonwebtoken::{EncodingKey, Header};
use serde_json::{Value, json};
use tower::ServiceExt;
use url::Url;

use super::{
    client::OidcHttp,
    provider::Provider,
    service::{CallbackOutcome, CallbackParams, DefaultOidcService, OidcService},
    test_keys,
    transaction::{Intent, pkce_challenge, tests::FakeTransactions},
};
use crate::{
    app,
    config::{OAuthSettings, OidcClientSettings},
    features::auth::{
        identity::{AccountStatus, IdentityProvider, Role},
        service::tests::{FakeIdentityStore, FakeSessions},
        step_up::tests::FakeStepUps,
    },
    state::test_support,
};

const CLIENT_ID: &str = "test-client";
const CLIENT_SECRET: &str = "test-secret";
/// Microsoft's tenant for personal accounts.
const PERSONAL_TENANT: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";
const REDIRECT_URI: &str = "http://127.0.0.1/api/auth/oauth/google/callback";

/// A code the fake issued, waiting for its token request.
struct Grant {
    challenge: String,
    claims: Value,
}

#[derive(Default)]
struct IdpState {
    /// The fake's own origin, used in the keys' `issuer`.
    origin: OnceLock<String>,
    grants: Mutex<HashMap<String, Grant>>,
    jwks_hits: AtomicUsize,
    token_hits: AtomicUsize,
}

/// The fake identity provider.
struct FakeIdp {
    base: Url,
    state: Arc<IdpState>,
}

impl FakeIdp {
    async fn start() -> Self {
        let state = Arc::new(IdpState::default());
        let app = Router::new()
            .route("/jwks", get(jwks))
            .route("/token", post(token))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        state.origin.set(format!("http://{address}")).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            base: Url::parse(&format!("http://{address}")).unwrap(),
            state,
        }
    }

    fn settings(&self) -> OidcClientSettings {
        OidcClientSettings {
            client_id: CLIENT_ID.to_owned(),
            client_secret: CLIENT_SECRET.to_owned(),
            redirect_uri: Url::parse(REDIRECT_URI).unwrap(),
            issuer: self.base.as_str().trim_end_matches('/').to_owned(),
            authorization_url: self.base.join("/authorize").unwrap(),
            token_url: self.base.join("/token").unwrap(),
            jwks_url: self.base.join("/jwks").unwrap(),
        }
    }

    /// Plays the user approving at the provider: records the challenge and nonce
    /// from `authorization_url` and returns a code for `overrides` merged into
    /// valid default claims.
    fn authorize(&self, authorization_url: &Url, overrides: Value) -> (String, String) {
        let query: HashMap<String, String> = authorization_url.query_pairs().into_owned().collect();
        let now = unix_now();
        let mut claims = json!({
            "iss": self.settings().issuer,
            "aud": CLIENT_ID,
            "sub": "google-subject-1",
            "iat": now,
            "exp": now + 300,
            "nonce": query["nonce"],
            "email": "Ada@Example.com",
            "email_verified": true,
            "name": "Ada Lovelace",
        });
        for (key, value) in overrides.as_object().unwrap() {
            if value.is_null() {
                claims.as_object_mut().unwrap().remove(key);
            } else {
                claims[key] = value.clone();
            }
        }
        let code = format!("code-{}", uuid::Uuid::new_v4().simple());
        self.state.grants.lock().unwrap().insert(
            code.clone(),
            Grant {
                challenge: query["code_challenge"].clone(),
                claims,
            },
        );
        (code, query["state"].clone())
    }
}

fn unix_now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// Publishes `primary` for every tenant, `consumer` for personal accounts only and
/// `unscoped` without an issuer. All three are the same RSA key.
async fn jwks(State(state): State<Arc<IdpState>>) -> Response {
    state.jwks_hits.fetch_add(1, Ordering::SeqCst);
    let origin = state.origin.get().unwrap();
    let key = |kid: &str, issuer: Option<String>| {
        json!({
            "kty": "RSA", "use": "sig", "alg": "RS256", "kid": kid, "issuer": issuer,
            "n": test_keys::PRIMARY_MODULUS, "e": test_keys::EXPONENT,
        })
    };
    (
        [(header::CACHE_CONTROL, "public, max-age=600")],
        Json(json!({"keys": [
            key("primary", Some(format!("{origin}/{{tenantid}}/v2.0"))),
            key("consumer", Some(format!("{origin}/{PERSONAL_TENANT}/v2.0"))),
            key("unscoped", None),
        ]})),
    )
        .into_response()
}

/// Token endpoint: checks the client, the redirect URI and PKCE, then signs.
///
/// Claim `__kid` overrides the key id, `__rogue` signs with an unpublished key and
/// `__alg` (`HS256`) forges an HMAC token.
async fn token(
    State(state): State<Arc<IdpState>>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    state.token_hits.fetch_add(1, Ordering::SeqCst);
    let invalid = || {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant"})),
        )
            .into_response()
    };
    if form.get("grant_type").map(String::as_str) != Some("authorization_code")
        || form.get("client_id").map(String::as_str) != Some(CLIENT_ID)
        || form.get("client_secret").map(String::as_str) != Some(CLIENT_SECRET)
        || form.get("redirect_uri").map(String::as_str) != Some(REDIRECT_URI)
    {
        return invalid();
    }
    let Some(grant) = form
        .get("code")
        .and_then(|code| state.grants.lock().unwrap().remove(code))
    else {
        return invalid();
    };
    let Some(verifier) = form.get("code_verifier") else {
        return invalid();
    };
    if pkce_challenge(verifier) != grant.challenge {
        return invalid();
    }
    let mut claims = grant.claims;
    let object = claims.as_object_mut().unwrap();
    let kid = object
        .remove("__kid")
        .and_then(|v| v.as_str().map(str::to_owned));
    let rogue = object.remove("__rogue").is_some();
    let hmac = object.remove("__alg").is_some();
    let id_token = if hmac {
        let mut header = Header::new(jsonwebtoken::Algorithm::HS256);
        header.kid = Some("primary".to_owned());
        jsonwebtoken::encode(&header, &claims, &EncodingKey::from_secret(b"guess")).unwrap()
    } else {
        let der = if rogue {
            test_keys::ROGUE_PRIVATE_DER
        } else {
            test_keys::PRIMARY_PRIVATE_DER
        };
        let mut header = Header::new(jsonwebtoken::Algorithm::RS256);
        header.kid = Some(kid.unwrap_or_else(|| "primary".to_owned()));
        let key = EncodingKey::from_rsa_der(&STANDARD.decode(der).unwrap());
        jsonwebtoken::encode(&header, &claims, &key).unwrap()
    };
    Json(json!({"id_token": id_token, "access_token": "unused", "token_type": "Bearer"}))
        .into_response()
}

struct Harness {
    provider: Provider,
    idp: FakeIdp,
    service: Arc<DefaultOidcService>,
    identities: Arc<FakeIdentityStore>,
    sessions: Arc<FakeSessions>,
    transactions: Arc<FakeTransactions>,
    step_ups: Arc<FakeStepUps>,
}

async fn harness_with(identities: FakeIdentityStore, sessions: FakeSessions) -> Harness {
    harness_for(Provider::Google, identities, sessions).await
}

async fn harness_for(
    provider: Provider,
    identities: FakeIdentityStore,
    sessions: FakeSessions,
) -> Harness {
    let idp = FakeIdp::start().await;
    let identities = Arc::new(identities);
    let sessions = Arc::new(sessions);
    let transactions = Arc::new(FakeTransactions::default());
    let step_ups = Arc::new(FakeStepUps::default());
    let settings = match provider {
        Provider::Google => OAuthSettings {
            google: Some(idp.settings()),
            microsoft: None,
        },
        // For Microsoft the configured issuer is the authority.
        Provider::Microsoft => OAuthSettings {
            google: None,
            microsoft: Some(idp.settings()),
        },
    };
    let service = Arc::new(DefaultOidcService::new(
        &settings,
        OidcHttp::new(true),
        transactions.clone(),
        identities.clone(),
        sessions.clone(),
        step_ups.clone(),
    ));
    Harness {
        provider,
        idp,
        service,
        identities,
        sessions,
        transactions,
        step_ups,
    }
}

async fn harness() -> Harness {
    harness_with(FakeIdentityStore::default(), FakeSessions::default()).await
}

impl Harness {
    /// Starts a sign-in, approves it with `overrides`, and calls back with the
    /// browser's binding cookie.
    async fn sign_in(&self, overrides: Value) -> CallbackOutcome {
        let started = self
            .service
            .start(self.provider, Intent::SignIn, None)
            .await
            .unwrap();
        let (code, state) = self.idp.authorize(&started.authorization_url, overrides);
        self.service
            .callback(
                self.provider,
                CallbackParams {
                    code: Some(code),
                    state: Some(state),
                    error: None,
                    error_description: None,
                },
                Some(started.binding),
            )
            .await
    }

    fn account_count(&self) -> usize {
        self.identities.accounts.lock().unwrap().len()
    }
}

fn assert_signed_in(outcome: &CallbackOutcome) {
    assert!(
        matches!(outcome, CallbackOutcome::SignedIn(_)),
        "expected a sign-in, got {outcome:?}"
    );
}

#[tokio::test]
async fn first_login_creates_a_verified_student_and_return_login_reuses_it() {
    let h = harness().await;
    assert_signed_in(&h.sign_in(json!({})).await);
    assert_eq!(h.account_count(), 1);
    let (account, password) = h.identities.accounts.lock().unwrap()["ada@example.com"].clone();
    assert_eq!(account.role, Role::Student);
    assert_eq!(account.status, AccountStatus::Active);
    assert!(password.is_none(), "federated accounts have no password");

    // The provider changed the user's email: the subject still matches.
    assert_signed_in(&h.sign_in(json!({"email": "renamed@example.com"})).await);
    assert_eq!(h.account_count(), 1);
    assert_eq!(h.sessions.issued.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn an_unverified_provider_email_creates_an_unverified_account() {
    let h = harness().await;
    assert_signed_in(&h.sign_in(json!({"email_verified": "false"})).await);
    let (account, _) = h.identities.accounts.lock().unwrap()["ada@example.com"].clone();
    assert_eq!(account.status, AccountStatus::Unverified);
}

#[tokio::test]
async fn an_existing_email_is_never_merged() {
    let identities = FakeIdentityStore::default();
    identities.insert(
        "ada@example.com",
        AccountStatus::Active,
        Role::Student,
        None,
    );
    let h = harness_with(identities, FakeSessions::default()).await;

    let outcome = h.sign_in(json!({})).await;
    assert!(matches!(outcome, CallbackOutcome::Conflict), "{outcome:?}");
    assert!(h.identities.identities.lock().unwrap().is_empty());
    assert!(h.sessions.issued.lock().unwrap().is_empty());
}

#[tokio::test]
async fn linked_accounts_that_may_not_sign_in_are_refused() {
    let identities = FakeIdentityStore::default();
    let user = identities.insert(
        "x@example.com",
        AccountStatus::Disabled,
        Role::Student,
        None,
    );
    identities.link(IdentityProvider::Google, "google-subject-1", user);
    let h = harness_with(identities, FakeSessions::default()).await;
    assert!(matches!(
        h.sign_in(json!({})).await,
        CallbackOutcome::AccountUnavailable
    ));
}

#[tokio::test]
async fn a_missing_email_cannot_create_an_account() {
    let h = harness().await;
    assert!(matches!(
        h.sign_in(json!({"email": null})).await,
        CallbackOutcome::EmailRequired
    ));
    assert_eq!(h.account_count(), 0);
}

#[tokio::test]
async fn forged_or_mismatched_tokens_are_rejected() {
    let now = unix_now();
    let cases = [
        json!({"nonce": "someone-elses-nonce"}),
        json!({"nonce": null}),
        json!({"aud": "another-client"}),
        json!({"iss": "https://evil.example"}),
        json!({"exp": now - 3600}),
        json!({"iat": now + 3600, "exp": now + 7200}),
        json!({"sub": ""}),
        json!({"__rogue": true}),
        json!({"__rogue": true, "__kid": "rogue"}),
        json!({"__alg": "HS256"}),
    ];
    for overrides in cases {
        let h = harness().await;
        let outcome = h.sign_in(overrides.clone()).await;
        assert!(
            matches!(outcome, CallbackOutcome::Failed),
            "{overrides}: {outcome:?}"
        );
        assert_eq!(h.account_count(), 0, "{overrides}");
    }
}

#[tokio::test]
async fn unknown_key_ids_refetch_at_most_once_a_minute() {
    let h = harness().await;
    assert_signed_in(&h.sign_in(json!({})).await);
    for _ in 0..3 {
        assert!(matches!(
            h.sign_in(json!({"__kid": "rotated", "sub": "other"})).await,
            CallbackOutcome::Failed
        ));
    }
    assert_eq!(h.idp.state.jwks_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn callbacks_must_be_bound_fresh_and_unused() {
    let h = harness().await;
    let started = h
        .service
        .start(Provider::Google, Intent::SignIn, None)
        .await
        .unwrap();
    let (code, state) = h.idp.authorize(&started.authorization_url, json!({}));
    let params = |code: &str, state: &str| CallbackParams {
        code: Some(code.to_owned()),
        state: Some(state.to_owned()),
        error: None,
        error_description: None,
    };

    // Another browser (no or a different binding cookie) cannot finish it, and
    // the attempt spends the transaction.
    assert!(matches!(
        h.service
            .callback(
                Provider::Google,
                params(&code, &state),
                Some("other".to_owned())
            )
            .await,
        CallbackOutcome::Failed
    ));
    assert!(matches!(
        h.service
            .callback(
                Provider::Google,
                params(&code, &state),
                Some(started.binding)
            )
            .await,
        CallbackOutcome::Expired
    ));
    assert!(matches!(
        h.service
            .callback(Provider::Google, params(&code, "unknown-state"), None)
            .await,
        CallbackOutcome::Expired
    ));
    assert_eq!(
        h.idp.state.token_hits.load(Ordering::SeqCst),
        0,
        "no code was exchanged"
    );
}

#[tokio::test]
async fn a_wrong_pkce_verifier_is_refused_by_the_provider() {
    let h = harness().await;
    let started = h
        .service
        .start(Provider::Google, Intent::SignIn, None)
        .await
        .unwrap();
    let (code, state) = h.idp.authorize(&started.authorization_url, json!({}));
    h.transactions
        .pending
        .lock()
        .unwrap()
        .get_mut(&state)
        .unwrap()
        .pkce_verifier = "tampered-verifier".to_owned();
    let outcome = h
        .service
        .callback(
            Provider::Google,
            CallbackParams {
                code: Some(code),
                state: Some(state),
                error: None,
                error_description: None,
            },
            Some(started.binding),
        )
        .await;
    assert!(matches!(outcome, CallbackOutcome::Failed), "{outcome:?}");
}

#[tokio::test]
async fn denied_consent_is_reported_without_a_token_request() {
    let h = harness().await;
    let started = h
        .service
        .start(Provider::Google, Intent::SignIn, None)
        .await
        .unwrap();
    let state: String = started
        .authorization_url
        .query_pairs()
        .find(|(name, _)| name == "state")
        .unwrap()
        .1
        .into_owned();
    let outcome = h
        .service
        .callback(
            Provider::Google,
            CallbackParams {
                code: None,
                state: Some(state),
                error: Some("access_denied".to_owned()),
                error_description: None,
            },
            Some(started.binding),
        )
        .await;
    assert!(matches!(outcome, CallbackOutcome::Denied));
    assert_eq!(h.idp.state.token_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn datastore_outages_fail_closed() {
    let h = harness_with(
        FakeIdentityStore {
            unavailable: true,
            ..FakeIdentityStore::default()
        },
        FakeSessions::default(),
    )
    .await;
    assert!(matches!(
        h.sign_in(json!({})).await,
        CallbackOutcome::Unavailable
    ));

    let h = harness_with(
        FakeIdentityStore::default(),
        FakeSessions {
            unavailable: true,
            ..FakeSessions::default()
        },
    )
    .await;
    assert!(matches!(
        h.sign_in(json!({})).await,
        CallbackOutcome::Unavailable
    ));
}

/// Microsoft's multi-tenant sign-in.
mod microsoft {
    use super::*;

    const PERSONAL: &str = PERSONAL_TENANT;
    const ORGANIZATION: &str = "72f988bf-86f1-41af-91ab-2d7cd011db47";

    async fn harness_with(identities: FakeIdentityStore) -> Harness {
        harness_for(Provider::Microsoft, identities, FakeSessions::default()).await
    }

    /// Claims for a user in `tenant`, issued by that tenant.
    fn tenant_claims(h: &Harness, tenant: &str, extra: Value) -> Value {
        let mut claims = json!({
            "iss": format!("{}/{tenant}/v2.0", h.idp.settings().issuer),
            "tid": tenant,
            "sub": format!("ms-subject-{tenant}"),
        });
        for (key, value) in extra.as_object().unwrap() {
            claims[key] = value.clone();
        }
        claims
    }

    fn link_key(tenant: &str) -> (IdentityProvider, String) {
        (IdentityProvider::Microsoft, format!("ms-subject-{tenant}"))
    }

    #[tokio::test]
    async fn personal_and_organization_accounts_sign_in_with_their_tenant() {
        let h = harness_with(FakeIdentityStore::default()).await;
        for (tenant, email) in [
            (PERSONAL, "ada@outlook.com"),
            (ORGANIZATION, "ada@contoso.com"),
        ] {
            let outcome = h
                .sign_in(tenant_claims(&h, tenant, json!({"email": email})))
                .await;
            assert_signed_in(&outcome);
            assert_eq!(
                h.identities.tenants.lock().unwrap()[&link_key(tenant)].as_deref(),
                Some(tenant)
            );
        }
        // Microsoft's email claim is not trusted as verified.
        let all_unverified = h
            .identities
            .accounts
            .lock()
            .unwrap()
            .values()
            .all(|(account, _)| account.status == AccountStatus::Unverified);
        assert!(all_unverified);

        // Return login matches (MICROSOFT, sub), whatever the email now says.
        assert_signed_in(
            &h.sign_in(tenant_claims(
                &h,
                PERSONAL,
                json!({"email": "new@outlook.com"}),
            ))
            .await,
        );
        assert_eq!(h.account_count(), 2);
    }

    #[tokio::test]
    async fn issuer_and_tenant_must_agree() {
        let cases = [
            // Issued by another tenant than the token claims.
            json!({"tid": PERSONAL, "iss": format!("{{base}}/{ORGANIZATION}/v2.0")}),
            // No tenant at all.
            json!({"tid": null, "iss": format!("{{base}}/{ORGANIZATION}/v2.0")}),
            // A tenant alias rather than a GUID.
            json!({"tid": "common", "iss": "{base}/common/v2.0"}),
            // The v1 issuer format.
            json!({"tid": ORGANIZATION, "iss": format!("https://sts.windows.net/{ORGANIZATION}/")}),
        ];
        for case in cases {
            let h = harness_with(FakeIdentityStore::default()).await;
            let base = h.idp.settings().issuer;
            let mut claims = tenant_claims(&h, ORGANIZATION, json!({}));
            for (key, value) in case.as_object().unwrap() {
                claims[key] = match value.as_str() {
                    Some(text) => json!(text.replace("{base}", &base)),
                    None => value.clone(),
                };
            }
            let outcome = h.sign_in(claims).await;
            assert!(
                matches!(outcome, CallbackOutcome::Failed),
                "{case}: {outcome:?}"
            );
            assert_eq!(h.account_count(), 0);
        }
    }

    #[tokio::test]
    async fn a_tenant_scoped_key_cannot_sign_for_another_tenant() {
        let h = harness_with(FakeIdentityStore::default()).await;
        for kid in ["consumer", "unscoped"] {
            let outcome = h
                .sign_in(tenant_claims(&h, ORGANIZATION, json!({"__kid": kid})))
                .await;
            assert!(
                matches!(outcome, CallbackOutcome::Failed),
                "{kid}: {outcome:?}"
            );
        }
        assert_eq!(h.account_count(), 0);
        assert_signed_in(
            &h.sign_in(tenant_claims(&h, PERSONAL, json!({"__kid": "consumer"})))
                .await,
        );
    }

    #[tokio::test]
    async fn an_existing_email_is_a_conflict_not_a_merge() {
        let identities = FakeIdentityStore::default();
        identities.insert(
            "ada@contoso.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        let h = harness_with(identities).await;
        let outcome = h
            .sign_in(tenant_claims(
                &h,
                ORGANIZATION,
                json!({"email": "Ada@Contoso.com"}),
            ))
            .await;
        assert!(matches!(outcome, CallbackOutcome::Conflict), "{outcome:?}");
        assert!(h.identities.identities.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn tenant_policy_errors_are_reported_as_unsupported_tenant() {
        let h = harness_with(FakeIdentityStore::default()).await;
        for (error, description, expected) in [
            (
                "access_denied",
                "AADSTS50020: User account from identity provider does not exist in tenant.",
                "unsupported_tenant",
            ),
            (
                "invalid_request",
                "AADSTS90072: guest not allowed",
                "unsupported_tenant",
            ),
            (
                "access_denied",
                "AADSTS65004: User declined to consent",
                "denied",
            ),
            ("server_error", "", "failed"),
        ] {
            let started = h
                .service
                .start(Provider::Microsoft, Intent::SignIn, None)
                .await
                .unwrap();
            let state = started
                .authorization_url
                .query_pairs()
                .find(|(name, _)| name == "state")
                .unwrap()
                .1
                .into_owned();
            let outcome = h
                .service
                .callback(
                    Provider::Microsoft,
                    CallbackParams {
                        code: None,
                        state: Some(state),
                        error: Some(error.to_owned()),
                        error_description: Some(description.to_owned()),
                    },
                    Some(started.binding),
                )
                .await;
            assert_eq!(outcome.code(), expected, "{error} {description}");
        }
        assert_eq!(h.idp.state.token_hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_google_transaction_cannot_complete_a_microsoft_callback() {
        let h = harness_with(FakeIdentityStore::default()).await;
        let started = h
            .service
            .start(Provider::Microsoft, Intent::SignIn, None)
            .await
            .unwrap();
        let (code, state) = h.idp.authorize(
            &started.authorization_url,
            tenant_claims(&h, PERSONAL, json!({})),
        );
        h.transactions
            .pending
            .lock()
            .unwrap()
            .get_mut(&state)
            .unwrap()
            .provider = "google".to_owned();
        let outcome = h
            .service
            .callback(
                Provider::Microsoft,
                CallbackParams {
                    code: Some(code),
                    state: Some(state),
                    ..CallbackParams::default()
                },
                Some(started.binding),
            )
            .await;
        assert!(matches!(outcome, CallbackOutcome::Failed), "{outcome:?}");
    }
}

/// Nothing secret or personal reaches the logs during sign-in (AUTH-14).
#[tokio::test]
async fn sign_in_logs_carry_no_codes_tokens_or_addresses() {
    use std::io::Write;

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let capture = Capture::default();
    let writer = capture.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let h = harness().await;
    let mut secrets = Vec::new();
    for overrides in [
        json!({"email": "Secret.Person@example.com", "name": "Secret Person"}),
        json!({"email": "Secret.Person@example.com", "nonce": "wrong"}),
    ] {
        let started = h
            .service
            .start(Provider::Google, Intent::SignIn, None)
            .await
            .unwrap();
        let (code, state) = h.idp.authorize(&started.authorization_url, overrides);
        secrets.extend([code.clone(), state.clone(), started.binding.clone()]);
        let query: HashMap<String, String> = started
            .authorization_url
            .query_pairs()
            .into_owned()
            .collect();
        secrets.push(query["nonce"].clone());
        secrets.push(query["code_challenge"].clone());
        let outcome = h
            .service
            .callback(
                Provider::Google,
                CallbackParams {
                    code: Some(code),
                    state: Some(state),
                    ..CallbackParams::default()
                },
                Some(started.binding),
            )
            .await;
        if let CallbackOutcome::SignedIn(session) = &outcome {
            secrets.push(session.token.clone());
        }
    }

    let logs = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("signed in"), "the capture works: {logs}");
    assert!(logs.contains("ID token rejected"), "{logs}");
    for secret in secrets.iter().map(String::as_str).chain([
        "Secret.Person",
        "secret.person",
        "Secret Person",
        CLIENT_SECRET,
        "eyJ",
    ]) {
        assert!(
            !logs.contains(secret),
            "{secret:?} leaked into the logs:
{logs}"
        );
    }
}

/// The `reauthenticate` intent (step-up for sensitive operations).
mod reauthentication {
    use super::*;

    /// A harness whose Google identity `google-subject-1` belongs to a live
    /// account; returns the account id.
    async fn linked() -> (Harness, uuid::Uuid) {
        let identities = FakeIdentityStore::default();
        let user = identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        identities.link(IdentityProvider::Google, "google-subject-1", user);
        (
            harness_with(identities, FakeSessions::default()).await,
            user,
        )
    }

    async fn reauthenticate(h: &Harness, user: uuid::Uuid, overrides: Value) -> CallbackOutcome {
        let started = h
            .service
            .start(Provider::Google, Intent::Reauthenticate, Some(user))
            .await
            .unwrap();
        let query: HashMap<String, String> = started
            .authorization_url
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(query["max_age"], "0", "the provider should ask again");
        assert!(query["claims"].contains("auth_time"));
        let (code, state) = h.idp.authorize(&started.authorization_url, overrides);
        h.service
            .callback(
                Provider::Google,
                CallbackParams {
                    code: Some(code),
                    state: Some(state),
                    ..CallbackParams::default()
                },
                Some(started.binding),
            )
            .await
    }

    #[tokio::test]
    async fn a_fresh_sign_in_with_a_linked_identity_grants_one_step_up() {
        let (h, user) = linked().await;
        let outcome = reauthenticate(&h, user, json!({"auth_time": unix_now()})).await;
        assert!(
            matches!(outcome, CallbackOutcome::Reauthenticated),
            "{outcome:?}"
        );
        assert!(h.step_ups.granted.lock().unwrap().contains(&user));
        assert!(
            h.sessions.issued.lock().unwrap().is_empty(),
            "reauthentication opens no session"
        );
    }

    #[tokio::test]
    async fn a_reused_or_unproven_provider_session_grants_nothing() {
        let (h, user) = linked().await;
        // The browser can strip `prompt`, `max_age` and `claims` from the URL: the
        // provider then reuses its session and omits or backdates `auth_time`.
        for auth_time in [Value::Null, json!(unix_now() - 3600), json!(-1)] {
            let overrides = if auth_time.is_null() {
                json!({})
            } else {
                json!({"auth_time": auth_time})
            };
            let outcome = reauthenticate(&h, user, overrides).await;
            assert_eq!(outcome.code(), "fresh_login_required", "{auth_time}");
        }
        assert!(h.step_ups.granted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn another_identity_grants_nothing() {
        let (h, user) = linked().await;
        let outcome = reauthenticate(&h, user, json!({"sub": "someone-else"})).await;
        assert!(
            matches!(outcome, CallbackOutcome::WrongAccount),
            "{outcome:?}"
        );

        // The identity belongs to a different signed-in user.
        let outcome = reauthenticate(&h, uuid::Uuid::now_v7(), json!({})).await;
        assert!(
            matches!(outcome, CallbackOutcome::WrongAccount),
            "{outcome:?}"
        );
        assert!(h.step_ups.granted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn reauthentication_needs_a_signed_in_user() {
        let (h, _) = linked().await;
        assert!(matches!(
            h.service
                .start(Provider::Google, Intent::Reauthenticate, None)
                .await,
            Err(super::super::service::StartError::SessionRequired)
        ));
    }
}

/// The `link` intent (AUTH-17).
mod linking {
    use super::*;
    use crate::features::auth::step_up::StepUpStore;

    async fn link(h: &Harness, user: uuid::Uuid, overrides: Value) -> CallbackOutcome {
        h.step_ups.grant(user).await.unwrap();
        let started = h
            .service
            .start(Provider::Google, Intent::Link, Some(user))
            .await
            .unwrap();
        let (code, state) = h.idp.authorize(&started.authorization_url, overrides);
        h.service
            .callback(
                Provider::Google,
                CallbackParams {
                    code: Some(code),
                    state: Some(state),
                    ..CallbackParams::default()
                },
                Some(started.binding),
            )
            .await
    }

    fn owner(h: &Harness, subject: &str) -> Option<uuid::Uuid> {
        h.identities
            .identities
            .lock()
            .unwrap()
            .get(&(IdentityProvider::Google, subject.to_owned()))
            .copied()
    }

    #[tokio::test]
    async fn linking_needs_a_fresh_reauthentication_and_spends_it() {
        let identities = FakeIdentityStore::default();
        let user = identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        let h = harness_with(identities, FakeSessions::default()).await;

        assert!(matches!(
            h.service
                .start(Provider::Google, Intent::Link, Some(user))
                .await,
            Err(super::super::service::StartError::ReauthenticationRequired)
        ));
        let outcome = link(&h, user, json!({"sub": "google-new"})).await;
        assert!(matches!(outcome, CallbackOutcome::Linked), "{outcome:?}");
        assert_eq!(owner(&h, "google-new"), Some(user));
        assert!(
            h.step_ups.granted.lock().unwrap().is_empty(),
            "the proof is spent"
        );
        assert!(
            h.sessions.issued.lock().unwrap().is_empty(),
            "linking opens no session"
        );

        let again = link(&h, user, json!({"sub": "google-new"})).await;
        assert!(matches!(again, CallbackOutcome::AlreadyLinked), "{again:?}");
    }

    #[tokio::test]
    async fn identities_are_never_moved_between_accounts() {
        let identities = FakeIdentityStore::default();
        let user = identities.insert(
            "ada@example.com",
            AccountStatus::Active,
            Role::Student,
            None,
        );
        let other = identities.insert("bo@example.com", AccountStatus::Active, Role::Student, None);
        identities.link(IdentityProvider::Google, "google-of-bo", other);
        let h = harness_with(identities, FakeSessions::default()).await;

        let outcome = link(&h, user, json!({"sub": "google-of-bo"})).await;
        assert!(matches!(outcome, CallbackOutcome::Conflict), "{outcome:?}");
        assert_eq!(owner(&h, "google-of-bo"), Some(other));

        // A second Google identity for the same account is refused too.
        assert!(matches!(
            link(&h, user, json!({"sub": "google-first"})).await,
            CallbackOutcome::Linked
        ));
        assert!(matches!(
            link(&h, user, json!({"sub": "google-second"})).await,
            CallbackOutcome::Conflict
        ));
        assert_eq!(owner(&h, "google-second"), None);
    }
}

/// Router-level checks: CSRF on start, the binding cookie, and the redirect.
mod routes {
    use super::*;

    async fn router(h: &Harness) -> Router {
        let mut state = test_support::default_state().await;
        let mut settings = (*state.config).clone();
        settings.frontend_base_url = Some(Url::parse("https://school.example.edu").unwrap());
        state.config = Arc::new(settings);
        state.oidc = h.service.clone();
        app::router(state)
    }

    fn start_request(slug: &str, csrf: bool) -> Request<Body> {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/auth/oauth/{slug}/start"))
            .header(header::CONTENT_TYPE, "application/json");
        if csrf {
            builder = builder.header("x-csrf-protection", "1");
        }
        builder
            .body(Body::from(json!({"intent": "signin"}).to_string()))
            .unwrap()
    }

    fn set_cookies(response: &Response) -> Vec<String> {
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().to_owned())
            .collect()
    }

    async fn json_body(response: Response) -> Value {
        use http_body_util::BodyExt;
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn start_requires_csrf_and_a_configured_provider() {
        let h = harness().await;
        let app = router(&h).await;
        let forged = app
            .clone()
            .oneshot(start_request("google", false))
            .await
            .unwrap();
        assert_eq!(forged.status(), StatusCode::FORBIDDEN);
        let unknown = app
            .clone()
            .oneshot(start_request("github", true))
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

        let mut state = test_support::default_state().await;
        state.oidc = Arc::new(DefaultOidcService::new(
            &OAuthSettings::default(),
            OidcHttp::new(true),
            Arc::new(FakeTransactions::default()),
            Arc::new(FakeIdentityStore::default()),
            Arc::new(FakeSessions::default()),
            Arc::new(FakeStepUps::default()),
        ));
        let disabled = app::router(state)
            .oneshot(start_request("google", true))
            .await
            .unwrap();
        assert_eq!(disabled.status(), StatusCode::NOT_FOUND);

        let reauth_without_token = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/auth/oauth/google/start")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-csrf-protection", "1")
                    .body(Body::from(json!({"intent": "reauthenticate"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reauth_without_token.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_full_sign_in_sets_the_refresh_cookie_and_redirects_with_a_code_only() {
        let h = harness().await;
        let app = router(&h).await;

        let started = app
            .clone()
            .oneshot(start_request("google", true))
            .await
            .unwrap();
        assert_eq!(started.status(), StatusCode::OK);
        assert_eq!(started.headers()[header::CACHE_CONTROL], "no-store");
        let cookies = set_cookies(&started);
        let binding = cookies[0].split(';').next().unwrap().to_owned();
        assert!(binding.starts_with("school_oauth="));
        assert!(cookies[0].contains("SameSite=Lax"));
        assert!(cookies[0].contains("HttpOnly"));
        let body = json_body(started).await;
        let authorization_url = Url::parse(body["authorization_url"].as_str().unwrap()).unwrap();
        assert!(authorization_url.as_str().starts_with(h.idp.base.as_str()));

        let (code, state) = h.idp.authorize(&authorization_url, json!({}));
        let callback = app
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/auth/oauth/google/callback?code={code}&state={state}&scope=openid"
                    ))
                    .header(header::COOKIE, &binding)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(callback.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            callback.headers()[header::LOCATION],
            "https://school.example.edu/auth/callback?result=signed_in"
        );
        assert_eq!(callback.headers()[header::REFERRER_POLICY], "no-referrer");
        let cookies = set_cookies(&callback);
        assert!(cookies.iter().any(|c| c.starts_with("school_oauth=;")));
        let refresh = cookies
            .iter()
            .find(|c| c.starts_with("school_refresh="))
            .expect("the refresh cookie is set");
        assert!(refresh.contains("SameSite=Strict"));
        assert!(
            !callback.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .contains(&code)
        );
    }

    #[tokio::test]
    async fn a_failed_callback_redirects_without_a_session() {
        let h = harness().await;
        let app = router(&h).await;
        let callback = app
            .oneshot(
                Request::builder()
                    .uri("/api/auth/oauth/google/callback?code=x&state=unknown")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(callback.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            callback.headers()[header::LOCATION],
            "https://school.example.edu/auth/callback?result=expired"
        );
        assert!(
            !set_cookies(&callback)
                .iter()
                .any(|c| c.starts_with("school_refresh="))
        );
    }
}
