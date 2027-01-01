//! The read path: the fetchers a query resolves documents through.

pub mod autocommit;
pub mod blob;
pub mod blob_reader;
pub mod blob_seek;
pub mod blob_version;
pub mod commits;
mod deleted_cursor;
pub mod doc;
mod fulltext;
pub(crate) mod index_count;
pub(crate) mod index_entries;
pub(crate) mod index_order;
pub(crate) mod index_stream;
pub(crate) mod json_conflicts;
pub mod lensed;
pub(crate) mod related_history;
pub(crate) mod sagax_raw;
pub mod seek;
pub(crate) mod vector;
pub mod versioned;
pub(crate) mod view_cache;
