//! The refresh-token cookie.
//!
//! The opaque refresh token travels only in this cookie and is never visible to
//! JavaScript:
//!
//! - `HttpOnly`: scripts cannot read it, so an XSS bug cannot steal it;
//! - `Secure` (unless `AUTH_REFRESH_COOKIE_SECURE=false` in development);
//! - `SameSite=Strict`: browsers send it only on same-site requests, so the
//!   frontend and API must share a registrable domain (for example
//!   `app.example.com` and `api.example.com`, or two `localhost` ports);
//! - `Path=/api/auth`: it is sent only to the authentication routes;
//! - no `Domain`: it is host-only;
//! - `Max-Age` equal to the session's remaining lifetime.
//!
//! Cookie-authenticated routes additionally require the CSRF header described
//! in [`super::csrf`].
//!
//! The OpenID Connect binding cookie (`school_oauth`) ties a sign-in started in
//! this browser to the provider's callback. It is `HttpOnly`, `Secure`, host-only,
//! limited to `Path=/api/auth/oauth`, lives ten minutes, and is `SameSite=Lax`:
//! the provider's redirect back is a cross-site top-level navigation, on which a
//! `Strict` cookie would not be sent. It holds a random value, never a token.

use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, header};
use cookie::{Cookie, SameSite, time};

/// Name of the refresh-token cookie.
pub const REFRESH_COOKIE: &str = "school_refresh";
/// Path the cookie is scoped to.
pub const REFRESH_COOKIE_PATH: &str = "/api/auth";

/// Builds the `Set-Cookie` value carrying a new refresh token.
pub fn set_refresh(token: &str, max_age: Duration, secure: bool) -> HeaderValue {
    let seconds = i64::try_from(max_age.as_secs()).unwrap_or(i64::MAX);
    render(token, time::Duration::seconds(seconds), secure)
}

/// Builds the `Set-Cookie` value that deletes the refresh cookie.
pub fn clear_refresh(secure: bool) -> HeaderValue {
    render("", time::Duration::ZERO, secure)
}

/// Returns the refresh token sent by the client, if exactly one well-formed
/// refresh cookie is present.
///
/// Several `Cookie` headers are allowed (HTTP/2 splits them), but two refresh
/// cookies are treated as none, so an injected duplicate cannot pick which
/// token is used.
pub fn read_refresh(headers: &HeaderMap) -> Option<String> {
    read_single(headers, REFRESH_COOKIE)
}

/// Name of the OpenID Connect binding cookie.
pub const OAUTH_COOKIE: &str = "school_oauth";
/// Path of the OpenID Connect binding cookie.
pub const OAUTH_COOKIE_PATH: &str = "/api/auth/oauth";

/// Builds the `Set-Cookie` value that binds a sign-in to this browser.
pub fn set_oauth_binding(value: &str, max_age: Duration, secure: bool) -> HeaderValue {
    let seconds = i64::try_from(max_age.as_secs()).unwrap_or(i64::MAX);
    render_oauth(value, time::Duration::seconds(seconds), secure)
}

/// Builds the `Set-Cookie` value that removes the binding cookie.
pub fn clear_oauth_binding(secure: bool) -> HeaderValue {
    render_oauth("", time::Duration::ZERO, secure)
}

/// Returns the binding cookie sent by the client, if exactly one is present.
pub fn read_oauth_binding(headers: &HeaderMap) -> Option<String> {
    read_single(headers, OAUTH_COOKIE)
}

/// Renders the binding cookie with its fixed security attributes.
fn render_oauth(value: &str, max_age: time::Duration, secure: bool) -> HeaderValue {
    let cookie = Cookie::build((OAUTH_COOKIE, value))
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Lax)
        .path(OAUTH_COOKIE_PATH)
        .max_age(max_age)
        .build();
    HeaderValue::from_str(&cookie.to_string()).unwrap_or_else(|_| {
        HeaderValue::from_static("school_oauth=; Max-Age=0; Path=/api/auth/oauth")
    })
}

