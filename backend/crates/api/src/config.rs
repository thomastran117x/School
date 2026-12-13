//! Environment-backed application configuration.
//!
//! Values are read once during startup, validated together, and then passed to the
//! components that need them. A local `.env` file is loaded when present.

use std::{env, net::SocketAddr, path::PathBuf, str::FromStr, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use ed25519_dalek::{
    SigningKey, VerifyingKey,
    pkcs8::{DecodePrivateKey, DecodePublicKey},
};
use sea_orm::sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use thiserror::Error;
use url::Url;

/// Shortest accepted access-token lifetime.
pub const MIN_ACCESS_TOKEN_TTL: Duration = Duration::from_secs(60);
/// Longest accepted access-token lifetime. Verification also rejects any token whose
/// `exp - iat` exceeds this, whatever the current configuration.
pub const MAX_ACCESS_TOKEN_TTL: Duration = Duration::from_secs(3600);
/// Largest accepted clock-skew allowance for access-token time checks.
pub const MAX_JWT_CLOCK_SKEW: Duration = Duration::from_secs(120);
/// Maximum number of additional (rotation) verification keys.
const MAX_JWT_VERIFICATION_KEYS: usize = 4;
/// Maximum length of a JWT key id.
const MAX_JWT_KEY_ID_LEN: usize = 64;
/// Maximum length of the configured issuer and audience.
const MAX_JWT_IDENTIFIER_LEN: usize = 256;
/// Raw public key of the development signing key published in `.env.example` and
/// `compose.yaml`. Anyone can forge tokens with it, so it is refused, as a signing or
/// verification key, outside [`Environment::Development`].
const DEV_JWT_PUBLIC_KEY: [u8; 32] = [
    0x06, 0x59, 0xe7, 0x0b, 0x96, 0x08, 0xd9, 0x10, 0x15, 0x13, 0x70, 0x63, 0x1e, 0x9f, 0x11, 0x91,
    0x34, 0x82, 0x77, 0x83, 0xf3, 0xee, 0x4b, 0xcf, 0x3b, 0x5b, 0xdd, 0x45, 0x9c, 0x7d, 0x93, 0x6f,
];
/// The development join-code key published in `.env.example` and `compose.yaml`.
/// Anyone can decrypt join codes with it, so it is refused outside
/// [`Environment::Development`].
const DEV_JOIN_CODE_KEY: [u8; 32] = *b"school-dev-only-join-code-key-v1";

#[derive(Clone)]
/// Validated settings for the complete API process.
pub struct Settings {
    /// Interface or IP address on which the HTTP server listens.
    pub server_host: String,
    /// TCP port on which the HTTP server listens.
    pub server_port: u16,
    /// MySQL and SeaORM pool settings.
    pub database: DatabaseSettings,
    /// Redis client settings.
    pub redis: RedisSettings,
    /// OpenSearch client and authentication settings.
    pub opensearch: OpenSearchSettings,
    /// Refresh-session lifetime settings.
    pub auth: AuthSettings,
    /// Access-token (JWT) issuance and verification settings.
    pub jwt: JwtSettings,
    /// Secret that protects stored course join codes.
    pub join_codes: JoinCodeSettings,
    /// Course catalogue cache lifetimes.
    pub course_cache: CourseCacheSettings,
    /// Maximum duration allowed for each dependency readiness probe.
    pub health_check_timeout: Duration,
    /// Maximum time in-flight requests may drain after a shutdown signal.
    pub shutdown_timeout: Duration,
    /// [`tracing_subscriber::EnvFilter`] expression used by application telemetry.
    pub log_filter: String,
    /// Deployment environment, which selects log format and is attached to log events.
    pub environment: Environment,
    /// Service name attached to every log event.
    pub service_name: String,
    /// HTTP hardening settings: CORS, body limits and security headers.
    pub http: HttpSettings,
    /// Metrics listener settings.
    pub metrics: MetricsSettings,
    /// Rate-limit policies and trusted proxy ranges.
    pub rate_limit: RateLimitSettings,
    /// Outgoing mail (SMTP) settings used by the mail worker.
    pub mail: MailSettings,
    /// Lifetimes of email verification and password-reset tokens.
    pub email_tokens: EmailTokenSettings,
    /// Origin of the browser application, used to build links in emails and the
    /// OAuth result redirect. The mail worker and any configured OAuth provider
    /// require it.
    pub frontend_base_url: Option<Url>,
    /// OpenID Connect sign-in providers; an unconfigured provider is disabled.
    pub oauth: OAuthSettings,
}

/// Production Google OpenID Connect issuer.
pub const GOOGLE_ISSUER: &str = "https://accounts.google.com";
/// Microsoft identity platform authority.
pub const MICROSOFT_AUTHORITY: &str = "https://login.microsoftonline.com";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
/// Configured OpenID Connect providers.
pub struct OAuthSettings {
    /// Google sign-in, when `OAUTH_GOOGLE_*` is configured.
    pub google: Option<OidcClientSettings>,
    /// Microsoft sign-in (personal and work or school accounts), when
    /// `OAUTH_MICROSOFT_*` is configured.
    pub microsoft: Option<OidcClientSettings>,
}

#[derive(Clone, PartialEq, Eq)]
/// One OpenID Connect client registration.
///
/// Its `Debug` output redacts the client secret.
pub struct OidcClientSettings {
    /// OAuth client id; also the required ID-token audience.
    pub client_id: String,
    /// OAuth client secret, sent only to the token endpoint.
    pub client_secret: String,
    /// Exact callback URL registered with the provider.
    pub redirect_uri: Url,
    /// Expected ID-token issuer. For Microsoft this is the authority, and each
    /// token's issuer must be `{authority}/{tid}/v2.0`.
    pub issuer: String,
    /// Authorization endpoint the browser is sent to.
    pub authorization_url: Url,
    /// Token endpoint for the server-side code exchange.
    pub token_url: Url,
    /// JSON Web Key Set with the provider's signing keys.
    pub jwks_url: Url,
}

impl std::fmt::Debug for OidcClientSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcClientSettings")
            .field("client_id", &self.client_id)
            .field("client_secret", &"[REDACTED]")
            .field("redirect_uri", &self.redirect_uri.as_str())
            .field("issuer", &self.issuer)
            .field("authorization_url", &self.authorization_url.as_str())
            .field("token_url", &self.token_url.as_str())
            .field("jwks_url", &self.jwks_url.as_str())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Lifetimes of the one-time tokens sent by email.
pub struct EmailTokenSettings {
    /// Lifetime of an email verification link (1 hour to 7 days).
    pub verification_ttl: Duration,
    /// Lifetime of a password-reset link (5 minutes to 24 hours).
    pub password_reset_ttl: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Transport security used for the SMTP connection.
pub enum SmtpTlsMode {
    /// Plain-text SMTP. Only accepted with `APP_ENV=development` (local Mailpit).
    None,
    /// Connect in plain text, then upgrade with `STARTTLS` (required to succeed).
    StartTls,
    /// Implicit TLS from the first byte (SMTPS, usually port 465).
    Tls,
}

impl FromStr for SmtpTlsMode {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "starttls" => Ok(Self::StartTls),
            "tls" => Ok(Self::Tls),
            _ => Err(()),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
/// SMTP delivery settings for the mail worker.
///
/// Its `Debug` output redacts the SMTP password.
pub struct MailSettings {
    /// SMTP relay host name.
    pub smtp_host: String,
    /// SMTP relay port.
    pub smtp_port: u16,
    /// Transport security for the relay connection.
    pub smtp_tls: SmtpTlsMode,
    /// Optional SMTP username; always paired with [`Self::smtp_password`].
    pub smtp_username: Option<String>,
    /// Optional SMTP password; always paired with [`Self::smtp_username`].
    pub smtp_password: Option<String>,
    /// Connect and command timeout for one delivery attempt.
    pub smtp_timeout: Duration,
    /// `From` mailbox, such as `School <no-reply@example.edu>`. The mail worker
    /// refuses to start without it.
    pub from: Option<String>,
    /// Deliveries attempted per message before it is moved to the dead-letter stream.
    pub max_delivery_attempts: u32,
}

impl std::fmt::Debug for MailSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailSettings")
            .field("smtp_host", &self.smtp_host)
            .field("smtp_port", &self.smtp_port)
            .field("smtp_tls", &self.smtp_tls)
            .field("smtp_username", &self.smtp_username)
            .field(
                "smtp_password",
                &self.smtp_password.as_ref().map(|_| "[REDACTED]"),
            )
            .field("smtp_timeout", &self.smtp_timeout)
            .field("from", &self.from)
            .field("max_delivery_attempts", &self.max_delivery_attempts)
            .finish()
    }
}

/// Token-bucket size and refill rate for one policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BucketSettings {
    /// Largest burst allowed.
    pub capacity: u32,
    /// Tokens refilled per minute.
    pub refill_per_minute: u32,
}

/// Rate-limiting settings. Auth policies always fail closed; that is not configurable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateLimitSettings {
    /// Master switch. Disabling removes all throttling, including on auth routes.
    pub enabled: bool,
    /// Proxy ranges whose `X-Forwarded-For` is trusted. Empty means never trust it.
    pub trusted_proxies: Vec<crate::middleware::rate_limit::cidr::Cidr>,
    /// Per-IP limit for all traffic.
    pub general_ip: BucketSettings,
    /// Per-IP limit for authentication routes.
    pub auth_ip: BucketSettings,
    /// Per-account limit for authentication attempts.
    pub auth_account: BucketSettings,
    /// Per-IP limit for the cookie routes (refresh, logout).
    pub auth_refresh: BucketSettings,
    /// Per-IP limit for the email-link routes (verify, resend, forgot, reset).
    pub auth_recovery_ip: BucketSettings,
    /// Per-address limit for requests that send email (resend, forgot).
    pub auth_email: BucketSettings,
    /// Per-user limit for redeeming course join codes.
    pub course_join: BucketSettings,
    /// Maximum buckets held by the in-process fallback while Redis is down.
    pub fallback_max_entries: usize,
}

impl Default for RateLimitSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            trusted_proxies: Vec::new(),
            general_ip: BucketSettings {
                capacity: 120,
                refill_per_minute: 120,
            },
            auth_ip: BucketSettings {
                capacity: 10,
                refill_per_minute: 6,
            },
            auth_account: BucketSettings {
                capacity: 5,
                refill_per_minute: 1,
            },
            // As generous as general traffic: a campus NAT refreshes for many users.
            auth_refresh: BucketSettings {
                capacity: 120,
                refill_per_minute: 120,
            },
            auth_recovery_ip: BucketSettings {
                capacity: 10,
                refill_per_minute: 10,
            },
            auth_email: BucketSettings {
                capacity: 3,
                refill_per_minute: 1,
            },
            course_join: BucketSettings {
                capacity: 10,
                refill_per_minute: 5,
            },
            fallback_max_entries: 10_000,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
/// Settings for the dedicated Prometheus metrics listener.
///
/// Its `Debug` output redacts the scrape token.
pub struct MetricsSettings {
    /// Whether the metrics listener is started.
    pub enabled: bool,
    /// Address of the metrics listener, separate from the public API address.
    pub address: SocketAddr,
    /// Bearer token scrapers must present. Required for non-loopback addresses.
    pub bearer_token: Option<String>,
}

impl std::fmt::Debug for MetricsSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetricsSettings")
            .field("enabled", &self.enabled)
            .field("address", &self.address)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl Default for MetricsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            address: SocketAddr::from(([127, 0, 0, 1], 9090)),
            bearer_token: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Deployment environment of the running process.
pub enum Environment {
    /// Local development; logs are human-readable.
    Development,
    /// Pre-production deployment; logs are JSON.
    Staging,
    /// Production deployment; logs are JSON.
    Production,
}

impl Environment {
    /// Returns the lowercase name attached to log events.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Staging => "staging",
            Self::Production => "production",
        }
    }
}

