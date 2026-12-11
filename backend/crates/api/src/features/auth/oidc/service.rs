//! Starting a provider sign-in and completing its callback.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use subtle::ConstantTimeEq;
use url::Url;

use super::{
    client::{JwksCache, OidcHttp},
    id_token::{self, VerifiedIdentity},
    provider::{Provider, ProviderConfig},
    transaction::{Intent, OAuthTransaction, TransactionStore, pkce_challenge},
};
use crate::{
    config::OAuthSettings,
    extract::rules::MAX_NAME_LEN,
    features::auth::{
        identity::{
            EmailAddress, FederatedIdentity, FederatedSignup, IdentityStore, IdentityStoreError,
            LinkOutcome, NewStudentAccount, UserAccount,
        },
        refresh_store::{IssuedSession, RefreshSessionStore},
        step_up::{STEP_UP_TTL, StepUpStore},
        token::{generate_token, hash_token},
    },
};

/// Clock-skew allowance when checking a reauthentication's `auth_time`.
const AUTH_TIME_SKEW_SECONDS: u64 = 60;

/// A started sign-in.
pub(crate) struct StartedSignIn {
    /// Where to send the browser.
    pub authorization_url: Url,
    /// Value for the binding cookie.
    pub binding: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Why a sign-in could not be started.
pub(crate) enum StartError {
    /// The provider is unknown or not configured.
    NotConfigured,
    /// The intent acts on an account but no signed-in user was given.
    SessionRequired,
    /// Linking needs a recent reauthentication, which is missing or spent.
    ReauthenticationRequired,
    /// Redis could not store the transaction.
    Unavailable,
}

/// Query parameters of a provider callback. Unknown parameters are ignored.
#[derive(Default)]
pub(crate) struct CallbackParams {
    /// Authorization code.
    pub code: Option<String>,
    /// The `state` sent at start.
    pub state: Option<String>,
    /// OAuth error code, when the provider refused.
    pub error: Option<String>,
    /// Provider error detail. Only scanned for known tenant-policy codes; never
    /// logged or shown.
    pub error_description: Option<String>,
}

#[derive(Debug)]
/// How a callback ended. Each outcome maps to one `result` code for the browser.
pub(crate) enum CallbackOutcome {
    /// Signed in; the refresh cookie carries this session.
    SignedIn(IssuedSession),
    /// The user declined at the provider.
    Denied,
    /// The sign-in was not started here, timed out or was already completed.
    Expired,
    /// The provider's answer could not be verified.
    Failed,
    /// The identity is new but its email belongs to an existing account.
    Conflict,
    /// The provider did not share a usable email address.
    EmailRequired,
    /// The linked account may not sign in.
    AccountUnavailable,
    /// The user's organization does not allow this application.
    UnsupportedTenant,
    /// A reauthentication succeeded; the next sensitive operation is allowed.
    Reauthenticated,
    /// A reauthentication was completed with an identity that is not linked to
    /// the signed-in account.
    WrongAccount,
    /// The identity is now linked to the signed-in account.
    Linked,
    /// The identity was already linked to the signed-in account.
    AlreadyLinked,
    /// The provider did not prove that the user authenticated just now.
    FreshLoginRequired,
    /// A datastore was unavailable; try again.
    Unavailable,
}

impl CallbackOutcome {
    /// The `result` code sent to the frontend.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::SignedIn(_) => "signed_in",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Failed => "failed",
            Self::Conflict => "conflict",
            Self::EmailRequired => "email_required",
            Self::AccountUnavailable => "account_unavailable",
            Self::UnsupportedTenant => "unsupported_tenant",
            Self::Reauthenticated => "reauthenticated",
            Self::WrongAccount => "wrong_account",
            Self::Linked => "linked",
            Self::AlreadyLinked => "already_linked",
            Self::FreshLoginRequired => "fresh_login_required",
            Self::Unavailable => "unavailable",
        }
    }
}

impl From<IdentityStoreError> for CallbackOutcome {
    fn from(_: IdentityStoreError) -> Self {
        Self::Unavailable
    }
}

#[async_trait]
/// OpenID Connect sign-in use cases.
pub(crate) trait OidcService: Send + Sync {
    /// Whether `provider` is configured.
    fn is_enabled(&self, provider: Provider) -> bool;

    /// Starts a sign-in: stores a transaction and returns the authorization URL
    /// and the binding cookie value. Intents that act on an account need the
    /// signed-in `user_id`.
    async fn start(
        &self,
        provider: Provider,
        intent: Intent,
        user_id: Option<sea_orm::prelude::Uuid>,
    ) -> Result<StartedSignIn, StartError>;

