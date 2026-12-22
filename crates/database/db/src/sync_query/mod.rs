//! Sync queries: a prolly tree per registered query of the live documents
//! that match it, so two nodes compare roots to find what differs (#4044).
//!
//! A write never touches a tree. It reads its collection's registrations in
//! its own transaction and notes each document it changes in every query's
//! log ([`note`]). The owed-work drain applies the notes in pages: it reads
//! each noted document as it is now, edits the tree outside any transaction,
//! then commits the new root with the member index and the log's truncation.
//! A new query first backfills the documents that existed when it was
//! registered (`proofs/tla/QueryTreeMaintenance.tla`).

mod api;
mod drain;
mod error;
mod filter;
mod id;
mod kind;
mod leaf;
mod note;
mod record;
mod registry;
mod version;

pub use api::{SyncQuery, SyncQueryState, SyncQueryStatus, MAX_PER_COLLECTION, MAX_PER_NODE};
pub use error::{Error, Result};
pub use id::QueryId;
pub use kind::KIND;

pub(crate) use kind::kind;
pub use note::NoteTo;

pub(crate) use note::{note, note_many};
pub(crate) use version::{forget_collection, refuse_filtered_field_change, restart_backfills};