impl FromStr for Environment {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "development" => Ok(Self::Development),
            "staging" => Ok(Self::Staging),
            "production" => Ok(Self::Production),
            _ => Err(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// HTTP-layer hardening settings.
pub struct HttpSettings {
    /// Whether the public deployment is served over HTTPS (for example behind a
    /// TLS-terminating proxy). `Strict-Transport-Security` is sent only when `true`.
    pub https_enabled: bool,
    /// `max-age` advertised in `Strict-Transport-Security`.
    pub hsts_max_age: Duration,
    /// Maximum accepted request body size in bytes.
    pub max_body_bytes: usize,
    /// Cross-origin resource sharing policy.
    pub cors: CorsSettings,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            https_enabled: false,
            hsts_max_age: Duration::from_secs(31_536_000),
            max_body_bytes: 1024 * 1024,
            cors: CorsSettings::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Allowlist-based CORS policy. An empty origin list disables cross-origin access.
pub struct CorsSettings {
    /// Exact frontend origins (`scheme://host[:port]`) allowed to call the API.
    pub allowed_origins: Vec<String>,
    /// HTTP methods permitted on cross-origin requests.
    pub allowed_methods: Vec<String>,
    /// Request headers permitted on cross-origin requests.
    pub allowed_headers: Vec<String>,
    /// Whether browsers may send credentials. Never combined with a wildcard.
    pub allow_credentials: bool,
    /// How long browsers may cache a preflight response.
    pub max_age: Duration,
}

impl Default for CorsSettings {
    fn default() -> Self {
        Self {
            allowed_origins: Vec::new(),
            allowed_methods: ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]
                .map(str::to_owned)
                .to_vec(),
            allowed_headers: [
                "authorization",
                "content-type",
                "x-csrf-protection",
                "x-request-id",
            ]
            .map(str::to_owned)
            .to_vec(),
            allow_credentials: false,
            max_age: Duration::from_secs(600),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Refresh-session lifetimes and refresh-cookie transport settings.
pub struct AuthSettings {
    /// Lifetime of each individual refresh token.
    pub refresh_token_ttl: Duration,
    /// Absolute lifetime of a session family, regardless of how often it rotates.
    pub refresh_family_max_lifetime: Duration,
    /// Whether the refresh cookie carries `Secure`. Only `APP_ENV=development`
    /// may turn it off; browsers already treat `http://localhost` as secure.
    pub refresh_cookie_secure: bool,
}

#[derive(Clone)]
/// Settings for signing and verifying EdDSA (Ed25519) access tokens.
///
/// Its `Debug` output lists key ids only, never key material.
pub struct JwtSettings {
    /// Expected and issued `iss` claim.
    pub issuer: String,
    /// Expected and issued `aud` claim.
    pub audience: String,
    /// Lifetime of each issued access token, between [`MIN_ACCESS_TOKEN_TTL`] and
    /// [`MAX_ACCESS_TOKEN_TTL`].
    pub access_token_ttl: Duration,
    /// Allowance applied to `exp` and `iat` checks, at most [`MAX_JWT_CLOCK_SKEW`].
    pub clock_skew: Duration,
    /// The single key used to sign new tokens; tokens it signed are also accepted.
    pub signing_key: JwtSigningKey,
    /// Additional public keys accepted during key rotation. Never used for signing.
    pub verification_keys: Vec<JwtVerificationKey>,
}

impl std::fmt::Debug for JwtSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JwtSettings")
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .field("access_token_ttl", &self.access_token_ttl)
            .field("clock_skew", &self.clock_skew)
            .field("signing_key", &self.signing_key)
            .field("verification_keys", &self.verification_keys)
            .finish()
    }
}

#[cfg(test)]
impl JwtSettings {
    /// Parses JWT settings from key-value pairs with `APP_ENV=production`, for tests
    /// in other modules. Later pairs override earlier ones.
    pub(crate) fn from_pairs(values: &[(&str, &str)]) -> Result<Self, ConfigError> {
        let get = |key: &str| {
            values
                .iter()
                .rev()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        };
        jwt_settings(&get, Environment::Production)
    }
}

#[derive(Clone)]
/// The active Ed25519 signing key. `Debug` prints only the key id.
pub struct JwtSigningKey {
    /// Key id placed in the `kid` header of every issued token.
    pub kid: String,
    /// PKCS#8 DER private key. Secret: never log or serialize it.
    pkcs8_der: Vec<u8>,
    /// Raw 32-byte public key derived from the private key.
    pub public_key: [u8; 32],
}

impl JwtSigningKey {
    /// Returns the PKCS#8 DER private key for constructing the signer. Never log it.
    pub(crate) fn pkcs8_der(&self) -> &[u8] {
        &self.pkcs8_der
    }
}

impl std::fmt::Debug for JwtSigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JwtSigningKey")
            .field("kid", &self.kid)
            .field("private_key", &"<redacted>")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
/// A verification-only Ed25519 public key, identified by its key id.
pub struct JwtVerificationKey {
    /// Key id matched against the token's `kid` header.
    pub kid: String,
    /// Raw 32-byte public key.
    pub public_key: [u8; 32],
}

impl std::fmt::Debug for JwtVerificationKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JwtVerificationKey")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Lifetimes for the course catalogue cache. They bound how stale a cached read can be
/// when an invalidation is missed (for example because Redis was unreachable).
pub struct CourseCacheSettings {
    /// Lifetime of a cached single-course read.
    pub detail_ttl: Duration,
    /// Lifetime of a cached catalogue listing page.
    pub list_ttl: Duration,
    /// Lifetime of a cached "course not found" result.
    pub negative_ttl: Duration,
}

impl Default for CourseCacheSettings {
    fn default() -> Self {
        Self {
            detail_ttl: Duration::from_secs(300),
            list_ttl: Duration::from_secs(60),
            negative_ttl: Duration::from_secs(30),
        }
    }
}

#[derive(Clone)]
/// MySQL connection and pool configuration used by SeaORM.
pub struct DatabaseSettings {
    /// MySQL connection URL, including credentials and database name.
    pub url: String,
    /// Minimum number of connections retained by the pool.
    pub min_connections: u32,
    /// Maximum number of connections allowed in the pool.
    pub max_connections: u32,
    /// Maximum duration allowed when establishing a MySQL connection.
    pub connect_timeout: Duration,
    /// Maximum duration allowed while waiting for a pooled connection.
    pub acquire_timeout: Duration,
    /// Maximum duration allowed for one database operation.
    pub query_timeout: Duration,
    /// TLS verification policy applied to MySQL connections.
    pub tls_mode: DatabaseTlsMode,
    /// Optional path to an additional PEM-encoded certificate authority bundle.
    pub tls_ca_path: Option<PathBuf>,
}

#[derive(Clone, PartialEq, Eq)]
/// Secret that protects stored course join codes.
///
/// Its `Debug` output redacts the key.
pub struct JoinCodeSettings {
    key: [u8; 32],
}

impl JoinCodeSettings {
    /// Wraps a 256-bit key.
    pub fn from_key(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// The raw key, from which the lookup and encryption keys are derived. Never
    /// log it.
    pub fn key(&self) -> &[u8; 32] {
        &self.key
    }
}

impl std::fmt::Debug for JoinCodeSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JoinCodeSettings([REDACTED])")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// TLS policy used by the MySQL client.
pub enum DatabaseTlsMode {
    /// Do not negotiate TLS. This is reserved for the isolated local stack.
    Disabled,
    /// Attempt TLS but permit a plaintext fallback.
    Preferred,
    /// Require encrypted transport without certificate verification.
    Required,
    /// Require TLS and verify the certificate authority.
    VerifyCa,
    /// Require TLS and verify both the certificate authority and server hostname.
    VerifyIdentity,
}

impl DatabaseTlsMode {
    /// Converts the validated setting into SQLx's MySQL TLS mode.
    pub fn as_sqlx(self) -> MySqlSslMode {
        match self {
            Self::Disabled => MySqlSslMode::Disabled,
            Self::Preferred => MySqlSslMode::Preferred,
            Self::Required => MySqlSslMode::Required,
            Self::VerifyCa => MySqlSslMode::VerifyCa,
            Self::VerifyIdentity => MySqlSslMode::VerifyIdentity,
        }
    }

    /// Returns whether the mode performs certificate validation.
    fn verifies_certificate(self) -> bool {
        matches!(self, Self::VerifyCa | Self::VerifyIdentity)
    }
}

impl FromStr for DatabaseTlsMode {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "disabled" => Ok(Self::Disabled),
            "preferred" => Ok(Self::Preferred),
            "required" => Ok(Self::Required),
            "verify_ca" => Ok(Self::VerifyCa),
            "verify_identity" => Ok(Self::VerifyIdentity),
            _ => Err(()),
        }
    }
}

#[derive(Clone)]
/// Redis connection configuration.
pub struct RedisSettings {
    /// Redis connection URL using the `redis` or `rediss` scheme. It may contain a
    /// password, so this struct deliberately does not implement `Debug`.
    pub url: String,
    /// Maximum duration allowed when establishing or re-establishing a connection.
    pub connect_timeout: Duration,
    /// Maximum duration allowed for one Redis command, including reconnection.
    pub command_timeout: Duration,
    /// TLS policy applied to Redis connections.
    pub tls_mode: RedisTlsMode,
    /// Optional path to an additional PEM-encoded certificate authority.
    pub tls_ca_path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// TLS policy used by the Redis client.
pub enum RedisTlsMode {
    /// Do not use TLS. This is reserved for the isolated local stack.
    Disabled,
    /// Require encrypted transport without certificate or hostname verification.
    Required,
    /// Require TLS and verify the server certificate and hostname.
    Verify,
}

impl FromStr for RedisTlsMode {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "disabled" => Ok(Self::Disabled),
            "required" => Ok(Self::Required),
            "verify" => Ok(Self::Verify),
            _ => Err(()),
        }
    }
}

#[derive(Clone)]
/// OpenSearch endpoint and optional basic-auth credentials.
pub struct OpenSearchSettings {
    /// Base HTTP(S) URL for the OpenSearch node.
    pub url: Url,
    /// Optional basic-auth username; must be paired with [`Self::password`].
    pub username: Option<String>,
    /// Optional basic-auth password; must be paired with [`Self::username`].
    pub password: Option<String>,
}

impl Settings {
    /// Loads and validates settings from the process environment.
    ///
    /// A local `.env` file is loaded before environment variables are read. Existing
    /// process variables retain precedence.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when a required value is missing or any supplied value
    /// fails validation.
    pub fn from_env() -> Result<Self, ConfigError> {
        dotenvy::dotenv().ok();
        Self::from_source(|key| env::var(key).ok())
    }

    /// Builds valid settings from fixed local values, for tests in other modules.
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        use crate::features::auth::access_token::test_keys;

        Self::from_source(|key| match key {
            "DATABASE_URL" => Some("mysql://app:secret@localhost/app".to_owned()),
            "REDIS_URL" => Some("rediss://localhost:6379".to_owned()),
            "OPENSEARCH_URL" => Some("http://localhost:9200".to_owned()),
            "JWT_SIGNING_KEY_ID" => Some(test_keys::PRIMARY_KID.to_owned()),
            "JWT_SIGNING_KEY" => Some(test_keys::PRIMARY_PRIVATE.to_owned()),
            "COURSE_JOIN_CODE_KEY" => Some(BASE64.encode([7_u8; 32])),
            _ => None,
        })
        .expect("fixed test settings are valid")
    }

