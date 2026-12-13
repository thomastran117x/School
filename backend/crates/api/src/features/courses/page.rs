//! Keyset pagination for course and roster listings.
//!
//! A page is requested with `limit` and the opaque `cursor` returned as
//! `next_cursor` by the previous page. The cursor names the last row's sort key,
//! so pages stay stable while rows are added: nothing is skipped or repeated. It
//! holds only values the client has already seen and grants no access, because
//! every query is scoped to the caller again.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sea_orm::prelude::{ChronoDateTimeUtc, DateTime, Uuid};
use serde::Serialize;

use crate::error::AppError;

/// Rows returned when the request names no limit.
pub(crate) const DEFAULT_LIMIT: u64 = 20;
/// Largest accepted `limit`.
pub(crate) const MAX_LIMIT: u64 = 100;
/// Encoded size: group, big-endian microseconds, UUID.
const CURSOR_BYTES: usize = 1 + 8 + 16;

/// Sort key of the last row of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// Leading sort group, for listings ordered by role first; otherwise 0.
    pub group: u8,
    /// Time component, with the microsecond precision MySQL stores.
    pub at: DateTime,
    /// Tie-breaking id.
    pub id: Uuid,
}

impl Cursor {
    /// Encodes the cursor as an opaque base64url string.
    pub fn encode(&self) -> String {
        let mut bytes = Vec::with_capacity(CURSOR_BYTES);
        bytes.push(self.group);
        bytes.extend(self.at.and_utc().timestamp_micros().to_be_bytes());
        bytes.extend(self.id.as_bytes());
        URL_SAFE_NO_PAD.encode(bytes)
    }

    /// Decodes a client-supplied cursor.
    ///
    /// # Errors
    ///
    /// [`AppError::Validation`] for anything [`Self::encode`] cannot produce.
    pub fn decode(raw: &str) -> Result<Self, AppError> {
        Self::parse(raw).ok_or_else(|| AppError::Validation("invalid cursor".to_owned()))
    }

    /// Returns `None` for a malformed value.
    fn parse(raw: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(raw).ok()?;
        let (group, rest) = bytes.split_first()?;
        let (at, id) = rest.split_at_checked(8)?;
        let micros = i64::from_be_bytes(at.try_into().ok()?);
        Some(Self {
            group: *group,
            at: ChronoDateTimeUtc::from_timestamp_micros(micros)?.naive_utc(),
            id: Uuid::from_slice(id).ok()?,
        })
    }
}

/// A requested page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRequest {
    /// Maximum rows to return.
    pub limit: u64,
    /// Continue after this row; `None` starts at the beginning.
    pub after: Option<Cursor>,
}

impl PageRequest {
    /// Builds a page request from validated query parameters.
    ///
    /// # Errors
    ///
    /// [`AppError::Validation`] for a malformed cursor.
    pub fn new(limit: Option<u64>, cursor: Option<&str>) -> Result<Self, AppError> {
        Ok(Self {
            limit: limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT),
            after: cursor.map(Cursor::decode).transpose()?,
        })
    }

    /// Rows a query should fetch: one extra reveals whether a next page exists.
    pub fn fetch(&self) -> u64 {
        self.limit + 1
    }

    /// Splits the fetched rows into the page and the cursor of the next one.
    pub fn finish<T>(&self, mut rows: Vec<T>, key: impl Fn(&T) -> Cursor) -> Page<T> {
        let limit = usize::try_from(self.limit).unwrap_or(usize::MAX);
        let next = if rows.len() > limit {
            rows.truncate(limit);
            rows.last().map(key)
        } else {
            None
        };
        Page { items: rows, next }
    }
}

/// One page of rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T> {
    /// The rows, in listing order.
    pub items: Vec<T>,
    /// Where the next page starts; `None` on the last page.
    pub next: Option<Cursor>,
}

/// JSON body of every paginated listing.
#[derive(Debug, Serialize)]
pub struct PageResponse<T> {
    /// The rows, in listing order.
    pub items: Vec<T>,
    /// Pass as `cursor` to get the next page; `null` on the last page.
    pub next_cursor: Option<String>,
}

impl<T> PageResponse<T> {
    /// Shapes a page, converting each row to its response model.
    pub fn new<R>(page: Page<R>, shape: impl FnMut(R) -> T) -> Self {
        Self {
            next_cursor: page.next.map(|cursor| cursor.encode()),
            items: page.items.into_iter().map(shape).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(micros: i64) -> Cursor {
        Cursor {
            group: 1,
            at: ChronoDateTimeUtc::from_timestamp_micros(micros)
                .unwrap()
                .naive_utc(),
            id: Uuid::now_v7(),
        }
    }

    #[test]
    fn cursors_round_trip_with_microseconds() {
        let original = cursor(1_797_000_000_123_456);
        assert_eq!(Cursor::decode(&original.encode()).unwrap(), original);
    }

    #[test]
    fn malformed_cursors_are_client_errors() {
        let valid = cursor(1).encode();
        for raw in [
            "",
            "!!",
            "AAAA",
            &valid[..valid.len() - 4],
            &format!("{valid}AAAA"),
        ] {
            assert!(
                matches!(Cursor::decode(raw), Err(AppError::Validation(_))),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn the_extra_row_becomes_the_next_cursor_only_when_present() {
        let page = PageRequest::new(Some(2), None).unwrap();
        assert_eq!(page.fetch(), 3);
        let rows = vec![cursor(3), cursor(2), cursor(1)];
        let full = page.finish(rows.clone(), |row| *row);
        assert_eq!(full.items, rows[..2]);
        assert_eq!(full.next, Some(rows[1]));
        let last = page.finish(rows[..2].to_vec(), |row| *row);
        assert_eq!((last.items.len(), last.next), (2, None));
    }

    #[test]
    fn limits_default_and_are_bounded() {
        assert_eq!(PageRequest::new(None, None).unwrap().limit, DEFAULT_LIMIT);
        assert_eq!(PageRequest::new(Some(0), None).unwrap().limit, 1);
        assert_eq!(
            PageRequest::new(Some(u64::MAX), None).unwrap().limit,
            MAX_LIMIT
        );
    }
}
