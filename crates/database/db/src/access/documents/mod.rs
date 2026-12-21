//! A document under a document policy, judged block by block against its
//! policy's relationship log (`relationship_log::Document`).
//!
//! Every stored block of such a document has a record (its author, parents
//! and pin) and a verdict: valid, void or waiting. A block is judged with
//! the rest of its document whenever one is stored, on write and on merge
//! through the same function, and again as owed work when the log withdraws
//! something. When the set of valid blocks changes, the document's state is
//! rebuilt by replaying its valid blocks, its indexes following the
//! difference. A refused block is never stored.

mod announce;
pub(crate) mod auto_stamp;
mod error;
mod explain;
mod finalize;
mod judge;
mod keys;
pub(crate) mod owed;
mod rebuild;
mod record;
mod release;
mod settle;
mod wait;
mod write;

pub use error::DocumentError;
pub use explain::{Awaited, BlockExplained, DocumentExplained};
pub(crate) use judge::is_void;
pub(crate) use settle::Incoming;
pub(crate) use wait::{missing, Missing};