    /// Loads settings from an abstract key-value source.
    ///
    /// Keeping parsing independent from process-global environment mutation makes the
    /// configuration contract deterministic in unit tests.
    fn from_source(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let server_host = optional(&get, "APP_HOST", "0.0.0.0");
        let server_port = parse(&get, "APP_PORT", "3000")?;
        let database_url = required(&get, "DATABASE_URL")?;
        let parsed_database_url = validate_url_scheme("DATABASE_URL", &database_url, &["mysql"])?;
        if parsed_database_url.query_pairs().any(|(key, _)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "ssl-mode" | "sslmode" | "ssl-ca" | "sslca"
            )
        }) {
            return Err(ConfigError::DatabaseTlsInUrl);
        }
        database_url
            .parse::<MySqlConnectOptions>()
            .map_err(|_| ConfigError::InvalidUrl("DATABASE_URL"))?;

        let min_connections = parse(&get, "DATABASE_MIN_CONNECTIONS", "0")?;
        let max_connections = parse(&get, "DATABASE_MAX_CONNECTIONS", "10")?;
        if max_connections == 0 || min_connections > max_connections {
            return Err(ConfigError::InvalidPoolLimits {
                min: min_connections,
                max: max_connections,
            });
        }

        let redis_url = required(&get, "REDIS_URL")?;
        let parsed_redis_url = validate_url_scheme("REDIS_URL", &redis_url, &["redis", "rediss"])?;
        let redis_tls_mode: RedisTlsMode = parse(&get, "REDIS_TLS_MODE", "verify")?;
        let uses_tls_scheme = parsed_redis_url.scheme() == "rediss";
        if uses_tls_scheme != (redis_tls_mode != RedisTlsMode::Disabled) {
            return Err(ConfigError::RedisTlsSchemeMismatch);
        }
        let redis_connect_timeout = duration(&get, "REDIS_CONNECT_TIMEOUT_MS", "2000")?;
        let redis_command_timeout = duration(&get, "REDIS_COMMAND_TIMEOUT_MS", "1000")?;
        let redis_tls_ca_path = non_empty(get("REDIS_TLS_CA_PATH")).map(PathBuf::from);
        if let Some(path) = redis_tls_ca_path.as_ref() {
            if redis_tls_mode != RedisTlsMode::Verify {
                return Err(ConfigError::RedisTlsCaRequiresVerify);
            }
            if !path.is_file() || std::fs::File::open(path).is_err() {
                return Err(ConfigError::InvalidRedisTlsCaPath(path.clone()));
            }
        }

        let opensearch_url_raw = required(&get, "OPENSEARCH_URL")?;
        let opensearch_url =
            validate_url_scheme("OPENSEARCH_URL", &opensearch_url_raw, &["http", "https"])?;
        let username = non_empty(get("OPENSEARCH_USERNAME"));
        let password = non_empty(get("OPENSEARCH_PASSWORD"));
        if username.is_some() != password.is_some() {
            return Err(ConfigError::IncompleteOpenSearchCredentials);
        }

        let health_check_timeout_ms: u64 = parse(&get, "HEALTH_CHECK_TIMEOUT_MS", "2000")?;
        if health_check_timeout_ms == 0 {
            return Err(ConfigError::ZeroDuration("HEALTH_CHECK_TIMEOUT_MS"));
        }
        let shutdown_timeout = duration(&get, "SHUTDOWN_TIMEOUT_MS", "10000")?;
        let database_connect_timeout = duration(&get, "DATABASE_CONNECT_TIMEOUT_MS", "2000")?;
        let database_acquire_timeout = duration(&get, "DATABASE_ACQUIRE_TIMEOUT_MS", "2000")?;
        let database_query_timeout = duration(&get, "DATABASE_QUERY_TIMEOUT_MS", "5000")?;
        let database_tls_mode: DatabaseTlsMode =
            parse(&get, "DATABASE_TLS_MODE", "verify_identity")?;
        let database_tls_ca_path = non_empty(get("DATABASE_TLS_CA_PATH")).map(PathBuf::from);
        if let Some(path) = database_tls_ca_path.as_ref() {
            if !database_tls_mode.verifies_certificate() {
                return Err(ConfigError::TlsCaRequiresVerification);
            }
            if !path.is_file() || std::fs::File::open(path).is_err() {
                return Err(ConfigError::InvalidTlsCaPath(path.clone()));
            }
        }

        let refresh_token_ttl = seconds(&get, "REFRESH_TOKEN_TTL_SECONDS", "604800")?;
        let refresh_family_max_lifetime =
            seconds(&get, "REFRESH_FAMILY_MAX_LIFETIME_SECONDS", "2592000")?;
        if refresh_family_max_lifetime < refresh_token_ttl {
            return Err(ConfigError::InvalidAuthLifetimes);
        }

        let course_cache = CourseCacheSettings {
            detail_ttl: seconds(&get, "COURSE_CACHE_DETAIL_TTL_SECONDS", "300")?,
            list_ttl: seconds(&get, "COURSE_CACHE_LIST_TTL_SECONDS", "60")?,
            negative_ttl: seconds(&get, "COURSE_CACHE_NEGATIVE_TTL_SECONDS", "30")?,
        };
        if course_cache.list_ttl > course_cache.detail_ttl
            || course_cache.negative_ttl > course_cache.detail_ttl
        {
            return Err(ConfigError::InvalidCourseCacheTtls);
        }

        let environment: Environment = parse(&get, "APP_ENV", "production")?;
        let jwt = jwt_settings(&get, environment)?;
        let join_codes = join_code_settings(&get, environment)?;
        let refresh_cookie_secure = parse_bool(&get, "AUTH_REFRESH_COOKIE_SECURE", "true")?;
        if !refresh_cookie_secure && environment != Environment::Development {
            return Err(ConfigError::InsecureRefreshCookieOutsideDevelopment);
        }

        let settings = Self {
            server_host,
            server_port,
            database: DatabaseSettings {
                url: database_url,
                min_connections,
                max_connections,
                connect_timeout: database_connect_timeout,
                acquire_timeout: database_acquire_timeout,
                query_timeout: database_query_timeout,
                tls_mode: database_tls_mode,
                tls_ca_path: database_tls_ca_path,
            },
            redis: RedisSettings {
                url: redis_url,
                connect_timeout: redis_connect_timeout,
                command_timeout: redis_command_timeout,
                tls_mode: redis_tls_mode,
                tls_ca_path: redis_tls_ca_path,
            },
            opensearch: OpenSearchSettings {
                url: opensearch_url,
                username,
                password,
            },
            auth: AuthSettings {
                refresh_token_ttl,
                refresh_family_max_lifetime,
                refresh_cookie_secure,
            },
            jwt,
            join_codes,
            course_cache,
            health_check_timeout: Duration::from_millis(health_check_timeout_ms),
            shutdown_timeout,
            log_filter: optional(&get, "RUST_LOG", "backend_api=info,tower_http=info"),
            environment,
            service_name: optional(&get, "SERVICE_NAME", "school-api"),
            http: http_settings(&get)?,
            metrics: metrics_settings(&get)?,
            rate_limit: rate_limit_settings(&get)?,
            mail: mail_settings(&get, environment)?,
            email_tokens: EmailTokenSettings {
                verification_ttl: bounded_seconds(
                    &get,
                    "EMAIL_VERIFICATION_TTL_SECONDS",
                    "86400",
                    Duration::from_secs(60 * 60),
                    Duration::from_secs(7 * 24 * 60 * 60),
                )?,
                password_reset_ttl: bounded_seconds(
                    &get,
                    "PASSWORD_RESET_TTL_SECONDS",
                    "1800",
                    Duration::from_secs(5 * 60),
                    Duration::from_secs(24 * 60 * 60),
                )?,
            },
            frontend_base_url: frontend_base_url(&get, environment)?,
            oauth: OAuthSettings {
                google: google_client(&get, environment)?,
                microsoft: microsoft_client(&get, environment)?,
            },
        };
        let any_provider = settings.oauth.google.is_some() || settings.oauth.microsoft.is_some();
        if any_provider && settings.frontend_base_url.is_none() {
            return Err(ConfigError::OAuthRequiresFrontend);
        }

        let server_address = settings.server_address()?;
        if settings.metrics.enabled && settings.metrics.address == server_address {
            return Err(ConfigError::MetricsAddressConflict);
        }
        Ok(settings)
    }

    /// Combines the configured HTTP host and port into a socket address.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidSocketAddress`] when the two values do not form
    /// a valid IP socket address.
    pub fn server_address(&self) -> Result<SocketAddr, ConfigError> {
        SocketAddr::from_str(&format!("{}:{}", self.server_host, self.server_port)).map_err(|_| {
            ConfigError::InvalidSocketAddress {
                host: self.server_host.clone(),
                port: self.server_port,
            }
        })
    }
}