    /// Completes a callback. `binding` is the browser's binding cookie.
    async fn callback(
        &self,
        provider: Provider,
        params: CallbackParams,
        binding: Option<String>,
    ) -> CallbackOutcome;
}

/// A configured provider and its key cache.
struct Runtime {
    config: ProviderConfig,
    keys: JwksCache,
}

/// [`OidcService`] over the identity store, Redis transactions and sessions.
pub(crate) struct DefaultOidcService {
    providers: HashMap<Provider, Runtime>,
    http: OidcHttp,
    transactions: Arc<dyn TransactionStore>,
    identities: Arc<dyn IdentityStore>,
    sessions: Arc<dyn RefreshSessionStore>,
    step_ups: Arc<dyn StepUpStore>,
}

impl DefaultOidcService {
    /// Creates the service for every configured provider.
    pub(crate) fn new(
        settings: &OAuthSettings,
        http: OidcHttp,
        transactions: Arc<dyn TransactionStore>,
        identities: Arc<dyn IdentityStore>,
        sessions: Arc<dyn RefreshSessionStore>,
        step_ups: Arc<dyn StepUpStore>,
    ) -> Self {
        let mut providers = HashMap::new();
        for (provider, configured) in [
            (Provider::Google, &settings.google),
            (Provider::Microsoft, &settings.microsoft),
        ] {
            if let Some(client) = configured {
                providers.insert(
                    provider,
                    Runtime {
                        keys: JwksCache::new(http.clone(), client.jwks_url.clone()),
                        config: ProviderConfig {
                            provider,
                            settings: client.clone(),
                        },
                    },
                );
            }
        }
        Self {
            providers,
            http,
            transactions,
            identities,
            sessions,
            step_ups,
        }
    }

    /// Links `identity` to the signed-in `user_id`. Never moves an identity that
    /// belongs to another account.
    async fn link(
        &self,
        provider: Provider,
        identity: VerifiedIdentity,
        user_id: Option<sea_orm::prelude::Uuid>,
    ) -> CallbackOutcome {
        let Some(user_id) = user_id else {
            return reject("missing_user");
        };
        let linked = self
            .identities
            .link_identity(
                user_id,
                FederatedIdentity {
                    provider: provider.identity_provider(),
                    subject: identity.subject,
                    tenant_id: identity.tenant_id,
                    email_verified: false,
                },
            )
            .await;
        match linked {
            Ok(LinkOutcome::Linked) => {
                tracing::info!(%user_id, provider = provider.slug(), "provider identity linked");
                CallbackOutcome::Linked
            }
            Ok(LinkOutcome::AlreadyLinked) => CallbackOutcome::AlreadyLinked,
            Ok(LinkOutcome::IdentityTaken | LinkOutcome::ProviderTaken) => {
                tracing::info!(%user_id, provider = provider.slug(), "link refused: identity or provider already in use");
                CallbackOutcome::Conflict
            }
            Ok(LinkOutcome::AccountUnavailable) => CallbackOutcome::AccountUnavailable,
            Ok(LinkOutcome::InvalidIdentity) => reject("invalid_identity"),
            Err(error) => error.into(),
        }
    }

