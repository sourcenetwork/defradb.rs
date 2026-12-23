//! A document under a document policy, judged block by block against its
//! policy's relationship log (`relationship_log::Document`).
//!
//! Every stored block of such a document has a record (its author, parents
//! and pin) and a verdict: valid, void or waiting. A block is judged with
//! the rest of its document whenever one is stored, on write and on merge
//! through the same function, and again as owed work when a stored
//! operation can change its verdicts. When the set of valid blocks changes, the document's state is
//! rebuilt by replaying its valid blocks, its indexes following the
//! difference. A peer's block refused for its author's standing in what it
//! pins is kept apart (`apart`), since the records can change that; any
//! other refused block is never stored.

mod announce;
pub(crate) mod apart;
pub(crate) mod auto_stamp;
mod error;
mod explain;
mod finalize;
mod judge;
mod keys;
mod offer;
pub(crate) mod owed;
mod rebuild;
mod record;
mod release;
mod settle;
mod share;
mod wait;
mod write;

pub use error::DocumentError;
pub use explain::{Awaited, BlockExplained, DocumentExplained, Holders};
pub(crate) use judge::is_void;
pub(crate) use settle::{Incoming, Settled};
pub(crate) use wait::{missing, Missing};
