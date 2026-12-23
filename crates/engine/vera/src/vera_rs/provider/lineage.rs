//! Which revisions of a foreign home are proven to descend from the genesis
//! the node was given (`proofs/tla/ForeignPolicy.tla` HomeDecision).
//!
//! A revision is proven once the ancestry its finalized block commits to
//! includes a block already proven: an anchor, which is the highest revision
//! proven in each of the last [`TERMS`] terms and, when a higher revision in
//! a term was proven, the highest at or below the height the light client
//! held, or else the genesis. Proving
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

use acp_light_client::{AcpTransport, FollowError, ProofClient, SyncState};
use alloy_primitives::B256;
use regolith::sync::Mutex;
use vera_domain::{AncestryProof, BlockId, LightBlockError};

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

/// The height the light client holds when an anchor is recorded, asked after
/// the proof so an overlapping read's older snapshot cannot drop an anchor a
/// later read kept.
pub(super) trait HeldHeight: Fn() -> Option<u64> {}

impl<F> HeldHeight for F where F: Fn() -> Option<u64> {}

/// The revisions of one home proven to descend from its configured genesis.
pub(super) struct Lineage {
    transport: Arc<dyn AcpTransport>,
    genesis: BlockId,
    anchors: Mutex<Vec<Anchor>>,
    #[cfg(test)]
    recorded: std::sync::atomic::AtomicU64,
}

impl Lineage {
    pub(super) fn new(transport: Arc<dyn AcpTransport>, genesis: [u8; 32]) -> Self {
        Self {
            transport,
            genesis: BlockId(B256::from(genesis)),
            anchors: Mutex::new(Vec::new()),
            #[cfg(test)]
            recorded: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// The heights of the revisions kept as anchors.
    #[cfg(test)]
    pub(super) async fn kept(&self) -> Vec<u64> {
        let anchors = self.anchors.lock().await;
        anchors.iter().map(|anchor| anchor.height).collect()
    }

    /// How many anchors were recorded on this lineage, so a test can wait
    /// for a proof that ran off its own task to record.
    #[cfg(test)]
    pub(super) fn recorded(&self) -> u64 {
        self.recorded.load(std::sync::atomic::Ordering::SeqCst)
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
    /// ancestor. The block is checked under the home's committee schedule,
    /// which the proof client follows into its epoch, and the proof
    /// against the ancestry that block commits to, so neither answer is
    /// taken from the home. An error is a home that has not proven it yet.
    #[cfg(test)]
    pub(super) async fn proves(
        &self,
        proofs: &ProofClient,
        revision: Revision,
    ) -> Result<Option<Proven>, ProviderError> {
        self.proves_keeping(proofs, revision, || None).await
    }

    /// [`Self::proves`], keeping an anchor at or below the held height when
    /// a higher revision in the same term is recorded. The light client can
    /// still hold that lower header while an answer at the higher revision
    /// counts.
    ///
    /// `held_height` is asked while the anchors are locked, after the proof,
    /// so an overlapping read's older snapshot cannot drop an anchor a later
    /// read kept.
    pub(super) async fn proves_keeping<H>(
        &self,
        proofs: &ProofClient,
        revision: Revision,
        held_height: H,
    ) -> Result<Option<Proven>, ProviderError>
    where
        H: HeldHeight,
    {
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
        // The schedule follow's state is large; it lives on the heap so a
        // caller's stack does not carry it.
        let block = Box::pin(proofs.verify_finalized_block(&light))
            .await
            .map_err(|error| {
                unproven(
                    error.downcast_ref::<LightBlockError>(),
                    error.downcast_ref::<FollowError>(),
                    &error,
                )
            })?;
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
                    self.record(
                        Anchor {
                            height: revision.height,
                            id: block.id(),
                            root: revision.root,
                            proven,
                        },
                        &held_height,
                    )
                    .await;
                    return Ok(Some(proven));
                }
                Ok(proof) if height == 0 => {
                    // A proof that fails against the configured genesis is
                    // not evidence of another genesis until it verifies there.
                    let genesis = super::genesis::read(proofs).await?;
                    if BlockId(B256::from(genesis)) != self.genesis
                        && block.has_ancestor(0, &BlockId(B256::from(genesis)), &proof)
                    {
                        return Ok(None);
                    }
                    return Err(ProviderError::Query(
                        "the foreign ancestry proof does not verify against a proven genesis"
                            .into(),
                    ));
                }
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

    /// Keeps `anchor` as its term's highest, and the highest anchor at or
    /// below the held height when that is a different revision in the term.
    /// Drops terms past [`TERMS`].
    async fn record<H>(&self, anchor: Anchor, held_height: H)
    where
        H: HeldHeight,
    {
        let mut anchors = self.anchors.lock().await;
        #[cfg(test)]
        self.recorded
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let keep_height = held_height();
        if anchors.iter().any(|held| {
            held.height == anchor.height
                && held.root == anchor.root
                && held.proven.term == anchor.proven.term
        }) {
            return;
        }
        anchors.push(anchor);
        anchors.sort_by_key(|held| (held.proven.term, held.height));

        let mut retained = Vec::with_capacity(anchors.len().min(TERMS * 2));
        let mut start = 0;
        while start < anchors.len() {
            let term = anchors[start].proven.term;
            let end = anchors[start..]
                .iter()
                .position(|held| held.proven.term != term)
                .map_or(anchors.len(), |offset| start + offset);
            let group = &anchors[start..end];
            let highest = *group.last().expect("a nonempty term group");
            retained.push(highest);
            if let Some(kept) = keep_height.and_then(|height| {
                group
                    .iter()
                    .rev()
                    .find(|held| held.height <= height && held.height < highest.height)
            }) {
                retained.push(*kept);
            }
            start = end;
        }
        retained.sort_by_key(|held| (held.proven.term, held.height));
        let mut terms = retained
            .iter()
            .map(|held| held.proven.term)
            .collect::<Vec<_>>();
        terms.dedup();
        while terms.len() > TERMS {
            let oldest = retained[0].proven.term;
            retained.retain(|held| held.proven.term != oldest);
            terms.remove(0);
        }
        *anchors = retained;
    }
}

/// A block the home's committee schedule does not verify. One in an epoch
/// whose committee the home has not proven yet, or whose evidence could not
/// be read or did not verify, is retryably unavailable: the home's next
/// evidence may prove it. Any other failure is the block's own.
fn unproven(
    block: Option<&LightBlockError>,
    follow: Option<&FollowError>,
    error: &dyn std::fmt::Display,
) -> ProviderError {
    if let Some(LightBlockError::UntrustedFinalityEpoch(epoch)) = block {
        return ProviderError::Unavailable(format!(
            "the foreign home has not proven its committee of epoch {epoch}: the revision \
             is read again once the home serves that committee's evidence"
        ));
    }
    if let Some(follow) = follow {
        return ProviderError::Unavailable(format!(
            "the foreign home's committees are not proven: {follow}"
        ));
    }
    ProviderError::Query(format!("ancestry block: {error}"))
}

#[cfg(test)]
#[path = "lineage_tests.rs"]
mod tests;