    /// Records a step-up when `identity` is linked to the signed-in `user_id`
    /// and the provider authenticated the user just now.
    ///
    /// Only a recent `auth_time` in the signed token proves the latter. Someone
    /// using a stolen session controls the browser, so they can drop `prompt` or
    /// `max_age` from the authorization URL and return through the provider's
    /// existing session; a token without `auth_time` is therefore refused.
    async fn reauthenticate(
        &self,
        provider: Provider,
        identity: VerifiedIdentity,
        user_id: Option<sea_orm::prelude::Uuid>,
    ) -> CallbackOutcome {
        let Some(user_id) = user_id else {
            return reject("missing_user");
        };
        let account = match self
            .identities
            .find_by_external_identity(provider.identity_provider(), &identity.subject)
            .await
        {
            Ok(account) => account,
            Err(error) => return error.into(),
        };
        let Some(account) = account.filter(|account| account.id == user_id) else {
            tracing::info!(%user_id, provider = provider.slug(), "reauthentication with an identity not linked to the account");
            return CallbackOutcome::WrongAccount;
        };
        if !account.can_sign_in() {
            return CallbackOutcome::AccountUnavailable;
        }
        let Some(auth_time) = identity.auth_time else {
            tracing::warn!(
                provider = provider.slug(),
                "reauthentication refused: the ID token has no auth_time; enable it in the provider's app registration"
            );
            return CallbackOutcome::FreshLoginRequired;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let oldest = now.saturating_sub(STEP_UP_TTL.as_secs() + AUTH_TIME_SKEW_SECONDS);
        if u64::try_from(auth_time).unwrap_or(0) < oldest {
            tracing::info!(%user_id, provider = provider.slug(), "reauthentication refused: the provider reused an older sign-in");
            return CallbackOutcome::FreshLoginRequired;
        }
        match self.step_ups.grant(user_id).await {
            Ok(()) => {
                tracing::info!(%user_id, provider = provider.slug(), "reauthenticated with a provider");
                CallbackOutcome::Reauthenticated
            }
            Err(_) => CallbackOutcome::Unavailable,
        }
    }

    /// Verifies the callback and returns the provider's identity and the
    /// transaction it completes.
    async fn verify_callback(
        &self,
        provider: Provider,
        params: CallbackParams,
        binding: Option<String>,
    ) -> Result<(VerifiedIdentity, OAuthTransaction), CallbackOutcome> {
        let runtime = self
            .providers
            .get(&provider)
            .ok_or(CallbackOutcome::Failed)?;
        let state = params.state.ok_or_else(|| reject("missing_state"))?;
        let transaction = self
            .transactions
            .take(&state)
            .await
            .map_err(|_| CallbackOutcome::Unavailable)?
            .ok_or_else(|| {
                tracing::info!(
                    provider = provider.slug(),
                    "sign-in callback has no pending transaction"
                );
                CallbackOutcome::Expired
            })?;
        if transaction.provider != provider.slug() {
            return Err(reject("provider_mismatch"));
        }
        let bound = binding.is_some_and(|binding| {
            bool::from(
                hash_token(&binding)
                    .as_bytes()
                    .ct_eq(transaction.binding_hash.as_bytes()),
            )
        });
        if !bound {
            return Err(reject("binding_mismatch"));
        }
        if let Some(error) = params.error {
            tracing::info!(
                provider = provider.slug(),
                "provider returned an authorization error"
            );
            return Err(authorization_error(
                &error,
                params.error_description.as_deref().unwrap_or_default(),
            ));
        }
        let code = params.code.ok_or_else(|| reject("missing_code"))?;
        let id_token = self
            .http
            .exchange_code(&runtime.config.settings, &code, &transaction.pkce_verifier)
            .await
            .map_err(|error| {
                tracing::warn!(
                    provider = provider.slug(),
                    error = error.label(),
                    "code exchange failed"
                );
                CallbackOutcome::Failed
            })?;
        let identity = id_token::verify(
            &id_token,
            &runtime.config,
            &runtime.keys,
            &transaction.nonce,
        )
        .await
        .map_err(|rejection| {
            tracing::warn!(
                provider = provider.slug(),
                reason = rejection.label(),
                "ID token rejected"
            );
            CallbackOutcome::Failed
        })?;
        Ok((identity, transaction))
    }

    /// Signs in the account linked to `identity`, creating a student when the
    /// identity is new and its email is not already registered.
    async fn sign_in(&self, provider: Provider, identity: VerifiedIdentity) -> CallbackOutcome {
        let stored = provider.identity_provider();
        match self
            .identities
            .find_by_external_identity(stored, &identity.subject)
            .await
        {
            Ok(Some(account)) => return self.open_session(&account).await,
            Ok(None) => {}
            Err(error) => return error.into(),
        }
        let Some(email) = identity
            .email
            .as_deref()
            .and_then(|email| EmailAddress::parse(email).ok())
        else {
            return CallbackOutcome::EmailRequired;
        };
        let account = NewStudentAccount::new(&email, display_name(&identity, &email));
        let created = self
            .identities
            .create_federated_student(
                account,
                FederatedIdentity {
                    provider: stored,
                    subject: identity.subject.clone(),
                    tenant_id: identity.tenant_id.clone(),
                    email_verified: identity.email_verified,
                },
            )
            .await;
        match created {
            Ok(FederatedSignup::Created(user_id)) => {
                tracing::info!(%user_id, provider = provider.slug(), "student account created from a provider identity");
                // A new account starts at session version 0.
                self.session_for(user_id, 0).await
            }
            Ok(FederatedSignup::EmailTaken | FederatedSignup::IdentityTaken) => {
                // A concurrent first sign-in may have just linked this identity.
                match self
                    .identities
                    .find_by_external_identity(stored, &identity.subject)
                    .await
                {
                    Ok(Some(account)) => self.open_session(&account).await,
                    Ok(None) => {
                        tracing::info!(
                            provider = provider.slug(),
                            "provider sign-in refused: email already registered"
                        );
                        CallbackOutcome::Conflict
                    }
                    Err(error) => error.into(),
                }
            }
            Ok(FederatedSignup::InvalidIdentity) => reject("invalid_identity"),
            Err(error) => error.into(),
        }
    }

    /// Opens a session for an existing account that may sign in.
    async fn open_session(&self, account: &UserAccount) -> CallbackOutcome {
        if !account.can_sign_in() {
            tracing::info!(user_id = %account.id, "provider sign-in refused: account may not sign in");
            return CallbackOutcome::AccountUnavailable;
        }
        self.session_for(account.id, account.session_version).await
    }

    /// Issues a refresh session bound to the account's `session_version`.
    async fn session_for(
        &self,
        user_id: sea_orm::prelude::Uuid,
        session_version: u32,
    ) -> CallbackOutcome {
        match self
            .sessions
            .issue(&user_id.to_string(), session_version)
            .await
        {
            Ok(session) => {
                tracing::info!(%user_id, "user signed in with a provider");
                CallbackOutcome::SignedIn(session)
            }
            Err(_) => CallbackOutcome::Unavailable,
        }
    }
}

/// Maps a provider's authorization error to an outcome.
///
/// Microsoft reports a tenant that blocks the application (or a guest account
/// that is not in the tenant) through `AADSTS` codes in the description.
fn authorization_error(error: &str, description: &str) -> CallbackOutcome {
    const TENANT_POLICY_CODES: [&str; 4] =
        ["AADSTS50020", "AADSTS50177", "AADSTS50194", "AADSTS90072"];
    if TENANT_POLICY_CODES
        .iter()
        .any(|code| description.contains(code))
    {
        return CallbackOutcome::UnsupportedTenant;
    }
    match error {
        "access_denied" | "consent_required" | "interaction_required" | "login_required" => {
            CallbackOutcome::Denied
        }
        _ => CallbackOutcome::Failed,
    }
}

/// Logs why a callback failed and returns [`CallbackOutcome::Failed`].
fn reject(reason: &'static str) -> CallbackOutcome {
    tracing::warn!(reason, "sign-in callback rejected");
    CallbackOutcome::Failed
}

/// The display name for a new account: the `name` claim, or the address's local
/// part, trimmed and bounded.
fn display_name(identity: &VerifiedIdentity, email: &EmailAddress) -> String {
    let candidate = identity
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| email.as_str().split('@').next().unwrap_or("Student"));
    let bounded: String = candidate
        .chars()
        .filter(|c| !c.is_control())
        .take(usize::try_from(MAX_NAME_LEN).unwrap_or(usize::MAX))
        .collect();
    let bounded = bounded.trim();
    if bounded.is_empty() {
        "Student".to_owned()
    } else {
        bounded.to_owned()
    }
}

