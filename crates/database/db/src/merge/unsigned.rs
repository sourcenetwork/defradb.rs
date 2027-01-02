//! The rule against unsigned replicated documents of a collection under a
//! policy. A node in Vera mode refuses them at the receive gate and merge;
//! a Local ACP node refuses them at merge. An unsigned document names nobody
//! whose registration the receiver could wait for, so it is refused instead
//! of passing as public (`proofs/tla/VeraObjectVisibility.tla`).

use defra_core::block::CrdtDelta;
use defra_core::Block;
use schema::CollectionVersion;

/// Whether `block`, a document's composite block of `collection`, is refused
/// for carrying no signature. `refuses` says this gate refuses unsigned
/// blocks. A collection under no policy is never refused.
pub fn refuses_unsigned(refuses: bool, collection: &CollectionVersion, block: &Block) -> bool {
    refuses
        && collection.policy.is_some()
        && matches!(block.delta, CrdtDelta::Composite(_))
        && block.signature.is_none()
}
