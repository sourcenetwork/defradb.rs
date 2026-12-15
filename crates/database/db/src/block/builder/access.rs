//! What a composite block of a collection with a document policy carries
//! beside its data, set before the block is signed so the signature covers
//! it: the relationship operations its author held (the pin), and the caller
//! a node attests when it signs with its own key. Nothing is set for a
//! collection without a policy, so its blocks and CIDs are as before.

use defra_core::block::Block;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlockAccess {
    /// The pinned operations' CIDs, as text. A document's first block pins
    /// nothing: its pinned view is its create.
    pub(crate) pin: Option<Vec<String>>,
    pub(crate) attested: Option<String>,
}

impl BlockAccess {
    /// For the first block of a document written in a request that attests
    /// `attested`.
    pub(crate) fn first(attested: Option<&str>) -> Self {
        Self {
            pin: None,
            attested: attested.map(str::to_owned),
        }
    }

    pub(crate) fn apply(&self, block: &mut Block) {
        block.pin = self.pin.clone();
        block.attested = self.attested.clone();
    }
}