#[async_trait]
impl OidcService for DefaultOidcService {
    fn is_enabled(&self, provider: Provider) -> bool {
        self.providers.contains_key(&provider)
    }

    async fn start(
        &self,
        provider: Provider,
        intent: Intent,
        user_id: Option<sea_orm::prelude::Uuid>,
    ) -> Result<StartedSignIn, StartError> {
        let runtime = self
            .providers
            .get(&provider)
            .ok_or(StartError::NotConfigured)?;
        let user_id = if intent.requires_session() {
            Some(user_id.ok_or(StartError::SessionRequired)?)
        } else {
            None
        };
        if let (Intent::Link, Some(user_id)) = (intent, user_id) {
            let reauthenticated = self
                .step_ups
                .consume(user_id)
                .await
                .map_err(|_| StartError::Unavailable)?;
            if !reauthenticated {
                return Err(StartError::ReauthenticationRequired);
            }
        }
        let state = generate_token();
        let verifier = generate_token();
        let nonce = generate_token();
        let binding = generate_token();
        let transaction = OAuthTransaction {
            provider: provider.slug().to_owned(),
            intent,
            pkce_verifier: verifier.clone(),
            nonce: nonce.clone(),
            binding_hash: hash_token(&binding),
            user_id,
        };
        self.transactions
            .save(&state, &transaction)
            .await
            .map_err(|_| StartError::Unavailable)?;
        Ok(StartedSignIn {
            authorization_url: runtime.config.authorization_url(
                &state,
                &pkce_challenge(&verifier),
                &nonce,
                intent == Intent::Reauthenticate,
            ),
            binding,
        })
    }

    async fn callback(
        &self,
        provider: Provider,
        params: CallbackParams,
        binding: Option<String>,
    ) -> CallbackOutcome {
        let (identity, transaction) = match self.verify_callback(provider, params, binding).await {
            Ok(verified) => verified,
            Err(outcome) => return outcome,
        };
        match transaction.intent {
            Intent::SignIn => self.sign_in(provider, identity).await,
            Intent::Reauthenticate => {
                self.reauthenticate(provider, identity, transaction.user_id)
                    .await
            }
            Intent::Link => self.link(provider, identity, transaction.user_id).await,
        }
    }
}
