//! The signed-only rule for replicated documents of a collection under a
//! policy: an unsigned document names nobody a policy could decide for, so a
//! node that applies the rule refuses it instead of passing it as public. No
//! node applies it today: every caller passes `signed_only` as false.

use defra_core::block::CrdtDelta;
use defra_core::Block;
use schema::CollectionVersion;

/// Whether `block`, a document's composite block of `collection`, is refused
/// for carrying no signature. `signed_only` says the node applies the rule.
/// A collection under no policy is never refused.
pub fn refuses_unsigned(signed_only: bool, collection: &CollectionVersion, block: &Block) -> bool {
    signed_only
        && collection.policy.is_some()
        && matches!(block.delta, CrdtDelta::Composite(_))
        && block.signature.is_none()
}
