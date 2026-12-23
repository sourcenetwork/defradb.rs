//! The rule a node in Vera mode applies to replicated documents of a
//! collection under a policy: every block of theirs is signed. A node in
//! Vera mode signs what it writes, so an unsigned document comes from a
//! writer that is not in Vera mode, and it names nobody whose registration
//! the receiver could wait for. It is refused instead of passing as public
//! (`proofs/tla/VeraObjectVisibility.tla`).

use defra_core::block::CrdtDelta;
use defra_core::Block;
use schema::CollectionVersion;

/// Whether `block`, a document's composite block of `collection`, is refused
/// for carrying no signature. `signed_only` says the node is in Vera mode.
/// A collection under no policy is never refused.
pub fn refuses_unsigned(signed_only: bool, collection: &CollectionVersion, block: &Block) -> bool {
    signed_only
        && collection.policy.is_some()
        && matches!(block.delta, CrdtDelta::Composite(_))
        && block.signature.is_none()
}
