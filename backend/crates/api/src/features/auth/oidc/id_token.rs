//! ID-token verification.

use std::time::{SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, Validation, decode, decode_header};
use serde::{Deserialize, Deserializer};
use subtle::ConstantTimeEq;

use super::{
    client::{JwksCache, KeyLookupError},
    provider::ProviderConfig,
};

/// Largest ID token accepted, in bytes.
const MAX_ID_TOKEN_BYTES: usize = 16 * 1024;
/// Clock-skew allowance for `exp` and `iat`, in seconds.
const LEEWAY_SECONDS: u64 = 60;
/// Longest accepted `sub` claim, matching the `provider_subject` column.
const MAX_SUBJECT_CHARS: usize = 255;

/// Claims read from a verified ID token.
#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    iat: i64,
    nonce: Option<String>,
    email: Option<String>,
    #[serde(default, deserialize_with = "flexible_bool")]
    email_verified: Option<bool>,
    name: Option<String>,
    auth_time: Option<i64>,
    tid: Option<String>,
}

/// Accepts `true` or `"true"`: some providers send booleans as strings.
fn flexible_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Flexible {
        Bool(bool),
        Text(String),
    }
    Ok(match Option::<Flexible>::deserialize(deserializer)? {
        Some(Flexible::Bool(value)) => Some(value),
        Some(Flexible::Text(text)) => Some(text == "true"),
        None => None,
    })
}

#[derive(Clone, PartialEq, Eq)]
/// The identity asserted by a verified ID token.
///
/// `Debug` shows only whether optional claims are present, never their values.
pub(crate) struct VerifiedIdentity {
    /// The provider's immutable subject (`sub`).
    pub subject: String,
    /// Microsoft tenant (`tid`); `None` for other providers.
    pub tenant_id: Option<String>,
    /// Email address claim, if any.
    pub email: Option<String>,
    /// Whether the provider vouches for the email address.
    pub email_verified: bool,
    /// Display name claim, if any.
    pub name: Option<String>,
    /// When the user last authenticated at the provider (Unix seconds), if sent.
    pub auth_time: Option<i64>,
}

impl std::fmt::Debug for VerifiedIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifiedIdentity")
            .field("has_email", &self.email.is_some())
            .field("email_verified", &self.email_verified)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Why an ID token was refused. Only the label is logged.
pub(crate) enum TokenRejection {
    /// Not a well-formed JWT, too large, or missing a key id.
    Malformed,
    /// Signed with an algorithm other than RS256.
    Algorithm,
    /// Signed with a key the provider does not publish.
    UnknownKey,
    /// The provider's keys could not be fetched.
    KeysUnavailable,
    /// Bad signature, wrong audience, expired, or missing required claims.
    Invalid,
    /// The issuer is not this provider's.
    Issuer,
    /// The signing key is not published for the token's issuer.
    KeyIssuer,
    /// Issued in the future.
    IssuedInFuture,
    /// The nonce does not match this sign-in.
    Nonce,
    /// The subject is empty or too long.
    Subject,
}

impl TokenRejection {
    /// A fixed label for logs.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::Algorithm => "algorithm",
            Self::UnknownKey => "unknown_key",
            Self::KeysUnavailable => "keys_unavailable",
            Self::Invalid => "invalid",
            Self::Issuer => "issuer",
            Self::KeyIssuer => "key_issuer",
            Self::IssuedInFuture => "issued_in_future",
            Self::Nonce => "nonce",
            Self::Subject => "subject",
        }
    }
}

/// Verifies `token` for `config` and the sign-in's `nonce`.
pub(crate) async fn verify(
    token: &str,
    config: &ProviderConfig,
    keys: &JwksCache,
    nonce: &str,
) -> Result<VerifiedIdentity, TokenRejection> {
    if token.len() > MAX_ID_TOKEN_BYTES {
        return Err(TokenRejection::Malformed);
    }
    let header = decode_header(token).map_err(|_| TokenRejection::Malformed)?;
    if header.alg != Algorithm::RS256 {
        return Err(TokenRejection::Algorithm);
    }
    let kid = header.kid.ok_or(TokenRejection::Malformed)?;
    let key = keys.key(&kid).await.map_err(|error| match error {
        KeyLookupError::UnknownKey => TokenRejection::UnknownKey,
        KeyLookupError::Unavailable => TokenRejection::KeysUnavailable,
    })?;

    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_audience(&[config.settings.client_id.as_str()]);
    validation.set_required_spec_claims(&["exp", "iat", "iss", "aud", "sub"]);
    validation.leeway = LEEWAY_SECONDS;
    let claims = decode::<Claims>(token, &key.decoding, &validation)
        .map_err(|_| TokenRejection::Invalid)?
        .claims;

    if !config.accepts_issuer(&claims.iss, claims.tid.as_deref()) {
        return Err(TokenRejection::Issuer);
    }
    if !config.accepts_signing_key(key.issuer.as_deref(), &claims.iss, claims.tid.as_deref()) {
        return Err(TokenRejection::KeyIssuer);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        });
    if claims.iat > now.saturating_add(LEEWAY_SECONDS as i64) {
        return Err(TokenRejection::IssuedInFuture);
    }
    let nonce_matches = claims
        .nonce
        .as_deref()
        .is_some_and(|claimed| bool::from(claimed.as_bytes().ct_eq(nonce.as_bytes())));
    if !nonce_matches {
        return Err(TokenRejection::Nonce);
    }
    if claims.sub.is_empty() || claims.sub.chars().count() > MAX_SUBJECT_CHARS {
        return Err(TokenRejection::Subject);
    }
    Ok(VerifiedIdentity {
        subject: claims.sub,
        tenant_id: config.tenant(claims.tid),
        email: claims.email.filter(|email| !email.trim().is_empty()),
        email_verified: config.trusts_email_verification()
            && claims.email_verified.unwrap_or(false),
        name: claims.name.filter(|name| !name.trim().is_empty()),
        auth_time: claims.auth_time,
    })
}