/// Loads the join-code key: base64 of exactly 32 bytes, and not the published
/// development key outside development.
fn join_code_settings(
    get: &impl Fn(&str) -> Option<String>,
    environment: Environment,
) -> Result<JoinCodeSettings, ConfigError> {
    let key: [u8; 32] = BASE64
        .decode(required(get, "COURSE_JOIN_CODE_KEY")?.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(ConfigError::InvalidJoinCodeKey)?;
    if key == DEV_JOIN_CODE_KEY && environment != Environment::Development {
        return Err(ConfigError::DevJoinCodeKeyOutsideDevelopment);
    }
    Ok(JoinCodeSettings::from_key(key))
}

/// Loads and validates access-token settings.
///
/// Keys are decoded and parsed here so a bad key fails startup with a message that
/// names the variable but never echoes its value.
fn jwt_settings(
    get: &impl Fn(&str) -> Option<String>,
    environment: Environment,
) -> Result<JwtSettings, ConfigError> {
    let issuer = jwt_identifier(get, "JWT_ISSUER")?;
    let audience = jwt_identifier(get, "JWT_AUDIENCE")?;
    let access_token_ttl = bounded_seconds(
        get,
        "JWT_ACCESS_TOKEN_TTL_SECONDS",
        "900",
        MIN_ACCESS_TOKEN_TTL,
        MAX_ACCESS_TOKEN_TTL,
    )?;
    let clock_skew = bounded_seconds(
        get,
        "JWT_CLOCK_SKEW_SECONDS",
        "30",
        Duration::ZERO,
        MAX_JWT_CLOCK_SKEW,
    )?;

    let signing_kid = jwt_key_id("JWT_SIGNING_KEY_ID", required(get, "JWT_SIGNING_KEY_ID")?)?;
    let pkcs8_der = BASE64
        .decode(required(get, "JWT_SIGNING_KEY")?.trim())
        .map_err(|_| ConfigError::InvalidJwtKey("JWT_SIGNING_KEY"))?;
    let public_key = SigningKey::from_pkcs8_der(&pkcs8_der)
        .map_err(|_| ConfigError::InvalidJwtKey("JWT_SIGNING_KEY"))?
        .verifying_key()
        .to_bytes();

    let mut verification_keys: Vec<JwtVerificationKey> = Vec::new();
    for entry in csv(get("JWT_VERIFICATION_KEYS")) {
        let (kid, key) = entry
            .split_once(':')
            .ok_or(ConfigError::InvalidJwtKey("JWT_VERIFICATION_KEYS"))?;
        let kid = jwt_key_id("JWT_VERIFICATION_KEYS", kid.trim().to_owned())?;
        let der = BASE64
            .decode(key.trim())
            .map_err(|_| ConfigError::InvalidJwtKey("JWT_VERIFICATION_KEYS"))?;
        let public_key = VerifyingKey::from_public_key_der(&der)
            .map_err(|_| ConfigError::InvalidJwtKey("JWT_VERIFICATION_KEYS"))?
            .to_bytes();
        if kid == signing_kid || verification_keys.iter().any(|existing| existing.kid == kid) {
            return Err(ConfigError::DuplicateJwtKeyId);
        }
        verification_keys.push(JwtVerificationKey { kid, public_key });
    }
    if verification_keys.len() > MAX_JWT_VERIFICATION_KEYS {
        return Err(ConfigError::TooManyJwtVerificationKeys);
    }

    let uses_dev_key = public_key == DEV_JWT_PUBLIC_KEY
        || verification_keys
            .iter()
            .any(|key| key.public_key == DEV_JWT_PUBLIC_KEY);
    if uses_dev_key && environment != Environment::Development {
        return Err(ConfigError::DevJwtKeyOutsideDevelopment);
    }

    Ok(JwtSettings {
        issuer,
        audience,
        access_token_ttl,
        clock_skew,
        signing_key: JwtSigningKey {
            kid: signing_kid,
            pkcs8_der,
            public_key,
        },
        verification_keys,
    })
}

/// Reads an issuer or audience: non-empty, at most 256 characters, no whitespace.
fn jwt_identifier(
    get: &impl Fn(&str) -> Option<String>,
    key: &'static str,
) -> Result<String, ConfigError> {
    let value = optional(get, key, "school-api");
    if value.chars().count() > MAX_JWT_IDENTIFIER_LEN || value.chars().any(char::is_whitespace) {
        return Err(ConfigError::InvalidValue { key, value });
    }
    Ok(value)
}

/// Validates a key id: 1-64 characters of `A-Z a-z 0-9 . _ -`.
fn jwt_key_id(key: &'static str, kid: String) -> Result<String, ConfigError> {
    let valid = !kid.is_empty()
        && kid.len() <= MAX_JWT_KEY_ID_LEN
        && kid
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid {
        Ok(kid)
    } else {
        Err(ConfigError::InvalidJwtKeyId(key))
    }
}

/// Parses a whole-second duration that must lie within `min..=max`.
fn bounded_seconds(
    get: &impl Fn(&str) -> Option<String>,
    key: &'static str,
    default: &str,
    min: Duration,
    max: Duration,
) -> Result<Duration, ConfigError> {
    let seconds: u64 = parse(get, key, default)?;
    let value = Duration::from_secs(seconds);
    if value < min || value > max {
        return Err(ConfigError::OutOfRange {
            key,
            min: min.as_secs(),
            max: max.as_secs(),
        });
    }
    Ok(value)
}

/// Loads and validates the metrics listener settings.
///
/// A non-loopback listener must be protected by `METRICS_BEARER_TOKEN`.
fn metrics_settings(get: &impl Fn(&str) -> Option<String>) -> Result<MetricsSettings, ConfigError> {
    let enabled = parse_bool(get, "METRICS_ENABLED", "true")?;
    let address: SocketAddr = parse(get, "METRICS_ADDR", "127.0.0.1:9090")?;
    let bearer_token = non_empty(get("METRICS_BEARER_TOKEN"));
    if enabled && !address.ip().is_loopback() && bearer_token.is_none() {
        return Err(ConfigError::MetricsTokenRequired);
    }
    Ok(MetricsSettings {
        enabled,
        address,
        bearer_token,
    })
}

/// Loads and validates rate-limit settings.
///
/// Authentication limits may not be looser than the general limit, so a typo cannot
/// leave login less protected than ordinary traffic.
fn rate_limit_settings(
    get: &impl Fn(&str) -> Option<String>,
) -> Result<RateLimitSettings, ConfigError> {
    let defaults = RateLimitSettings::default();
    let bucket = |capacity_key: &'static str,
                  refill_key: &'static str,
                  default: BucketSettings|
     -> Result<BucketSettings, ConfigError> {
        let capacity: u32 = parse(get, capacity_key, &default.capacity.to_string())?;
        let refill_per_minute: u32 =
            parse(get, refill_key, &default.refill_per_minute.to_string())?;
        if !(1..=100_000).contains(&capacity) {
            return Err(ConfigError::InvalidValue {
                key: capacity_key,
                value: capacity.to_string(),
            });
        }
        if !(1..=600_000).contains(&refill_per_minute) {
            return Err(ConfigError::InvalidValue {
                key: refill_key,
                value: refill_per_minute.to_string(),
            });
        }
        Ok(BucketSettings {
            capacity,
            refill_per_minute,
        })
    };
    let general_ip = bucket(
        "RATE_LIMIT_GENERAL_IP_CAPACITY",
        "RATE_LIMIT_GENERAL_IP_REFILL_PER_MINUTE",
        defaults.general_ip,
    )?;
    let auth_ip = bucket(
        "RATE_LIMIT_AUTH_IP_CAPACITY",
        "RATE_LIMIT_AUTH_IP_REFILL_PER_MINUTE",
        defaults.auth_ip,
    )?;
    let auth_account = bucket(
        "RATE_LIMIT_AUTH_ACCOUNT_CAPACITY",
        "RATE_LIMIT_AUTH_ACCOUNT_REFILL_PER_MINUTE",
        defaults.auth_account,
    )?;
    let auth_refresh = bucket(
        "RATE_LIMIT_AUTH_REFRESH_IP_CAPACITY",
        "RATE_LIMIT_AUTH_REFRESH_IP_REFILL_PER_MINUTE",
        defaults.auth_refresh,
    )?;
    let auth_recovery_ip = bucket(
        "RATE_LIMIT_AUTH_RECOVERY_IP_CAPACITY",
        "RATE_LIMIT_AUTH_RECOVERY_IP_REFILL_PER_MINUTE",
        defaults.auth_recovery_ip,
    )?;
    let auth_email = bucket(
        "RATE_LIMIT_AUTH_EMAIL_CAPACITY",
        "RATE_LIMIT_AUTH_EMAIL_REFILL_PER_MINUTE",
        defaults.auth_email,
    )?;
    let course_join = bucket(
        "RATE_LIMIT_COURSE_JOIN_CAPACITY",
        "RATE_LIMIT_COURSE_JOIN_REFILL_PER_MINUTE",
        defaults.course_join,
    )?;
    for ip_policy in [&auth_ip, &auth_refresh, &auth_recovery_ip] {
        if ip_policy.capacity > general_ip.capacity
            || ip_policy.refill_per_minute > general_ip.refill_per_minute
        {
            return Err(ConfigError::AuthRateLimitLooserThanGeneral);
        }
    }
    let fallback_max_entries: usize = parse(get, "RATE_LIMIT_FALLBACK_MAX_ENTRIES", "10000")?;
    if !(1..=1_000_000).contains(&fallback_max_entries) {
        return Err(ConfigError::InvalidValue {
            key: "RATE_LIMIT_FALLBACK_MAX_ENTRIES",
            value: fallback_max_entries.to_string(),
        });
    }
    let trusted_proxies = csv(get("TRUSTED_PROXY_CIDRS"))
        .into_iter()
        .map(|value| {
            value
                .parse()
                .map_err(|_| ConfigError::InvalidTrustedProxy(value))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(RateLimitSettings {
        enabled: parse_bool(get, "RATE_LIMIT_ENABLED", "true")?,
        trusted_proxies,
        general_ip,
        auth_ip,
        auth_account,
        auth_refresh,
        auth_recovery_ip,
        auth_email,
        course_join,
        fallback_max_entries,
    })
}

/// Loads and validates HTTP hardening settings (CORS, body limit, HSTS).
fn http_settings(get: &impl Fn(&str) -> Option<String>) -> Result<HttpSettings, ConfigError> {
    let https_enabled = parse_bool(get, "HTTP_HTTPS_ENABLED", "false")?;
    let hsts_seconds: u64 = parse(get, "HTTP_HSTS_MAX_AGE_SECS", "31536000")?;
    let max_body_bytes: usize = parse(get, "HTTP_MAX_BODY_BYTES", "1048576")?;
    if max_body_bytes == 0 {
        return Err(ConfigError::ZeroDuration("HTTP_MAX_BODY_BYTES"));
    }

    let defaults = CorsSettings::default();
    let allowed_origins = csv(get("CORS_ALLOWED_ORIGINS"))
        .into_iter()
        .map(|origin| normalize_origin(&origin))
        .collect::<Result<Vec<_>, _>>()?;
    let allowed_methods = match non_empty(get("CORS_ALLOWED_METHODS")) {
        Some(value) => csv(Some(value))
            .into_iter()
            .map(|method| {
                let method = method.to_ascii_uppercase();
                axum::http::Method::from_bytes(method.as_bytes())
                    .ok()
                    .filter(|_| method != "*")
                    .map(|_| method.clone())
                    .ok_or(())
                    .map_err(|_| ConfigError::InvalidValue {
                        key: "CORS_ALLOWED_METHODS",
                        value: method,
                    })
            })
            .collect::<Result<Vec<_>, _>>()?,
        None => defaults.allowed_methods,
    };
    let allowed_headers = match non_empty(get("CORS_ALLOWED_HEADERS")) {
        Some(value) => csv(Some(value))
            .into_iter()
            .map(|header| {
                axum::http::HeaderName::from_bytes(header.as_bytes())
                    .ok()
                    .filter(|_| header != "*")
                    .map(|name| name.as_str().to_owned())
                    .ok_or(())
                    .map_err(|_| ConfigError::InvalidValue {
                        key: "CORS_ALLOWED_HEADERS",
                        value: header,
                    })
            })
            .collect::<Result<Vec<_>, _>>()?,
        None => defaults.allowed_headers,
    };
    let max_age_seconds: u64 = parse(get, "CORS_MAX_AGE_SECS", "600")?;

    Ok(HttpSettings {
        https_enabled,
        hsts_max_age: Duration::from_secs(hsts_seconds),
        max_body_bytes,
        cors: CorsSettings {
            allowed_origins,
            allowed_methods,
            allowed_headers,
            allow_credentials: parse_bool(get, "CORS_ALLOW_CREDENTIALS", "false")?,
            max_age: Duration::from_secs(max_age_seconds),
        },
    })
}

/// Parses SMTP delivery settings.
///
/// Plain-text SMTP is refused outside development, so a misconfiguration cannot
/// send verification and reset links over an unencrypted connection.
fn mail_settings(
    get: &impl Fn(&str) -> Option<String>,
    environment: Environment,
) -> Result<MailSettings, ConfigError> {
    let smtp_tls: SmtpTlsMode = parse(get, "SMTP_TLS", "starttls")?;
    if smtp_tls == SmtpTlsMode::None && environment != Environment::Development {
        return Err(ConfigError::InsecureSmtpOutsideDevelopment);
    }
    let smtp_username = non_empty(get("SMTP_USERNAME"));
    let smtp_password = non_empty(get("SMTP_PASSWORD"));
    if smtp_username.is_some() != smtp_password.is_some() {
        return Err(ConfigError::IncompleteSmtpCredentials);
    }
    let from = non_empty(get("MAIL_FROM"));
    if let Some(from) = from.as_ref() {
        from.parse::<lettre::message::Mailbox>()
            .map_err(|_| ConfigError::InvalidMailFrom)?;
    }
    let max_delivery_attempts: u32 = parse(get, "MAIL_MAX_DELIVERY_ATTEMPTS", "5")?;
    if !(1..=20).contains(&max_delivery_attempts) {
        return Err(ConfigError::OutOfRange {
            key: "MAIL_MAX_DELIVERY_ATTEMPTS",
            min: 1,
            max: 20,
        });
    }
    Ok(MailSettings {
        smtp_host: optional(get, "SMTP_HOST", "localhost"),
        smtp_port: parse(get, "SMTP_PORT", "587")?,
        smtp_tls,
        smtp_username,
        smtp_password,
        smtp_timeout: duration(get, "SMTP_TIMEOUT_MS", "10000")?,
        from,
        max_delivery_attempts,
    })
}

/// Parses an OAuth URL; it must be HTTPS outside development and carry no
/// fragment or credentials.
fn oauth_url(environment: Environment, key: &'static str, value: &str) -> Result<Url, ConfigError> {
    let url = validate_url_scheme(key, value, &["http", "https"])?;
    if url.scheme() != "https" && environment != Environment::Development {
        return Err(ConfigError::InsecureOAuthUrl(key));
    }
    if url.fragment().is_some() || !url.username().is_empty() || url.password().is_some() {
        return Err(ConfigError::InvalidUrl(key));
    }
    Ok(url)
}

/// A provider's client id, secret and redirect URI.
struct OidcRegistration {
    client_id: String,
    client_secret: String,
    redirect_uri: Url,
}

/// Parses a provider's client registration from `<prefix>_CLIENT_ID`,
/// `_CLIENT_SECRET` and `_REDIRECT_URI`.
///
/// The provider is disabled when all three are unset; setting only some is an
/// error. The redirect URI must be HTTPS outside development, with no query.
fn oidc_registration(
    get: &impl Fn(&str) -> Option<String>,
    environment: Environment,
    keys: [&'static str; 3],
) -> Result<Option<OidcRegistration>, ConfigError> {
    let [id_key, secret_key, redirect_key] = keys;
    let values = (
        non_empty(get(id_key)),
        non_empty(get(secret_key)),
        non_empty(get(redirect_key)),
    );
    let (Some(client_id), Some(client_secret), Some(redirect_uri)) = values.clone() else {
        if values.0.is_some() || values.1.is_some() || values.2.is_some() {
            return Err(ConfigError::IncompleteOAuthClient(id_key));
        }
        return Ok(None);
    };
    let redirect_uri = oauth_url(environment, redirect_key, &redirect_uri)?;
    if redirect_uri.query().is_some() {
        return Err(ConfigError::InvalidUrl(redirect_key));
    }
    Ok(Some(OidcRegistration {
        client_id,
        client_secret,
        redirect_uri,
    }))
}

/// Parses Google sign-in. Endpoints default to Google's production values and
/// may be overridden for tests.
fn google_client(
    get: &impl Fn(&str) -> Option<String>,
    environment: Environment,
) -> Result<Option<OidcClientSettings>, ConfigError> {
    let Some(registration) = oidc_registration(
        get,
        environment,
        [
            "OAUTH_GOOGLE_CLIENT_ID",
            "OAUTH_GOOGLE_CLIENT_SECRET",
            "OAUTH_GOOGLE_REDIRECT_URI",
        ],
    )?
    else {
        return Ok(None);
    };
    let endpoint = |key: &'static str, default: &str| {
        oauth_url(environment, key, &optional(get, key, default))
    };
    Ok(Some(OidcClientSettings {
        client_id: registration.client_id,
        client_secret: registration.client_secret,
        redirect_uri: registration.redirect_uri,
        issuer: optional(get, "OAUTH_GOOGLE_ISSUER", GOOGLE_ISSUER),
        authorization_url: endpoint(
            "OAUTH_GOOGLE_AUTHORIZATION_URL",
            "https://accounts.google.com/o/oauth2/v2/auth",
        )?,
        token_url: endpoint(
            "OAUTH_GOOGLE_TOKEN_URL",
            "https://oauth2.googleapis.com/token",
        )?,
        jwks_url: endpoint(
            "OAUTH_GOOGLE_JWKS_URL",
            "https://www.googleapis.com/oauth2/v3/certs",
        )?,
    }))
}

/// Parses Microsoft sign-in on the multi-tenant `common` endpoints.
///
/// Every URL derives from `OAUTH_MICROSOFT_AUTHORITY` (the Microsoft identity
/// platform by default). The stored `issuer` is the authority; the expected
/// issuer of each token is `{authority}/{tid}/v2.0` for the token's own tenant.
fn microsoft_client(
    get: &impl Fn(&str) -> Option<String>,
    environment: Environment,
) -> Result<Option<OidcClientSettings>, ConfigError> {
    let Some(registration) = oidc_registration(
        get,
        environment,
        [
            "OAUTH_MICROSOFT_CLIENT_ID",
            "OAUTH_MICROSOFT_CLIENT_SECRET",
            "OAUTH_MICROSOFT_REDIRECT_URI",
        ],
    )?
    else {
        return Ok(None);
    };
    let key = "OAUTH_MICROSOFT_AUTHORITY";
    let authority = optional(get, key, MICROSOFT_AUTHORITY);
    let authority = authority.trim_end_matches('/');
    let parsed = oauth_url(environment, key, authority)?;
    if parsed.query().is_some() {
        return Err(ConfigError::InvalidUrl(key));
    }
    let endpoint = |path: &str| oauth_url(environment, key, &format!("{authority}{path}"));
    Ok(Some(OidcClientSettings {
        client_id: registration.client_id,
        client_secret: registration.client_secret,
        redirect_uri: registration.redirect_uri,
        issuer: authority.to_owned(),
        authorization_url: endpoint("/common/oauth2/v2.0/authorize")?,
        token_url: endpoint("/common/oauth2/v2.0/token")?,
        jwks_url: endpoint("/common/discovery/v2.0/keys")?,
    }))
}

/// Parses the optional browser-application origin used in email links.
///
/// Links carry one-time tokens, so the origin must be HTTPS outside development.
fn frontend_base_url(
    get: &impl Fn(&str) -> Option<String>,
    environment: Environment,
) -> Result<Option<Url>, ConfigError> {
    let Some(value) = non_empty(get("FRONTEND_BASE_URL")) else {
        return Ok(None);
    };
    let origin = normalize_origin(&value).map_err(|_| ConfigError::InvalidFrontendBaseUrl)?;
    let url = Url::parse(&origin).map_err(|_| ConfigError::InvalidFrontendBaseUrl)?;
    if url.scheme() != "https" && environment != Environment::Development {
        return Err(ConfigError::InsecureFrontendBaseUrl);
    }
    Ok(Some(url))
}

/// Parses a `true`/`false` flag from a configuration source.
fn parse_bool(
    get: &impl Fn(&str) -> Option<String>,
    key: &'static str,
    default: &str,
) -> Result<bool, ConfigError> {
    let value = optional(get, key, default);
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(ConfigError::InvalidValue { key, value }),
    }
}

/// Splits a comma-separated value into trimmed, non-empty items.
fn csv(value: Option<String>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Validates a CORS origin and returns its canonical `scheme://host[:port]` form.
///
/// Wildcards, paths, queries, fragments and credentials are rejected so the allowlist
/// can only ever contain exact origins.
fn normalize_origin(value: &str) -> Result<String, ConfigError> {
    let invalid = || ConfigError::InvalidCorsOrigin(value.to_owned());
    let url = Url::parse(value).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(url.origin().ascii_serialization())
}

/// Reads a required, non-blank value from a configuration source.
fn required(
    get: &impl Fn(&str) -> Option<String>,
    key: &'static str,
) -> Result<String, ConfigError> {
    non_empty(get(key)).ok_or(ConfigError::Missing(key))
}

/// Reads a non-blank value or returns its configured default.
fn optional(get: &impl Fn(&str) -> Option<String>, key: &str, default: &str) -> String {
    non_empty(get(key)).unwrap_or_else(|| default.to_owned())
}

/// Converts blank strings into missing values.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

/// Parses a typed value from a configuration source or its default.
fn parse<T>(
    get: &impl Fn(&str) -> Option<String>,
    key: &'static str,
    default: &str,
) -> Result<T, ConfigError>
where
    T: FromStr,
{
    let value = optional(get, key, default);
    value
        .parse()
        .map_err(|_| ConfigError::InvalidValue { key, value })
}

/// Parses a nonzero millisecond duration from a configuration source.
fn duration(
    get: &impl Fn(&str) -> Option<String>,
    key: &'static str,
    default: &str,
) -> Result<Duration, ConfigError> {
    let milliseconds: u64 = parse(get, key, default)?;
    if milliseconds == 0 {
        return Err(ConfigError::ZeroDuration(key));
    }
    Ok(Duration::from_millis(milliseconds))
}

/// Parses a nonzero second duration no longer than the maximum Redis TTL.
fn seconds(
    get: &impl Fn(&str) -> Option<String>,
    key: &'static str,
    default: &str,
) -> Result<Duration, ConfigError> {
    let seconds: u64 = parse(get, key, default)?;
    if seconds == 0 {
        return Err(ConfigError::ZeroDuration(key));
    }
    let value = Duration::from_secs(seconds);
    if value > crate::infrastructure::MAX_TTL {
        return Err(ConfigError::InvalidValue {
            key,
            value: seconds.to_string(),
        });
    }
    Ok(value)
}

/// Parses a URL and restricts it to an explicit set of schemes.
fn validate_url_scheme(
    key: &'static str,
    value: &str,
    allowed_schemes: &[&str],
) -> Result<Url, ConfigError> {
    let parsed = Url::parse(value).map_err(|_| ConfigError::InvalidUrl(key))?;
    if !allowed_schemes.contains(&parsed.scheme()) {
        return Err(ConfigError::InvalidUrlScheme {
            key,
            expected: allowed_schemes.join(" or "),
        });
    }
    Ok(parsed)
}

#[derive(Debug, Error, PartialEq, Eq)]
/// Validation failures produced while loading [`Settings`].
pub enum ConfigError {
    /// A required environment variable was not set or contained only whitespace.
    #[error("missing required environment variable {0}")]
    Missing(&'static str),
    /// An environment variable could not be parsed into its expected scalar type.
    #[error("{key} has invalid value {value:?}")]
    InvalidValue {
        /// Name of the invalid environment variable.
        key: &'static str,
        /// Invalid value supplied by the environment.
        value: String,
    },
    /// An endpoint setting was not a syntactically valid URL.
    #[error("{0} must be a valid URL")]
    InvalidUrl(&'static str),
    /// A URL used a scheme that is unsupported for its target service.
    #[error("{key} must use the {expected} URL scheme")]
    InvalidUrlScheme {
        /// Name of the environment variable containing the URL.
        key: &'static str,
        /// Human-readable list of accepted URL schemes.
        expected: String,
    },
    /// The database URL contained TLS settings managed by dedicated variables.
    #[error(
        "DATABASE_URL must not contain ssl-mode or ssl-ca; use DATABASE_TLS_MODE and DATABASE_TLS_CA_PATH"
    )]
    DatabaseTlsInUrl,
    /// MySQL pool minimum and maximum values were inconsistent.
    #[error(
        "DATABASE_MIN_CONNECTIONS ({min}) cannot exceed DATABASE_MAX_CONNECTIONS ({max}), and the maximum must be greater than zero"
    )]
    InvalidPoolLimits {
        /// Configured minimum connection count.
        min: u32,
        /// Configured maximum connection count.
        max: u32,
    },
    /// Only one of the two required OpenSearch basic-auth values was supplied.
    #[error(
        "OPENSEARCH_USERNAME and OPENSEARCH_PASSWORD must either both be set or both be omitted"
    )]
    IncompleteOpenSearchCredentials,
    /// A custom CA path was supplied for a TLS mode that does not verify certificates.
    #[error("DATABASE_TLS_CA_PATH requires DATABASE_TLS_MODE verify_ca or verify_identity")]
    TlsCaRequiresVerification,
    /// The configured custom certificate authority path was not a readable file.
    #[error("DATABASE_TLS_CA_PATH does not identify a readable file: {0:?}")]
    InvalidTlsCaPath(PathBuf),
    /// `REDIS_URL` scheme and `REDIS_TLS_MODE` disagree about whether TLS is used.
    #[error("REDIS_URL must use rediss:// exactly when REDIS_TLS_MODE is required or verify")]
    RedisTlsSchemeMismatch,
    /// A Redis CA path was supplied for a TLS mode that does not verify certificates.
    #[error("REDIS_TLS_CA_PATH requires REDIS_TLS_MODE verify")]
    RedisTlsCaRequiresVerify,
    /// The configured Redis certificate authority path was not a readable file.
    #[error("REDIS_TLS_CA_PATH does not identify a readable file: {0:?}")]
    InvalidRedisTlsCaPath(PathBuf),
    /// A duration setting was configured as zero milliseconds.
    #[error("{0} must be greater than zero")]
    ZeroDuration(&'static str),
    /// A numeric setting fell outside its allowed range.
    #[error("{key} must be between {min} and {max}")]
    OutOfRange {
        /// Name of the environment variable.
        key: &'static str,
        /// Smallest accepted value.
        min: u64,
        /// Largest accepted value.
        max: u64,
    },
    /// A JWT key was not valid base64 or not an Ed25519 key in the expected DER form.
    /// The value is never included.
    #[error(
        "{0} must contain base64-encoded Ed25519 keys (PKCS#8 DER private key, SPKI DER public keys)"
    )]
    InvalidJwtKey(&'static str),
    /// A JWT key id was empty, too long, or used disallowed characters.
    #[error("{0} contains an invalid key id; use 1-64 characters of A-Z a-z 0-9 . _ -")]
    InvalidJwtKeyId(&'static str),
    /// A JWT key id was repeated, or a verification key reused the signing key id.
    #[error("JWT_VERIFICATION_KEYS must not repeat a key id or reuse JWT_SIGNING_KEY_ID")]
    DuplicateJwtKeyId,
    /// More rotation keys were configured than allowed.
    #[error("JWT_VERIFICATION_KEYS accepts at most 4 keys")]
    TooManyJwtVerificationKeys,
    /// The published development key was configured outside development.
    #[error(
        "the published development JWT key may only be used with APP_ENV=development; generate a new key"
    )]
    DevJwtKeyOutsideDevelopment,
    /// The join-code key was not base64 of 32 bytes.
    #[error("COURSE_JOIN_CODE_KEY must be the base64 encoding of exactly 32 random bytes")]
    InvalidJoinCodeKey,
    /// The published development join-code key was configured outside development.
    #[error(
        "the published development join-code key may only be used with APP_ENV=development; generate a new key"
    )]
    DevJoinCodeKeyOutsideDevelopment,
    /// `AUTH_REFRESH_COOKIE_SECURE=false` was configured outside development.
    #[error("AUTH_REFRESH_COOKIE_SECURE may only be false with APP_ENV=development")]
    InsecureRefreshCookieOutsideDevelopment,
    /// The refresh family lifetime was shorter than the refresh token lifetime.
    #[error("REFRESH_FAMILY_MAX_LIFETIME_SECONDS must be at least REFRESH_TOKEN_TTL_SECONDS")]
    InvalidAuthLifetimes,
    /// `TRUSTED_PROXY_CIDRS` contained an entry that is not an IP or CIDR range.
    #[error("TRUSTED_PROXY_CIDRS contains an invalid address or range: {0:?}")]
    InvalidTrustedProxy(String),
    /// A per-IP authentication rate limit was configured looser than the general limit.
    #[error(
        "RATE_LIMIT_AUTH_IP_*, RATE_LIMIT_AUTH_REFRESH_IP_* and RATE_LIMIT_AUTH_RECOVERY_IP_* must not be looser than RATE_LIMIT_GENERAL_IP_*"
    )]
    AuthRateLimitLooserThanGeneral,
    /// The list or negative cache TTL exceeded the detail cache TTL.
    #[error(
        "COURSE_CACHE_LIST_TTL_SECONDS and COURSE_CACHE_NEGATIVE_TTL_SECONDS must not exceed COURSE_CACHE_DETAIL_TTL_SECONDS"
    )]
    InvalidCourseCacheTtls,
    /// A CORS origin was not an exact `http(s)://host[:port]` origin (wildcards are never allowed).
    #[error("CORS_ALLOWED_ORIGINS contains an invalid origin: {0:?}")]
    InvalidCorsOrigin(String),
    /// A metrics listener reachable beyond loopback was configured without a token.
    #[error("METRICS_BEARER_TOKEN is required when METRICS_ADDR is not a loopback address")]
    MetricsTokenRequired,
    /// The metrics listener was configured on the public API address.
    #[error("METRICS_ADDR must differ from the public API address")]
    MetricsAddressConflict,
    /// `SMTP_TLS=none` was configured outside development.
    #[error("SMTP_TLS may only be none with APP_ENV=development")]
    InsecureSmtpOutsideDevelopment,
    /// Only one of the two SMTP credential values was supplied.
    #[error("SMTP_USERNAME and SMTP_PASSWORD must either both be set or both be omitted")]
    IncompleteSmtpCredentials,
    /// `MAIL_FROM` was not a valid mailbox.
    #[error("MAIL_FROM must be a mailbox such as \"School <no-reply@example.edu>\"")]
    InvalidMailFrom,
    /// `FRONTEND_BASE_URL` was not an exact `http(s)://host[:port]` origin.
    #[error("FRONTEND_BASE_URL must be an origin such as https://school.example.edu")]
    InvalidFrontendBaseUrl,
    /// Only some of an OAuth provider's client id, secret and redirect URI were set.
    #[error("{0} and the matching client secret and redirect URI must be set together")]
    IncompleteOAuthClient(&'static str),
    /// An OAuth URL used plain HTTP outside development.
    #[error("{0} must use https outside APP_ENV=development")]
    InsecureOAuthUrl(&'static str),
    /// An OAuth provider was configured without `FRONTEND_BASE_URL`.
    #[error("FRONTEND_BASE_URL is required when an OAuth provider is configured")]
    OAuthRequiresFrontend,
    /// `FRONTEND_BASE_URL` used plain HTTP outside development.
    #[error("FRONTEND_BASE_URL must use https outside APP_ENV=development")]
    InsecureFrontendBaseUrl,
    /// The configured HTTP host and port did not form a valid socket address.
    #[error("APP_HOST {host:?} and APP_PORT {port} do not form a valid socket address")]
    InvalidSocketAddress {
        /// Configured HTTP host.
        host: String,
        /// Configured HTTP port.
        port: u16,
    },
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::features::auth::access_token::test_keys;

    fn settings(values: &[(&str, &str)]) -> Result<Settings, ConfigError> {
        let values: HashMap<String, String> = values
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        Settings::from_source(|key| values.get(key).cloned())
    }

    fn required_values() -> Vec<(&'static str, &'static str)> {
        vec![
            ("DATABASE_URL", "mysql://app:secret@localhost/app"),
            ("REDIS_URL", "rediss://localhost:6379"),
            ("OPENSEARCH_URL", "http://localhost:9200"),
            ("JWT_SIGNING_KEY_ID", test_keys::PRIMARY_KID),
            ("JWT_SIGNING_KEY", test_keys::PRIMARY_PRIVATE),
            ("COURSE_JOIN_CODE_KEY", JOIN_CODE_KEY),
        ]
    }

    /// Base64 of 32 bytes of `0x07`.
    const JOIN_CODE_KEY: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";

    #[test]
    fn the_join_code_key_is_required_sized_redacted_and_never_the_published_one() {
        let with = |key: Option<&str>, environment: &str| {
            let mut values: Vec<(&str, &str)> = required_values();
            values.retain(|(name, _)| *name != "COURSE_JOIN_CODE_KEY");
            values.push(("APP_ENV", environment));
            if let Some(key) = key {
                values.push(("COURSE_JOIN_CODE_KEY", key));
            }
            settings(&values).map(|settings| settings.join_codes)
        };
        let loaded = with(Some(JOIN_CODE_KEY), "production").unwrap();
        assert_eq!(loaded.key(), &[7; 32]);
        assert_eq!(format!("{loaded:?}"), "JoinCodeSettings([REDACTED])");

        assert_eq!(
            with(None, "production").err(),
            Some(ConfigError::Missing("COURSE_JOIN_CODE_KEY"))
        );
        for bad in ["not base64!", "c2hvcnQ=", &BASE64.encode([1_u8; 33])] {
            let error = with(Some(bad), "production").err().unwrap();
            assert_eq!(error, ConfigError::InvalidJoinCodeKey);
            assert!(!error.to_string().contains(bad));
        }

        let published = BASE64.encode(DEV_JOIN_CODE_KEY);
        for environment in ["production", "staging"] {
            assert_eq!(
                with(Some(&published), environment).err(),
                Some(ConfigError::DevJoinCodeKeyOutsideDevelopment)
            );
        }
        assert!(with(Some(&published), "development").is_ok());
        for file in [
            include_str!("../../../.env.example"),
            include_str!("../../../compose.yaml"),
        ] {
            assert!(file.contains(&published), "the published key must be known");
        }
    }

    #[test]
    fn loads_required_values_and_defaults() {
        let loaded = settings(&required_values()).unwrap();

        assert_eq!(loaded.server_address().unwrap().to_string(), "0.0.0.0:3000");
        assert_eq!(loaded.database.min_connections, 0);
        assert_eq!(loaded.database.max_connections, 10);
        assert_eq!(loaded.database.connect_timeout, Duration::from_secs(2));
        assert_eq!(loaded.database.acquire_timeout, Duration::from_secs(2));
        assert_eq!(loaded.database.query_timeout, Duration::from_secs(5));
        assert_eq!(loaded.database.tls_mode, DatabaseTlsMode::VerifyIdentity);
        assert_eq!(loaded.health_check_timeout, Duration::from_secs(2));
        assert_eq!(loaded.shutdown_timeout, Duration::from_secs(10));
        assert!(loaded.opensearch.username.is_none());
        assert_eq!(
            loaded.auth.refresh_token_ttl,
            Duration::from_secs(7 * 24 * 60 * 60)
        );
        assert_eq!(
            loaded.auth.refresh_family_max_lifetime,
            Duration::from_secs(30 * 24 * 60 * 60)
        );
    }

    #[test]
    fn rate_limit_defaults_are_strict_for_auth_and_trust_no_proxy() {
        let loaded = settings(&required_values()).unwrap();
        let limits = &loaded.rate_limit;
        assert_eq!(*limits, RateLimitSettings::default());
        assert!(limits.enabled);
        assert!(limits.trusted_proxies.is_empty());
        assert!(limits.auth_ip.capacity < limits.general_ip.capacity);
    }

    #[test]
    fn rate_limit_settings_are_parsed_and_validated() {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values)
        };
        let loaded = with(&[
            ("TRUSTED_PROXY_CIDRS", "10.0.0.0/8, fd00::/8"),
            ("RATE_LIMIT_AUTH_ACCOUNT_CAPACITY", "3"),
        ])
        .unwrap();
        assert_eq!(loaded.rate_limit.trusted_proxies.len(), 2);
        assert_eq!(loaded.rate_limit.auth_account.capacity, 3);

        assert_eq!(
            with(&[("TRUSTED_PROXY_CIDRS", "10.0.0.0/33")]).err(),
            Some(ConfigError::InvalidTrustedProxy("10.0.0.0/33".to_owned()))
        );
        assert!(matches!(
            with(&[("RATE_LIMIT_GENERAL_IP_CAPACITY", "0")]),
            Err(ConfigError::InvalidValue { .. })
        ));
        assert_eq!(
            with(&[("RATE_LIMIT_AUTH_IP_CAPACITY", "500")]).err(),
            Some(ConfigError::AuthRateLimitLooserThanGeneral)
        );
        assert!(matches!(
            with(&[("RATE_LIMIT_FALLBACK_MAX_ENTRIES", "0")]),
            Err(ConfigError::InvalidValue { .. })
        ));
    }

    #[test]
    fn validates_shutdown_timeout() {
        let with = |value: &'static str| {
            let mut values = required_values();
            values.push(("SHUTDOWN_TIMEOUT_MS", value));
            settings(&values)
        };

        assert_eq!(
            with("2500").unwrap().shutdown_timeout,
            Duration::from_millis(2500)
        );
        assert_eq!(
            with("0").err(),
            Some(ConfigError::ZeroDuration("SHUTDOWN_TIMEOUT_MS"))
        );
        assert!(with("soon").is_err());
    }

    #[test]
    fn validates_refresh_lifetimes() {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values).err()
        };

        assert_eq!(
            with(&[("REFRESH_TOKEN_TTL_SECONDS", "0")]),
            Some(ConfigError::ZeroDuration("REFRESH_TOKEN_TTL_SECONDS"))
        );
        assert_eq!(
            with(&[("REFRESH_FAMILY_MAX_LIFETIME_SECONDS", "99999999")]),
            Some(ConfigError::InvalidValue {
                key: "REFRESH_FAMILY_MAX_LIFETIME_SECONDS",
                value: "99999999".to_owned()
            })
        );
        assert_eq!(
            with(&[
                ("REFRESH_TOKEN_TTL_SECONDS", "100"),
                ("REFRESH_FAMILY_MAX_LIFETIME_SECONDS", "50"),
            ]),
            Some(ConfigError::InvalidAuthLifetimes)
        );
    }

    #[test]
    fn refresh_cookie_is_secure_unless_development_opts_out() {
        let load = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values)
        };

        assert!(load(&[]).unwrap().auth.refresh_cookie_secure);
        assert_eq!(
            load(&[("AUTH_REFRESH_COOKIE_SECURE", "false")]).err(),
            Some(ConfigError::InsecureRefreshCookieOutsideDevelopment)
        );
        assert_eq!(
            load(&[("AUTH_REFRESH_COOKIE_SECURE", "maybe")]).err(),
            Some(ConfigError::InvalidValue {
                key: "AUTH_REFRESH_COOKIE_SECURE",
                value: "maybe".to_owned()
            })
        );
        let development = load(&[
            ("APP_ENV", "development"),
            ("AUTH_REFRESH_COOKIE_SECURE", "false"),
        ])
        .unwrap();
        assert!(!development.auth.refresh_cookie_secure);
    }

    fn jwt_error(extra: &[(&str, &str)]) -> Option<ConfigError> {
        let mut values: Vec<(&str, &str)> = required_values();
        values.extend_from_slice(extra);
        settings(&values).err()
    }

    #[test]
    fn loads_jwt_defaults_and_derives_the_public_key() {
        let loaded = settings(&required_values()).unwrap();
        let jwt = &loaded.jwt;
        assert_eq!(jwt.issuer, "school-api");
        assert_eq!(jwt.audience, "school-api");
        assert_eq!(jwt.access_token_ttl, Duration::from_secs(15 * 60));
        assert_eq!(jwt.clock_skew, Duration::from_secs(30));
        assert_eq!(jwt.signing_key.kid, test_keys::PRIMARY_KID);
        let spki = BASE64.decode(test_keys::PRIMARY_PUBLIC).unwrap();
        assert_eq!(jwt.signing_key.public_key, spki[spki.len() - 32..]);
        assert!(jwt.verification_keys.is_empty());
    }

    #[test]
    fn loads_explicit_jwt_settings_and_rotation_keys() {
        let mut values: Vec<(&str, &str)> = required_values();
        let rotation = format!(
            "{}:{}",
            test_keys::SECONDARY_KID,
            test_keys::SECONDARY_PUBLIC
        );
        values.extend([
            ("JWT_ISSUER", "https://api.example.edu"),
            ("JWT_AUDIENCE", "school-web"),
            ("JWT_ACCESS_TOKEN_TTL_SECONDS", "60"),
            ("JWT_CLOCK_SKEW_SECONDS", "0"),
            ("JWT_VERIFICATION_KEYS", rotation.as_str()),
        ]);
        let jwt = settings(&values).unwrap().jwt;
        assert_eq!(jwt.issuer, "https://api.example.edu");
        assert_eq!(jwt.audience, "school-web");
        assert_eq!(jwt.access_token_ttl, Duration::from_secs(60));
        assert_eq!(jwt.clock_skew, Duration::ZERO);
        assert_eq!(jwt.verification_keys.len(), 1);
        assert_eq!(jwt.verification_keys[0].kid, test_keys::SECONDARY_KID);
    }

    #[test]
    fn requires_a_signing_key_and_key_id() {
        let without = |key: &str| {
            let values: Vec<_> = required_values()
                .into_iter()
                .filter(|(name, _)| *name != key)
                .collect();
            settings(&values).err()
        };
        assert_eq!(
            without("JWT_SIGNING_KEY"),
            Some(ConfigError::Missing("JWT_SIGNING_KEY"))
        );
        assert_eq!(
            without("JWT_SIGNING_KEY_ID"),
            Some(ConfigError::Missing("JWT_SIGNING_KEY_ID"))
        );
    }

    #[test]
    fn rejects_invalid_jwt_keys_without_echoing_them() {
        // RSA-sized garbage, a public key in place of a private one, a truncated
        // key and invalid base64 are all refused.
        let truncated = &test_keys::PRIMARY_PRIVATE[..40];
        for bad in [
            "not base64!",
            test_keys::PRIMARY_PUBLIC,
            truncated,
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        ] {
            let error = jwt_error(&[("JWT_SIGNING_KEY", bad)]).unwrap();
            assert_eq!(error, ConfigError::InvalidJwtKey("JWT_SIGNING_KEY"));
            assert!(!error.to_string().contains(bad));
        }
        for bad in [
            "no-separator",
            "kid:not base64!",
            "kid:MC4CAQAwBQYDK2VwBCIEIOTg18nForUnB/sPZ9TEXP4JFns+uKYA4/qsOg2DIE0y",
        ] {
            assert_eq!(
                jwt_error(&[("JWT_VERIFICATION_KEYS", bad)]),
                Some(ConfigError::InvalidJwtKey("JWT_VERIFICATION_KEYS"))
            );
        }
    }

    #[test]
    fn validates_jwt_key_ids() {
        for kid in ["", "has space", "slash/kid", &"k".repeat(65)] {
            let mut values: Vec<(&str, &str)> = required_values();
            values.retain(|(name, _)| *name != "JWT_SIGNING_KEY_ID");
            values.push(("JWT_SIGNING_KEY_ID", kid));
            let expected = if kid.is_empty() {
                ConfigError::Missing("JWT_SIGNING_KEY_ID")
            } else {
                ConfigError::InvalidJwtKeyId("JWT_SIGNING_KEY_ID")
            };
            assert_eq!(settings(&values).err(), Some(expected), "{kid:?}");
        }
        let bad_rotation_kid = format!("bad kid:{}", test_keys::SECONDARY_PUBLIC);
        let mut values: Vec<(&str, &str)> = required_values();
        values.push(("JWT_VERIFICATION_KEYS", &bad_rotation_kid));
        assert_eq!(
            settings(&values).err(),
            Some(ConfigError::InvalidJwtKeyId("JWT_VERIFICATION_KEYS"))
        );
    }

    #[test]
    fn rejects_duplicate_and_excess_rotation_keys() {
        let reuse_signing = format!("{}:{}", test_keys::PRIMARY_KID, test_keys::SECONDARY_PUBLIC);
        let repeated = format!("old:{0}, old:{0}", test_keys::SECONDARY_PUBLIC);
        let too_many = (0..5)
            .map(|index| format!("k{index}:{}", test_keys::SECONDARY_PUBLIC))
            .collect::<Vec<_>>()
            .join(",");
        for (value, expected) in [
            (reuse_signing.as_str(), ConfigError::DuplicateJwtKeyId),
            (repeated.as_str(), ConfigError::DuplicateJwtKeyId),
            (too_many.as_str(), ConfigError::TooManyJwtVerificationKeys),
        ] {
            let mut values: Vec<(&str, &str)> = required_values();
            values.push(("JWT_VERIFICATION_KEYS", value));
            assert_eq!(settings(&values).err(), Some(expected), "{value}");
        }
    }

    #[test]
    fn bounds_jwt_lifetimes_and_skew() {
        for (key, value) in [
            ("JWT_ACCESS_TOKEN_TTL_SECONDS", "59"),
            ("JWT_ACCESS_TOKEN_TTL_SECONDS", "3601"),
            ("JWT_ACCESS_TOKEN_TTL_SECONDS", "0"),
            ("JWT_CLOCK_SKEW_SECONDS", "121"),
        ] {
            assert!(
                matches!(
                    jwt_error(&[(key, value)]),
                    Some(ConfigError::OutOfRange { key: k, .. }) if k == key
                ),
                "{key}={value}"
            );
        }
        assert!(matches!(
            jwt_error(&[("JWT_ACCESS_TOKEN_TTL_SECONDS", "-1")]),
            Some(ConfigError::InvalidValue { .. })
        ));
        assert!(jwt_error(&[("JWT_ACCESS_TOKEN_TTL_SECONDS", "3600")]).is_none());
        assert!(jwt_error(&[("JWT_CLOCK_SKEW_SECONDS", "120")]).is_none());
    }

    #[test]
    fn validates_issuer_and_audience() {
        let long = "i".repeat(257);
        for (key, value) in [
            ("JWT_ISSUER", "has space"),
            ("JWT_AUDIENCE", "tab\there"),
            ("JWT_ISSUER", long.as_str()),
        ] {
            let mut values: Vec<(&str, &str)> = required_values();
            values.push((key, value));
            assert!(
                matches!(
                    settings(&values).err(),
                    Some(ConfigError::InvalidValue { key: k, .. }) if k == key
                ),
                "{key}"
            );
        }
    }

    #[test]
    fn the_published_dev_key_is_refused_outside_development() {
        let mut values: Vec<(&str, &str)> = required_values();
        values.retain(|(name, _)| *name != "JWT_SIGNING_KEY");
        values.push(("JWT_SIGNING_KEY", test_keys::DEV_PRIVATE));
        for environment in ["production", "staging"] {
            let mut values = values.clone();
            values.push(("APP_ENV", environment));
            assert_eq!(
                settings(&values).err(),
                Some(ConfigError::DevJwtKeyOutsideDevelopment),
                "{environment}"
            );
        }
        let mut development = values.clone();
        development.push(("APP_ENV", "development"));
        assert!(settings(&development).is_ok());

        // Trusting the dev public key for verification is just as unsafe.
        let rotation = format!("dev:{}", test_keys::DEV_PUBLIC);
        assert_eq!(
            jwt_error(&[("JWT_VERIFICATION_KEYS", &rotation)]),
            Some(ConfigError::DevJwtKeyOutsideDevelopment)
        );
    }

    #[test]
    fn jwt_settings_debug_output_is_redacted() {
        let rotation = format!(
            "{}:{}",
            test_keys::SECONDARY_KID,
            test_keys::SECONDARY_PUBLIC
        );
        let mut values: Vec<(&str, &str)> = required_values();
        values.push(("JWT_VERIFICATION_KEYS", &rotation));
        let rendered = format!("{:?}", settings(&values).unwrap().jwt);
        assert!(rendered.contains(test_keys::PRIMARY_KID), "{rendered}");
        assert!(rendered.contains(test_keys::SECONDARY_KID), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
        for secret in [
            test_keys::PRIMARY_PRIVATE,
            test_keys::PRIMARY_PUBLIC,
            test_keys::SECONDARY_PUBLIC,
        ] {
            assert!(!rendered.contains(secret), "{rendered}");
        }
        assert!(!rendered.contains("public_key"), "{rendered}");
    }

    #[test]
    fn loads_and_validates_course_cache_ttls() {
        let loaded = settings(&required_values()).unwrap();
        assert_eq!(loaded.course_cache, CourseCacheSettings::default());

        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values).err()
        };
        assert_eq!(
            with(&[("COURSE_CACHE_LIST_TTL_SECONDS", "0")]),
            Some(ConfigError::ZeroDuration("COURSE_CACHE_LIST_TTL_SECONDS"))
        );
        assert_eq!(
            with(&[("COURSE_CACHE_DETAIL_TTL_SECONDS", "99999999")]),
            Some(ConfigError::InvalidValue {
                key: "COURSE_CACHE_DETAIL_TTL_SECONDS",
                value: "99999999".to_owned()
            })
        );
        assert_eq!(
            with(&[("COURSE_CACHE_LIST_TTL_SECONDS", "301")]),
            Some(ConfigError::InvalidCourseCacheTtls)
        );
    }

    #[test]
    fn loads_secure_http_defaults() {
        let loaded = settings(&required_values()).unwrap();

        assert_eq!(loaded.environment, Environment::Production);
        assert_eq!(loaded.service_name, "school-api");
        assert_eq!(loaded.http, HttpSettings::default());
        assert!(loaded.http.cors.allowed_origins.is_empty());
        assert!(!loaded.http.cors.allow_credentials);
        assert!(!loaded.http.https_enabled);
    }

    #[test]
    fn loads_and_normalizes_cors_settings() {
        let mut values = required_values();
        values.extend([
            ("APP_ENV", "Development"),
            (
                "CORS_ALLOWED_ORIGINS",
                "http://localhost:3000/, https://app.example.com",
            ),
            ("CORS_ALLOWED_METHODS", "get,post"),
            ("CORS_ALLOWED_HEADERS", "Content-Type"),
            ("CORS_ALLOW_CREDENTIALS", "true"),
            ("HTTP_HTTPS_ENABLED", "true"),
            ("HTTP_MAX_BODY_BYTES", "2048"),
        ]);

        let loaded = settings(&values).unwrap();

        assert_eq!(loaded.environment, Environment::Development);
        assert_eq!(
            loaded.http.cors.allowed_origins,
            ["http://localhost:3000", "https://app.example.com"]
        );
        assert_eq!(loaded.http.cors.allowed_methods, ["GET", "POST"]);
        assert_eq!(loaded.http.cors.allowed_headers, ["content-type"]);
        assert!(loaded.http.cors.allow_credentials);
        assert!(loaded.http.https_enabled);
        assert_eq!(loaded.http.max_body_bytes, 2048);
    }

    #[test]
    fn rejects_invalid_http_settings() {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values).err()
        };

        for origin in ["*", "https://app.example.com/path", "ftp://x.test", "nope"] {
            assert_eq!(
                with(&[("CORS_ALLOWED_ORIGINS", origin)]),
                Some(ConfigError::InvalidCorsOrigin(origin.to_owned()))
            );
        }
        assert_eq!(
            with(&[("HTTP_MAX_BODY_BYTES", "0")]),
            Some(ConfigError::ZeroDuration("HTTP_MAX_BODY_BYTES"))
        );
        assert!(matches!(
            with(&[("APP_ENV", "qa")]),
            Some(ConfigError::InvalidValue { key: "APP_ENV", .. })
        ));
        assert!(matches!(
            with(&[("CORS_ALLOWED_HEADERS", "*")]),
            Some(ConfigError::InvalidValue {
                key: "CORS_ALLOWED_HEADERS",
                ..
            })
        ));
        assert!(matches!(
            with(&[("CORS_ALLOW_CREDENTIALS", "maybe")]),
            Some(ConfigError::InvalidValue {
                key: "CORS_ALLOW_CREDENTIALS",
                ..
            })
        ));
    }

    #[test]
    fn rejects_a_missing_required_value() {
        let error = settings(&[
            ("REDIS_URL", "rediss://localhost:6379"),
            ("OPENSEARCH_URL", "http://localhost:9200"),
        ])
        .err()
        .unwrap();

        assert_eq!(error, ConfigError::Missing("DATABASE_URL"));
    }

    #[test]
    fn rejects_wrong_url_schemes() {
        let mut values = required_values();
        values[0] = ("DATABASE_URL", "postgres://localhost/app");

        assert!(matches!(
            settings(&values),
            Err(ConfigError::InvalidUrlScheme {
                key: "DATABASE_URL",
                ..
            })
        ));
    }

    #[test]
    fn rejects_database_tls_options_in_the_url() {
        let mut values = required_values();
        values[0] = (
            "DATABASE_URL",
            "mysql://app:secret@localhost/app?ssl-mode=disabled",
        );

        assert_eq!(
            settings(&values).err().unwrap(),
            ConfigError::DatabaseTlsInUrl
        );
    }

    #[test]
    fn rejects_invalid_pool_limits() {
        let mut values = required_values();
        values.extend([
            ("DATABASE_MIN_CONNECTIONS", "11"),
            ("DATABASE_MAX_CONNECTIONS", "10"),
        ]);

        assert_eq!(
            settings(&values).err().unwrap(),
            ConfigError::InvalidPoolLimits { min: 11, max: 10 }
        );
    }

    #[test]
    fn loads_explicit_database_tls_and_timeouts() {
        let mut values = required_values();
        values.extend([
            ("DATABASE_TLS_MODE", "required"),
            ("DATABASE_CONNECT_TIMEOUT_MS", "100"),
            ("DATABASE_ACQUIRE_TIMEOUT_MS", "200"),
            ("DATABASE_QUERY_TIMEOUT_MS", "300"),
        ]);

        let loaded = settings(&values).unwrap();

        assert_eq!(loaded.database.tls_mode, DatabaseTlsMode::Required);
        assert_eq!(loaded.database.connect_timeout, Duration::from_millis(100));
        assert_eq!(loaded.database.acquire_timeout, Duration::from_millis(200));
        assert_eq!(loaded.database.query_timeout, Duration::from_millis(300));
    }

    #[test]
    fn rejects_invalid_database_timeout_and_tls_settings() {
        for key in [
            "DATABASE_CONNECT_TIMEOUT_MS",
            "DATABASE_ACQUIRE_TIMEOUT_MS",
            "DATABASE_QUERY_TIMEOUT_MS",
        ] {
            let mut values = required_values();
            values.push((key, "0"));
            assert_eq!(
                settings(&values).err().unwrap(),
                ConfigError::ZeroDuration(key)
            );
        }

        let mut values = required_values();
        values.push(("DATABASE_TLS_MODE", "sometimes"));
        assert!(matches!(
            settings(&values),
            Err(ConfigError::InvalidValue {
                key: "DATABASE_TLS_MODE",
                ..
            })
        ));

        let mut values = required_values();
        values.extend([
            ("DATABASE_TLS_MODE", "disabled"),
            ("DATABASE_TLS_CA_PATH", "unused.pem"),
        ]);
        assert_eq!(
            settings(&values).err().unwrap(),
            ConfigError::TlsCaRequiresVerification
        );
    }

    #[test]
    fn loads_redis_defaults_and_explicit_values() {
        let loaded = settings(&required_values()).unwrap();
        assert_eq!(loaded.redis.tls_mode, RedisTlsMode::Verify);
        assert_eq!(loaded.redis.connect_timeout, Duration::from_secs(2));
        assert_eq!(loaded.redis.command_timeout, Duration::from_secs(1));

        let mut values = required_values();
        values[1] = ("REDIS_URL", "redis://localhost:6379");
        values.extend([
            ("REDIS_TLS_MODE", "disabled"),
            ("REDIS_CONNECT_TIMEOUT_MS", "100"),
            ("REDIS_COMMAND_TIMEOUT_MS", "200"),
        ]);
        let loaded = settings(&values).unwrap();
        assert_eq!(loaded.redis.tls_mode, RedisTlsMode::Disabled);
        assert_eq!(loaded.redis.connect_timeout, Duration::from_millis(100));
        assert_eq!(loaded.redis.command_timeout, Duration::from_millis(200));
    }

    #[test]
    fn rejects_invalid_redis_settings() {
        for key in ["REDIS_CONNECT_TIMEOUT_MS", "REDIS_COMMAND_TIMEOUT_MS"] {
            let mut values = required_values();
            values.push((key, "0"));
            assert_eq!(
                settings(&values).err().unwrap(),
                ConfigError::ZeroDuration(key)
            );
        }

        let mut values = required_values();
        values.push(("REDIS_TLS_MODE", "sometimes"));
        assert!(matches!(
            settings(&values),
            Err(ConfigError::InvalidValue {
                key: "REDIS_TLS_MODE",
                ..
            })
        ));

        // TLS mode defaults to verify, which needs a rediss:// URL.
        let mut values = required_values();
        values[1] = ("REDIS_URL", "redis://localhost:6379");
        assert_eq!(
            settings(&values).err().unwrap(),
            ConfigError::RedisTlsSchemeMismatch
        );

        // A rediss:// URL cannot be combined with disabled TLS.
        let mut values = required_values();
        values.push(("REDIS_TLS_MODE", "disabled"));
        assert_eq!(
            settings(&values).err().unwrap(),
            ConfigError::RedisTlsSchemeMismatch
        );

        let mut values = required_values();
        values.extend([
            ("REDIS_TLS_MODE", "required"),
            ("REDIS_TLS_CA_PATH", "unused.pem"),
        ]);
        assert_eq!(
            settings(&values).err().unwrap(),
            ConfigError::RedisTlsCaRequiresVerify
        );
    }

    #[test]
    fn requires_complete_opensearch_credentials() {
        let mut values = required_values();
        values.push(("OPENSEARCH_USERNAME", "reader"));

        assert_eq!(
            settings(&values).err().unwrap(),
            ConfigError::IncompleteOpenSearchCredentials
        );
    }

    #[test]
    fn loads_metrics_defaults_and_validates_exposure() {
        let loaded = settings(&required_values()).unwrap();
        assert_eq!(loaded.metrics, MetricsSettings::default());

        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values)
        };
        assert_eq!(
            with(&[("METRICS_ADDR", "0.0.0.0:9090")]).err(),
            Some(ConfigError::MetricsTokenRequired)
        );
        let exposed = with(&[
            ("METRICS_ADDR", "0.0.0.0:9090"),
            ("METRICS_BEARER_TOKEN", "token"),
        ])
        .unwrap();
        assert_eq!(exposed.metrics.bearer_token.as_deref(), Some("token"));
        assert!(
            with(&[
                ("METRICS_ADDR", "0.0.0.0:9090"),
                ("METRICS_ENABLED", "false")
            ])
            .is_ok()
        );
        assert_eq!(
            with(&[
                ("APP_HOST", "127.0.0.1"),
                ("METRICS_ADDR", "127.0.0.1:3000")
            ])
            .err(),
            Some(ConfigError::MetricsAddressConflict)
        );
        assert!(matches!(
            with(&[("METRICS_ADDR", "nope")]).err(),
            Some(ConfigError::InvalidValue {
                key: "METRICS_ADDR",
                ..
            })
        ));
    }

    #[test]
    fn mail_settings_are_parsed_and_validated() {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values)
        };
        let defaults = with(&[]).unwrap();
        assert_eq!(defaults.mail.smtp_host, "localhost");
        assert_eq!(defaults.mail.smtp_port, 587);
        assert_eq!(defaults.mail.smtp_tls, SmtpTlsMode::StartTls);
        assert_eq!(defaults.mail.smtp_timeout, Duration::from_secs(10));
        assert_eq!(defaults.mail.max_delivery_attempts, 5);
        assert!(defaults.mail.from.is_none());
        assert!(defaults.frontend_base_url.is_none());
        assert_eq!(
            defaults.email_tokens.verification_ttl,
            Duration::from_secs(86_400)
        );
        assert_eq!(
            defaults.email_tokens.password_reset_ttl,
            Duration::from_secs(1_800)
        );
        assert!(matches!(
            with(&[("PASSWORD_RESET_TTL_SECONDS", "60")]).err(),
            Some(ConfigError::OutOfRange {
                key: "PASSWORD_RESET_TTL_SECONDS",
                ..
            })
        ));

        let configured = with(&[
            ("SMTP_HOST", "smtp.example.edu"),
            ("SMTP_PORT", "465"),
            ("SMTP_TLS", "tls"),
            ("SMTP_USERNAME", "mailer"),
            ("SMTP_PASSWORD", "hunter2-secret"),
            ("MAIL_FROM", "School <no-reply@example.edu>"),
            ("FRONTEND_BASE_URL", "https://school.example.edu/"),
        ])
        .unwrap();
        assert_eq!(configured.mail.smtp_tls, SmtpTlsMode::Tls);
        assert_eq!(
            configured.frontend_base_url.unwrap().as_str(),
            "https://school.example.edu/"
        );
        let debug = format!("{:?}", configured.mail);
        assert!(!debug.contains("hunter2-secret"), "{debug}");
        assert!(debug.contains("[REDACTED]"));

        assert_eq!(
            with(&[("SMTP_TLS", "none")]).err(),
            Some(ConfigError::InsecureSmtpOutsideDevelopment)
        );
        assert!(with(&[("SMTP_TLS", "none"), ("APP_ENV", "development")]).is_ok());
        assert_eq!(
            with(&[("SMTP_USERNAME", "mailer")]).err(),
            Some(ConfigError::IncompleteSmtpCredentials)
        );
        assert_eq!(
            with(&[("MAIL_FROM", "not a mailbox")]).err(),
            Some(ConfigError::InvalidMailFrom)
        );
        assert!(matches!(
            with(&[("MAIL_MAX_DELIVERY_ATTEMPTS", "0")]).err(),
            Some(ConfigError::OutOfRange { .. })
        ));
        assert_eq!(
            with(&[("FRONTEND_BASE_URL", "http://school.example.edu")]).err(),
            Some(ConfigError::InsecureFrontendBaseUrl)
        );
        assert!(
            with(&[
                ("FRONTEND_BASE_URL", "http://localhost:3040"),
                ("APP_ENV", "development")
            ])
            .is_ok()
        );
        for invalid in ["https://school.example.edu/app", "ftp://x", "*.example.edu"] {
            assert_eq!(
                with(&[("FRONTEND_BASE_URL", invalid)]).err(),
                Some(ConfigError::InvalidFrontendBaseUrl),
                "{invalid}"
            );
        }
    }

    #[test]
    fn oauth_providers_are_optional_complete_and_secure() {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values)
        };
        assert!(with(&[]).unwrap().oauth.google.is_none());

        let google = [
            ("OAUTH_GOOGLE_CLIENT_ID", "client-123"),
            ("OAUTH_GOOGLE_CLIENT_SECRET", "s3cr3t-value"),
            (
                "OAUTH_GOOGLE_REDIRECT_URI",
                "https://api.example.edu/api/auth/oauth/google/callback",
            ),
            ("FRONTEND_BASE_URL", "https://school.example.edu"),
        ];
        let loaded = with(&google).unwrap().oauth.google.unwrap();
        assert_eq!(loaded.client_id, "client-123");
        assert_eq!(loaded.issuer, GOOGLE_ISSUER);
        assert_eq!(
            loaded.token_url.as_str(),
            "https://oauth2.googleapis.com/token"
        );
        let debug = format!("{loaded:?}");
        assert!(!debug.contains("s3cr3t-value"), "{debug}");

        assert_eq!(
            with(&google[..3]).err(),
            Some(ConfigError::OAuthRequiresFrontend)
        );
        assert_eq!(
            with(&[("OAUTH_GOOGLE_CLIENT_ID", "client-123")]).err(),
            Some(ConfigError::IncompleteOAuthClient("OAUTH_GOOGLE_CLIENT_ID"))
        );
        let mut insecure = google.to_vec();
        insecure.push(("OAUTH_GOOGLE_TOKEN_URL", "http://idp.test/token"));
        assert_eq!(
            with(&insecure).err(),
            Some(ConfigError::InsecureOAuthUrl("OAUTH_GOOGLE_TOKEN_URL"))
        );
        insecure.extend([
            ("APP_ENV", "development"),
            ("FRONTEND_BASE_URL", "http://localhost:3040"),
        ]);
        assert!(
            with(&insecure).is_ok(),
            "plain HTTP is allowed in development"
        );
    }

    #[test]
    fn microsoft_endpoints_derive_from_the_authority() {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values)
        };
        let microsoft = [
            ("OAUTH_MICROSOFT_CLIENT_ID", "app-id"),
            ("OAUTH_MICROSOFT_CLIENT_SECRET", "ms-secret-value"),
            (
                "OAUTH_MICROSOFT_REDIRECT_URI",
                "https://api.example.edu/api/auth/oauth/microsoft/callback",
            ),
            ("FRONTEND_BASE_URL", "https://school.example.edu"),
        ];
        let loaded = with(&microsoft).unwrap().oauth.microsoft.unwrap();
        assert_eq!(loaded.issuer, MICROSOFT_AUTHORITY);
        assert_eq!(
            loaded.authorization_url.as_str(),
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
        );
        assert_eq!(
            loaded.token_url.as_str(),
            "https://login.microsoftonline.com/common/oauth2/v2.0/token"
        );
        assert_eq!(
            loaded.jwks_url.as_str(),
            "https://login.microsoftonline.com/common/discovery/v2.0/keys"
        );
        assert!(!format!("{loaded:?}").contains("ms-secret-value"));

        let mut custom = microsoft.to_vec();
        custom.push(("OAUTH_MICROSOFT_AUTHORITY", "http://127.0.0.1:9/"));
        assert_eq!(
            with(&custom).err(),
            Some(ConfigError::InsecureOAuthUrl("OAUTH_MICROSOFT_AUTHORITY"))
        );
        custom.extend([
            ("APP_ENV", "development"),
            ("FRONTEND_BASE_URL", "http://localhost:3040"),
        ]);
        let local = with(&custom).unwrap().oauth.microsoft.unwrap();
        assert_eq!(local.issuer, "http://127.0.0.1:9");
        assert_eq!(
            local.token_url.as_str(),
            "http://127.0.0.1:9/common/oauth2/v2.0/token"
        );
        assert_eq!(
            with(&microsoft[..3]).err(),
            Some(ConfigError::OAuthRequiresFrontend)
        );
    }

    #[test]
    fn dedicated_auth_policies_default_sensibly_and_stay_within_general() {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut values = required_values();
            values.extend_from_slice(extra);
            settings(&values)
        };
        let loaded = with(&[]).unwrap().rate_limit;
        assert_eq!(loaded.auth_refresh.capacity, loaded.general_ip.capacity);
        assert_eq!(loaded.auth_recovery_ip.capacity, 10);
        assert_eq!(loaded.auth_email.capacity, 3);
        assert_eq!(loaded.auth_email.refill_per_minute, 1);
        assert_eq!(loaded.course_join.capacity, 10);
        assert_eq!(loaded.course_join.refill_per_minute, 5);

        let custom = with(&[
            ("RATE_LIMIT_AUTH_EMAIL_CAPACITY", "2"),
            ("RATE_LIMIT_AUTH_RECOVERY_IP_CAPACITY", "20"),
        ])
        .unwrap()
        .rate_limit;
        assert_eq!(custom.auth_email.capacity, 2);
        assert_eq!(custom.auth_recovery_ip.capacity, 20);

        for key in [
            "RATE_LIMIT_AUTH_REFRESH_IP_CAPACITY",
            "RATE_LIMIT_AUTH_RECOVERY_IP_CAPACITY",
        ] {
            assert_eq!(
                with(&[(key, "500")]).err(),
                Some(ConfigError::AuthRateLimitLooserThanGeneral),
                "{key}"
            );
        }
    }
}
