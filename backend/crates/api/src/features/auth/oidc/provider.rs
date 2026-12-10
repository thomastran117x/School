//! Supported providers and their protocol differences.

use url::Url;

use crate::{
    config::{GOOGLE_ISSUER, OidcClientSettings},
    features::auth::identity::IdentityProvider,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
/// An OpenID Connect provider, named by the slug in its routes.
pub(crate) enum Provider {
    /// Google (`/oauth/google/...`).
    Google,
}

impl Provider {
    /// Every supported provider.
    pub(crate) const ALL: [Self; 1] = [Self::Google];

    /// Parses a route slug.
    pub(crate) fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.slug() == slug)
    }

    /// The route slug, also used in transactions.
    pub(crate) const fn slug(self) -> &'static str {
        match self {
            Self::Google => "google",
        }
    }

    /// The stored identity provider.
    pub(crate) const fn identity_provider(self) -> IdentityProvider {
        match self {
            Self::Google => IdentityProvider::Google,
        }
    }
}

#[derive(Clone, Debug)]
/// A configured provider.
pub(crate) struct ProviderConfig {
    /// Which provider this is.
    pub provider: Provider,
    /// Its client registration and endpoints.
    pub settings: OidcClientSettings,
}

impl ProviderConfig {
    /// Builds the authorization URL the browser is sent to.
    pub(crate) fn authorization_url(&self, state: &str, challenge: &str, nonce: &str) -> Url {
        let mut url = self.settings.authorization_url.clone();
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.settings.client_id)
            .append_pair("redirect_uri", self.settings.redirect_uri.as_str())
            .append_pair("scope", "openid email profile")
            .append_pair("state", state)
            .append_pair("nonce", nonce)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("prompt", "select_account");
        url
    }

    /// Whether an ID token's `iss` claim is this provider's.
    ///
    /// Google documents two spellings of its production issuer.
    pub(crate) fn accepts_issuer(&self, issuer: &str) -> bool {
        match self.provider {
            Provider::Google => {
                issuer == self.settings.issuer
                    || (self.settings.issuer == GOOGLE_ISSUER && issuer == "accounts.google.com")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn google(issuer: &str) -> ProviderConfig {
        ProviderConfig {
            provider: Provider::Google,
            settings: OidcClientSettings {
                client_id: "client".to_owned(),
                client_secret: "secret".to_owned(),
                redirect_uri: Url::parse("https://api.example.edu/cb").unwrap(),
                issuer: issuer.to_owned(),
                authorization_url: Url::parse("https://idp.example/auth?hd=x").unwrap(),
                token_url: Url::parse("https://idp.example/token").unwrap(),
                jwks_url: Url::parse("https://idp.example/jwks").unwrap(),
            },
        }
    }

    #[test]
    fn slugs_round_trip() {
        for provider in Provider::ALL {
            assert_eq!(Provider::from_slug(provider.slug()), Some(provider));
        }
        assert_eq!(Provider::from_slug("github"), None);
    }

    #[test]
    fn authorization_urls_carry_pkce_state_and_nonce() {
        let url = google(GOOGLE_ISSUER).authorization_url("st", "ch", "no");
        let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        for expected in [
            ("hd", "x"),
            ("response_type", "code"),
            ("client_id", "client"),
            ("redirect_uri", "https://api.example.edu/cb"),
            ("state", "st"),
            ("nonce", "no"),
            ("code_challenge", "ch"),
            ("code_challenge_method", "S256"),
        ] {
            assert!(
                pairs.contains(&(expected.0.to_owned(), expected.1.to_owned())),
                "missing {expected:?}"
            );
        }
        assert!(!url.as_str().contains("secret"));
    }

    #[test]
    fn google_accepts_both_documented_issuers_only_in_production() {
        let production = google(GOOGLE_ISSUER);
        assert!(production.accepts_issuer("https://accounts.google.com"));
        assert!(production.accepts_issuer("accounts.google.com"));
        assert!(!production.accepts_issuer("https://evil.example"));
        let test = google("http://127.0.0.1:9");
        assert!(test.accepts_issuer("http://127.0.0.1:9"));
        assert!(!test.accepts_issuer("accounts.google.com"));
    }
}
