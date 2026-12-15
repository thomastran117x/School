//! Course-scoped teaching content. The HTTP layers follow in #92 and #95.

mod entities;
#[cfg(test)]
mod integration;
// Draft constructors will be used by the authoring APIs.
#[allow(dead_code)]
mod models;
// These entry points will be consumed by the authoring and reader APIs.
#[allow(dead_code)]
pub(crate) mod store;