/// Returns the value of cookie `name` when exactly one non-empty copy is sent.
fn read_single(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut found = None;
    for value in headers.get_all(header::COOKIE) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        for cookie in Cookie::split_parse(value).flatten() {
            if cookie.name() == name {
                if found.is_some() {
                    return None;
                }
                found = Some(cookie.value().to_owned());
            }
        }
    }
    found.filter(|token| !token.is_empty())
}

/// Renders one refresh cookie with the fixed security attributes.
fn render(value: &str, max_age: time::Duration, secure: bool) -> HeaderValue {
    let cookie = Cookie::build((REFRESH_COOKIE, value))
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Strict)
        .path(REFRESH_COOKIE_PATH)
        .max_age(max_age)
        .build();
    // Refresh tokens are base64url and every attribute is fixed ASCII, so the
    // rendered cookie is always a valid header value.
    HeaderValue::from_str(&cookie.to_string())
        .unwrap_or_else(|_| HeaderValue::from_static("school_refresh=; Max-Age=0; Path=/api/auth"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attributes(value: &HeaderValue) -> Vec<String> {
        value
            .to_str()
            .unwrap()
            .split(';')
            .map(|part| part.trim().to_owned())
            .collect()
    }

    #[test]
    fn refresh_cookie_has_every_security_attribute() {
        let value = set_refresh("tok-en_123", Duration::from_secs(604_800), true);
        let parts = attributes(&value);
        assert_eq!(parts[0], "school_refresh=tok-en_123");
        for expected in [
            "HttpOnly",
            "SameSite=Strict",
            "Secure",
            "Path=/api/auth",
            "Max-Age=604800",
        ] {
            assert!(
                parts.iter().any(|p| p == expected),
                "missing {expected}: {parts:?}"
            );
        }
        assert!(!parts.iter().any(|p| p.starts_with("Domain")));
    }

    #[test]
    fn secure_can_be_disabled_for_development_only_by_the_caller() {
        let parts = attributes(&set_refresh("t", Duration::from_secs(1), false));
        assert!(!parts.iter().any(|p| p == "Secure"));
        assert!(parts.iter().any(|p| p == "HttpOnly"));
    }

    #[test]
    fn clearing_expires_the_same_cookie() {
        let parts = attributes(&clear_refresh(true));
        assert_eq!(parts[0], "school_refresh=");
        assert!(parts.iter().any(|p| p == "Max-Age=0"));
        assert!(parts.iter().any(|p| p == "Path=/api/auth"));
    }

    fn headers(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::COOKIE, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn reads_the_refresh_cookie_among_others() {
        assert_eq!(
            read_refresh(&headers(&["theme=dark; school_refresh=abc", "x=1"])).as_deref(),
            Some("abc")
        );
        assert_eq!(read_refresh(&headers(&["theme=dark"])), None);
        assert_eq!(read_refresh(&headers(&["school_refresh="])), None);
        assert_eq!(read_refresh(&HeaderMap::new()), None);
    }

    #[test]
    fn duplicate_refresh_cookies_are_ignored() {
        assert_eq!(
            read_refresh(&headers(&["school_refresh=a; school_refresh=b"])),
            None
        );
        assert_eq!(
            read_refresh(&headers(&["school_refresh=a", "school_refresh=b"])),
            None
        );
    }

    #[test]
    fn oauth_binding_cookie_is_lax_short_lived_and_scoped() {
        let parts = attributes(&set_oauth_binding("bind", Duration::from_secs(600), true));
        assert_eq!(parts[0], "school_oauth=bind");
        for expected in [
            "HttpOnly",
            "SameSite=Lax",
            "Secure",
            "Path=/api/auth/oauth",
            "Max-Age=600",
        ] {
            assert!(parts.iter().any(|p| p == expected), "missing {expected}");
        }
        assert!(attributes(&clear_oauth_binding(true)).contains(&"Max-Age=0".to_owned()));
        assert_eq!(
            read_oauth_binding(&headers(&["school_refresh=a; school_oauth=b"])).as_deref(),
            Some("b")
        );
        assert_eq!(
            read_oauth_binding(&headers(&["school_oauth=a", "school_oauth=b"])),
            None
        );
    }
}
