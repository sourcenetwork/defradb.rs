//! Defradb-specific Zanzibar store implementations.

mod persistent;

pub use persistent::PersistentZanzibarStore;

mod transaction;
mod view;
pub use transaction::TransactionZanzibarStore;
pub use view::ViewEntries;

use zanzibar::types::Relationship;

/// Whether `rel` is one of the tuples the subject-first index serves: a
/// collection's `owner` on the node's own policy, the one set an admin revoke
/// decides (`NodeACP::clear_collection_ownership`).
///
/// Every other tuple — a DAC document relationship, a collection `reader`, a
/// node grant — has no index entry. The index exists
/// for that one deciding scan, so indexing the rest would only double the
/// writes on the document hot path. No backfill is needed: collection `owner`
/// tuples did not exist before this record was added, so every one of them
/// was written with its entry.
pub(super) fn indexed(policy_id: &str, rel: &Relationship) -> bool {
    policy_id == crate::nac::NODE_POLICY_ID
        && rel.resource == crate::nac::COLLECTION_RESOURCE_NAME
        && rel.relation == crate::nac::COLLECTION_OWNER_RELATION
}
