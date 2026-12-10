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
    /// Microsoft personal and work or school accounts (`/oauth/microsoft/...`).
    Microsoft,
}

impl Provider {
    /// Every supported provider.
    pub(crate) const ALL: [Self; 2] = [Self::Google, Self::Microsoft];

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
            Self::Microsoft => "microsoft",
        }
    }

    /// The stored identity provider.
    pub(crate) const fn identity_provider(self) -> IdentityProvider {
        match self {
            Self::Google => IdentityProvider::Google,
            Self::Microsoft => IdentityProvider::Microsoft,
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
    ///
    /// A `fresh_login` asks the provider to authenticate the user again rather than
    /// reuse its session, and to say when it last did. The browser can edit this URL,
    /// so it is only a request: the callback decides by the signed `auth_time`.
    ///
    /// Microsoft honours `prompt=login`, and sends `auth_time` once it is configured
    /// as an optional claim. Google has no `prompt=login`; it sends `auth_time` when
    /// asked through `claims` and "Session age claims" is enabled for the app.
    pub(crate) fn authorization_url(
        &self,
        state: &str,
        challenge: &str,
        nonce: &str,
        fresh_login: bool,
    ) -> Url {
        let mut url = self.settings.authorization_url.clone();
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.settings.client_id)
            .append_pair("redirect_uri", self.settings.redirect_uri.as_str())
            .append_pair("scope", "openid email profile")
            .append_pair("state", state)
            .append_pair("nonce", nonce)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256");
        let prompt = match self.provider {
            Provider::Microsoft if fresh_login => "login",
            Provider::Google | Provider::Microsoft => "select_account",
        };
        url.query_pairs_mut().append_pair("prompt", prompt);
        if fresh_login && self.provider == Provider::Google {
            url.query_pairs_mut()
                .append_pair("max_age", "0")
                .append_pair("claims", r#"{"id_token":{"auth_time":{"essential":true}}}"#);
        }
        url
    }

    /// Whether an ID token's `iss` claim is this provider's.
    ///
    /// Google documents two spellings of its production issuer. Microsoft's
    /// multi-tenant endpoint issues tokens from each user's own tenant, so the
    /// issuer must be exactly `{authority}/{tid}/v2.0` for the token's `tid`,
    /// which must be a GUID.
    pub(crate) fn accepts_issuer(&self, issuer: &str, tenant: Option<&str>) -> bool {
        match self.provider {
            Provider::Google => {
                issuer == self.settings.issuer
                    || (self.settings.issuer == GOOGLE_ISSUER && issuer == "accounts.google.com")
            }
            Provider::Microsoft => tenant.is_some_and(|tenant| {
                is_guid(tenant) && issuer == format!("{}/{tenant}/v2.0", self.settings.issuer)
            }),
        }
    }

    /// Whether a key published for `key_issuer` may sign a token with this `iss`
    /// and `tid`.
    ///
    /// Microsoft's shared key set holds keys for every tenant (`issuer` contains the
    /// placeholder `{tenantid}`) and keys for one tenant only, such as personal
    /// accounts. A key must never vouch for another tenant, so the key's issuer,
    /// with the token's tenant filled in, must equal the token's. A Microsoft key
    /// without an issuer is refused. Google's keys have no such scope.
    pub(crate) fn accepts_signing_key(
        &self,
        key_issuer: Option<&str>,
        issuer: &str,
        tenant: Option<&str>,
    ) -> bool {
        match self.provider {
            Provider::Google => true,
            Provider::Microsoft => key_issuer.zip(tenant).is_some_and(|(key_issuer, tenant)| {
                key_issuer.replace("{tenantid}", tenant) == issuer
            }),
        }
    }

    /// The tenant to store with the identity: Microsoft's `tid`, nothing for
    /// other providers.
    pub(crate) fn tenant(&self, tenant: Option<String>) -> Option<String> {
        match self.provider {
            Provider::Google => None,
            Provider::Microsoft => tenant,
        }
    }

    /// Whether the provider's `email_verified` claim can be trusted.
    ///
    /// Microsoft Entra ID does not guarantee that a work or school account's
    /// `email` was verified, so Microsoft accounts verify through School's own
    /// email flow.
    pub(crate) fn trusts_email_verification(&self) -> bool {
        match self.provider {
            Provider::Google => true,
            Provider::Microsoft => false,
        }
    }
}

/// Whether `value` is a GUID in its canonical `8-4-4-4-12` hexadecimal form.
fn is_guid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(provider: Provider, issuer: &str) -> ProviderConfig {
        ProviderConfig {
            provider,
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

    fn google(issuer: &str) -> ProviderConfig {
        config(Provider::Google, issuer)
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
        let url = google(GOOGLE_ISSUER).authorization_url("st", "ch", "no", false);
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
        assert!(pairs.contains(&("prompt".to_owned(), "select_account".to_owned())));
        let fresh = google(GOOGLE_ISSUER).authorization_url("st", "ch", "no", true);
        let fresh: Vec<(String, String)> = fresh.query_pairs().into_owned().collect();
        assert!(fresh.contains(&("prompt".to_owned(), "select_account".to_owned())));
        assert!(fresh.contains(&("max_age".to_owned(), "0".to_owned())));
        assert!(fresh.contains(&(
            "claims".to_owned(),
            r#"{"id_token":{"auth_time":{"essential":true}}}"#.to_owned()
        )));
        let microsoft = config(Provider::Microsoft, "https://login.microsoftonline.com")
            .authorization_url("st", "ch", "no", true);
        let microsoft: Vec<(String, String)> = microsoft.query_pairs().into_owned().collect();
        assert!(microsoft.contains(&("prompt".to_owned(), "login".to_owned())));
    }

    #[test]
    fn google_accepts_both_documented_issuers_only_in_production() {
        let production = google(GOOGLE_ISSUER);
        assert!(production.accepts_issuer("https://accounts.google.com", None));
        assert!(production.accepts_issuer("accounts.google.com", None));
        assert!(!production.accepts_issuer("https://evil.example", None));
        let test = google("http://127.0.0.1:9");
        assert!(test.accepts_issuer("http://127.0.0.1:9", None));
        assert!(!test.accepts_issuer("accounts.google.com", None));
        assert_eq!(production.tenant(Some("t".to_owned())), None);
    }

    #[test]
    fn microsoft_issuers_must_match_the_tokens_own_guid_tenant() {
        let microsoft = config(Provider::Microsoft, "https://login.microsoftonline.com");
        let personal = "9188040d-6c67-4c5b-b112-36a304b66dad";
        let organization = "72f988bf-86f1-41af-91ab-2d7cd011db47";
        for tenant in [personal, organization] {
            let issuer = format!("https://login.microsoftonline.com/{tenant}/v2.0");
            assert!(microsoft.accepts_issuer(&issuer, Some(tenant)), "{tenant}");
        }
        let issuer = format!("https://login.microsoftonline.com/{organization}/v2.0");
        assert!(
            !microsoft.accepts_issuer(&issuer, Some(personal)),
            "tid mismatch"
        );
        assert!(!microsoft.accepts_issuer(&issuer, None), "tid required");
        assert!(!microsoft.accepts_issuer(
            "https://login.microsoftonline.com/common/v2.0",
            Some("common")
        ));
        assert!(!microsoft.accepts_issuer(
            "https://sts.windows.net/72f988bf-86f1-41af-91ab-2d7cd011db47/",
            Some(organization)
        ));
        assert!(!microsoft.trusts_email_verification());
        assert_eq!(
            microsoft.tenant(Some(organization.to_owned())).as_deref(),
            Some(organization)
        );
    }

    #[test]
    fn microsoft_signing_keys_are_limited_to_their_issuer() {
        let microsoft = config(Provider::Microsoft, "https://login.microsoftonline.com");
        let personal = "9188040d-6c67-4c5b-b112-36a304b66dad";
        let organization = "72f988bf-86f1-41af-91ab-2d7cd011db47";
        let issuer = |tenant: &str| format!("https://login.microsoftonline.com/{tenant}/v2.0");
        let accepts = |key: Option<&str>, tenant: &str| {
            microsoft.accepts_signing_key(key, &issuer(tenant), Some(tenant))
        };

        let shared = issuer("{tenantid}");
        assert!(accepts(Some(&shared), personal));
        assert!(accepts(Some(&shared), organization));
        let consumer = issuer(personal);
        assert!(accepts(Some(&consumer), personal));
        assert!(!accepts(Some(&consumer), organization));
        assert!(!accepts(None, organization));
        assert!(!microsoft.accepts_signing_key(Some(&shared), &issuer(organization), None));
        assert!(google(GOOGLE_ISSUER).accepts_signing_key(None, GOOGLE_ISSUER, None));
    }

    #[test]
    fn guids_are_canonical_hex_groups() {
        assert!(is_guid("9188040d-6c67-4c5b-b112-36a304b66dad"));
        assert!(!is_guid("9188040d6c674c5bb11236a304b66dad"));
        assert!(!is_guid("9188040d-6c67-4c5b-b112-36a304b66daz"));
        assert!(!is_guid("organizations"));
    }
}
