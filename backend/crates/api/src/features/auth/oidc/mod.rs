//! OpenID Connect sign-in (AUTH-08 Google, AUTH-09 Microsoft).
//!
//! Microsoft uses the multi-tenant `common` endpoints, so personal accounts and
//! work or school accounts from any tenant can sign in. Each token's issuer must
//! be `{authority}/{tid}/v2.0` for its own GUID `tid`, and the `tid` is stored
//! with the identity. Microsoft's `email` claim is not treated as verified.
//!
//! The flow is authorization code + PKCE (S256), with a nonce and a browser
//! binding cookie:
//!
//! 1. `POST /api/auth/oauth/{provider}/start` (CSRF header required) stores a
//!    single-use transaction in Redis under the hash of a random `state`. The
//!    transaction holds the PKCE verifier, the nonce and the hash of a random
//!    binding value. The binding value goes to the browser in the `school_oauth`
//!    cookie, and the response carries the provider's authorization URL.
//! 2. The provider redirects to `GET /api/auth/oauth/{provider}/callback`. The
//!    transaction is taken (deleted) by `state` and the binding cookie must
//!    match, so a callback cannot be replayed or completed in another browser
//!    (login CSRF).
//! 3. The code is exchanged server-side with the client secret and the PKCE
//!    verifier. The ID token is verified against the provider's JWKS: RS256 only,
//!    issuer, audience, expiry, nonce and a non-empty subject.
//! 4. The account is found by `(provider, sub)` only. An unknown identity whose
//!    email already has an account is refused (`conflict`), never merged. A new
//!    identity creates a `STUDENT`.
//! 5. The browser is redirected to `FRONTEND_BASE_URL/auth/callback?result=…`
//!    with a result code only. A sign-in sets the refresh cookie; the frontend
//!    then calls `/api/auth/refresh` for an access token.
//!
//! Codes, tokens, claims and secrets are never logged or put in a URL.

mod client;
mod handlers;
mod id_token;
mod provider;
mod service;
#[cfg(test)]
pub(crate) mod test_keys;
#[cfg(test)]
mod tests;
mod transaction;

pub(crate) use client::OidcHttp;
pub(crate) use handlers::router;
pub(crate) use provider::Provider;
pub(crate) use service::{DefaultOidcService, OidcService};
pub(crate) use transaction::RedisTransactionStore;
