//! Which revisions of a foreign home are proven to descend from the genesis
//! the node was given (`proofs/tla/ForeignPolicy.tla` HomeDecision).
//!
//! A revision is proven once the ancestry its finalized block commits to
//! includes a block already proven: an anchor, which is the highest revision
//! proven in each of the last [`TERMS`] terms, or else the genesis. Proving
//! from the newest anchor below the revision keeps the span short. A home
//! serves an ancestry proof only within its retained history and its proof
//! span, both of which a proof from height 0 leaves once the home has pruned
//! its first blocks or grown past the span.
//!
//! A later term voids the blocks above its cut, so an anchor that turns out
//! not to be an ancestor refuses nothing: the older anchors are tried, then
//! the genesis, and only the genesis decides that a revision belongs to
//! another history.

use std::iter;
use std::sync::Arc;

use acp_light_client::{AcpTransport, ProofClient, SyncState};
use alloy_primitives::B256;
use regolith::sync::Mutex;
use vera_domain::{AncestryProof, BlockId, ConsensusPublicKey};

use crate::provider::ProviderError;

/// How many terms keep an anchor.
pub(super) const TERMS: usize = 8;

const ANCESTRY_RESPONSE_BYTES: usize = 16 << 10;

/// The revision a read was answered at: its height and module state root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Revision {
    pub(super) height: u64,
    pub(super) root: B256,
}

impl Revision {
    pub(super) fn of(state: &SyncState) -> Self {
        Self {
            height: state.height,
            root: state.module_state_root,
        }
    }
}

/// What the finalized block of a proven revision says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Proven {
    pub(super) term: u64,
    pub(super) timestamp: u64,
}

#[derive(Clone, Copy, Debug)]
struct Anchor {
    height: u64,
    id: BlockId,
    root: B256,
    proven: Proven,
}

/// The revisions of one home proven to descend from its configured genesis.
pub(super) struct Lineage {
    transport: Arc<dyn AcpTransport>,
    trusted: ConsensusPublicKey,
    genesis: BlockId,
    anchors: Mutex<Vec<Anchor>>,
}

impl Lineage {
    pub(super) fn new(
        transport: Arc<dyn AcpTransport>,
        trusted: ConsensusPublicKey,
        genesis: [u8; 32],
    ) -> Self {
        Self {
            transport,
            trusted,
            genesis: BlockId(B256::from(genesis)),
            anchors: Mutex::new(Vec::new()),
        }
    }

    /// The height of the highest proven revision, 0 while only the genesis
    /// is.
    pub(super) async fn newest(&self) -> u64 {
        let anchors = self.anchors.lock().await;
        anchors
            .iter()
            .map(|anchor| anchor.height)
            .max()
            .unwrap_or(0)
    }

    /// Whether `revision` descends from the genesis: what its block says of
    /// it when it does, `None` when the genesis is shown not to be its
    /// ancestor. The block is checked under the trusted key and the proof
    /// against the ancestry that block commits to, so neither answer is
    /// taken from the home. An error is a home that has not proven it yet.
    pub(super) async fn proves(
        &self,
        proofs: &ProofClient,
        revision: Revision,
    ) -> Result<Option<Proven>, ProviderError> {
        let anchors = self.anchors.lock().await.clone();
        if let Some(anchor) = anchors
            .iter()
            .find(|anchor| anchor.height == revision.height && anchor.root == revision.root)
        {
            return Ok(Some(anchor.proven));
        }
        let light = proofs
            .get_light_block(revision.height)
            .await
            .map_err(|error| ProviderError::Query(format!("ancestry block: {error}")))?;
        let block = vera_domain::verify_finalized_block(&light, &self.trusted)
            .map_err(|error| ProviderError::Query(format!("ancestry block: {error}")))?;
        if block.height != revision.height || block.module_state_root != revision.root {
            return Err(ProviderError::Query(
                "ancestry block differs from the verified revision".into(),
            ));
        }
        let proven = Proven {
            term: block.term,
            timestamp: block.timestamp,
        };
        let below = anchors
            .iter()
            .rev()
            .filter(|anchor| anchor.height < revision.height)
            .map(|anchor| (anchor.height, anchor.id));
        for (height, id) in below.chain(iter::once((0, self.genesis))) {
            match self.ancestry(height, revision.height).await {
                Ok(proof) if block.has_ancestor(height, &id, &proof) => {
                    self.record(Anchor {
                        height: revision.height,
                        id: block.id(),
                        root: revision.root,
                        proven,
                    })
                    .await;
                    return Ok(Some(proven));
                }
                Ok(_) if height == 0 => return Ok(None),
                Err(error) if height == 0 => return Err(error),
                Ok(_) | Err(_) => {}
            }
        }
        Ok(None)
    }

    async fn ancestry(&self, from: u64, to: u64) -> Result<AncestryProof, ProviderError> {
        let value = self
            .transport
            .call(
                "vera_getAncestryProof",
                serde_json::json!([from, to]),
                ANCESTRY_RESPONSE_BYTES,
            )
            .await
            .map_err(|error| ProviderError::Query(format!("ancestry proof: {error}")))?;
        serde_json::from_value(value)
            .map_err(|error| ProviderError::Query(format!("ancestry proof: {error}")))
    }

    /// Keeps `anchor` as its term's anchor when it is that term's highest,
    /// dropping the oldest term's past [`TERMS`].
    async fn record(&self, anchor: Anchor) {
        let mut anchors = self.anchors.lock().await;
        match anchors
            .iter_mut()
            .find(|held| held.proven.term == anchor.proven.term)
        {
            Some(held) if held.height < anchor.height => *held = anchor,
            Some(_) => {}
            None => {
                anchors.push(anchor);
                anchors.sort_by_key(|held| held.proven.term);
                if anchors.len() > TERMS {
                    anchors.remove(0);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "lineage_tests.rs"]
mod tests;
