//! Indexes over blind fields, kept up to date after the write.
//!
//! A blind write (a counter increment) never learns the value it lands on, so
//! it cannot move its index entry. It owes the index the document instead
//! (`crate::owed`), which never conflicts. A drain later moves the entry to
//! the live value, finding the old one through the document's position record,
//! and truncates the log through what it planned. Until then a read through the
//! index checks the documents still in the log live (`proofs/tla/DeferredIndex.tla`).

mod cleanup;
mod drain;
mod kind;
#[cfg(test)]
mod lifecycle_tests;
mod mode;
mod overlay;
mod record;

pub(crate) use cleanup::{past_entries, remove_page};
pub use kind::KIND;
pub(crate) use kind::{kind, target};
pub(crate) use mode::kept_in_other_mode;
pub(crate) use record::{decode_record, encode_record, Frame};
