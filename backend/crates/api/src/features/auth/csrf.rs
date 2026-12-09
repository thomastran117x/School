//! CSRF protection for cookie-authenticated routes.
//!
//! Routes authorized by the refresh cookie (refresh and logout) require the
//! request header `X-CSRF-Protection: 1`. Together with the cookie's
//! `SameSite=Strict`, this blocks cross-site request forgery:
//!
//! - an HTML form or navigation cannot set custom headers;
//! - a cross-origin `fetch` that sets one triggers a CORS preflight, which the
//!   exact-origin allowlist (`CORS_ALLOWED_ORIGINS`) refuses for other origins.
//!
//! The header carries no secret; its presence is the proof. Bearer-authenticated
//! routes do not need it, because browsers never attach `Authorization`
//! automatically.

use axum::{extract::FromRequestParts, http::request::Parts};

use crate::error::AppError;

/// Name of the required header.
pub const CSRF_HEADER: &str = "x-csrf-protection";
/// The only accepted header value.
const CSRF_VALUE: &[u8] = b"1";

/// Extractor that rejects the request with 403 unless the CSRF header is present.
///
/// Put it before any extractor that reads the body.
#[derive(Clone, Copy, Debug)]
pub struct CsrfProtected;

impl<S> FromRequestParts<S> for CsrfProtected
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let mut values = parts.headers.get_all(CSRF_HEADER).iter();
        match (values.next(), values.next()) {
            (Some(value), None) if value.as_bytes() == CSRF_VALUE => Ok(Self),
            _ => {
                tracing::debug!("request rejected: missing or invalid CSRF header");
                Err(AppError::Forbidden)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{Request, StatusCode};

    use super::*;

    async fn check(values: &[&str]) -> Result<CsrfProtected, AppError> {
        let mut builder = Request::builder();
        for value in values {
            builder = builder.header(CSRF_HEADER, *value);
        }
        let (mut parts, ()) = builder.body(()).unwrap().into_parts();
        CsrfProtected::from_request_parts(&mut parts, &()).await
    }

    #[tokio::test]
    async fn accepts_exactly_one_header_with_value_one() {
        assert!(check(&["1"]).await.is_ok());
    }

    #[tokio::test]
    async fn rejects_missing_wrong_or_repeated_headers_with_403() {
        for values in [&[][..], &["0"], &["true"], &["1", "1"]] {
            let error = check(values).await.unwrap_err();
            assert_eq!(error.status(), StatusCode::FORBIDDEN, "{values:?}");
        }
    }
}
