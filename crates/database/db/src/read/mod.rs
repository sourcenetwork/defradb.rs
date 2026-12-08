//! The read path: the fetchers a query resolves documents through.

pub mod autocommit;
pub mod commits;
pub mod doc;
pub(crate) mod index_count;
pub(crate) mod index_entries;
pub(crate) mod index_order;
pub(crate) mod index_stream;
pub(crate) mod json_conflicts;
pub mod lensed;
pub(crate) mod related_history;
pub mod seek;
pub(crate) mod vector;
pub mod versioned;
