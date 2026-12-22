//! The local keys a view keeps for its groups (Local group state in #3647).
//!
//! None is a block and none is synced. Each is a family of its own in the
//! store's family table (`backends::regolith::families`), so a collection's
//! document-value scans, truncates and range deletes never meet them. Short
//! IDs and the output index are the store's ordered uvarints; a grouping ID
//! is 32 raw bytes and may hold the separator, so every key is read back by
//! each piece's own length, never split at separators.

mod entry_count;
mod generation;
mod group_head;
mod position;
mod read;
mod staging;
mod tree_root;

pub use entry_count::ViewEntryCountKey;
pub use generation::ViewGenerationKey;
pub use group_head::ViewGroupHeadKey;
pub use position::ViewPositionKey;
pub use staging::ViewStagingKey;
pub use tree_root::ViewTreeRootKey;

/// The bytes of a grouping ID: a SHA-256 digest, with nothing before it.
pub type GroupingIdBytes = [u8; GROUPING_ID_LEN];

/// How many bytes a grouping ID takes in a key.
pub const GROUPING_ID_LEN: usize = 32;

#[cfg(test)]
mod tests;
