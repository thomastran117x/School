//! Validated, normalized email addresses.
//!
//! [`EmailAddress`] is the only way to build a signup record or look up a local
//! login, so every code path agrees on one normalization:
//!
//! 1. surrounding whitespace is removed;
//! 2. the result must be a syntactically valid address of at most
//!    [`MAX_EMAIL_LEN`] characters;
//! 3. the canonical form used for uniqueness and lookup is the Unicode
//!    lower-case of the trimmed address.
//!
//! The address as entered (trimmed) is kept for display and correspondence.
//! Both forms are personal data: `Debug` prints `[REDACTED]`.

use std::fmt;

use thiserror::Error;
use validator::ValidateEmail;

use crate::extract::rules::MAX_EMAIL_LEN;

/// A syntactically valid email address with its canonical lookup form.
#[derive(Clone, PartialEq, Eq)]
pub struct EmailAddress {
    /// The trimmed address as entered.
    original: String,
    /// The lower-cased canonical address stored in `users.normalized_email`.
    normalized: String,
}

/// The input is not an acceptable email address. Carries no input data.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("email address is invalid")]
pub struct InvalidEmail;

impl EmailAddress {
    /// Trims, validates and normalizes `raw`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidEmail`] when the trimmed value is empty, longer than
    /// [`MAX_EMAIL_LEN`] characters, or not a valid address.
    pub fn parse(raw: &str) -> Result<Self, InvalidEmail> {
        let original = raw.trim();
        let too_long = u64::try_from(original.chars().count()).map_or(true, |n| n > MAX_EMAIL_LEN);
        if original.is_empty() || too_long || !original.validate_email() {
            return Err(InvalidEmail);
        }
        Ok(Self {
            original: original.to_owned(),
            normalized: original.to_lowercase(),
        })
    }

    /// The trimmed address as entered.
    pub fn as_str(&self) -> &str {
        &self.original
    }

    /// The canonical form used for uniqueness, lookup and per-account rate limits.
    pub fn normalized(&self) -> &str {
        &self.normalized
    }
}

impl fmt::Debug for EmailAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("EmailAddress([REDACTED])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_lower_cases_the_canonical_form() {
        let email = EmailAddress::parse("  Student.Name@Example.COM \n").unwrap();
        assert_eq!(email.as_str(), "Student.Name@Example.COM");
        assert_eq!(email.normalized(), "student.name@example.com");
    }

    #[test]
    fn case_variants_share_one_canonical_form() {
        let a = EmailAddress::parse("ALICE@example.com").unwrap();
        let b = EmailAddress::parse("alice@EXAMPLE.com").unwrap();
        assert_eq!(a.normalized(), b.normalized());
        assert_ne!(a.as_str(), b.as_str());
    }

    #[test]
    fn rejects_empty_malformed_and_over_long_addresses() {
        for rejected in [
            "",
            "   ",
            "no-at-sign",
            "a@",
            "@example.com",
            "a b@example.com",
        ] {
            assert_eq!(
                EmailAddress::parse(rejected),
                Err(InvalidEmail),
                "{rejected:?}"
            );
        }
        let local = "a".repeat(64);
        let label = "b".repeat(63);
        // 64 + 1 + 4 * 64 = 321 characters: syntactically plausible but too long.
        let too_long = format!("{local}@{label}.{label}.{label}.{label}");
        assert!(too_long.chars().count() > 254);
        assert_eq!(EmailAddress::parse(&too_long), Err(InvalidEmail));
    }

    #[test]
    fn debug_output_never_contains_the_address() {
        let email = EmailAddress::parse("private@example.com").unwrap();
        let rendered = format!("{email:?}");
        assert!(!rendered.contains("private"), "{rendered}");
        assert!(rendered.contains("[REDACTED]"));
    }
}
