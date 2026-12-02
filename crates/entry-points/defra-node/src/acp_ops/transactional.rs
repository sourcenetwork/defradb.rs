//! The core's relationship types, under the names this crate's callers use.

pub(crate) use db::DocRelationship as Relationship;
pub use db::RelationshipChange;
#[cfg(all(test, feature = "vera", not(target_arch = "wasm32")))]
pub(crate) use db::OWED_SETTLE_DEADLINE;

pub(super) use db::settle_owed_changes;
