//! The holder check on revisions the provider verifies itself.
//!
//! A home finalizes with one signature by any device key its epoch's
//! committee lists, so a block of a term verifies under the committee
//! whichever listed device signed it. The light client's header chain
//! refuses a revision of the term it holds a certificate of unless that
//! term's holder signed it. [`HolderTrust`] applies the same rule, the one
//! `VeraClient::verify_signed_revision` applies, to the receipts and records
//! the provider verifies outside the header chain: a device that does not
//! hold the term cannot confirm a submission or show a record.

use std::sync::Arc;

use acp_light_client::{AcpLightClient, ProofClient};
use vera_client::VeraClient;
use vera_domain::{Block, FinalityTrust, HomeSigner, LightBlock, LightBlockError, TermChange};

/// The light client's finality, with a home's revisions of the newest
/// certified term refused unless that term's holder signed them.
#[derive(Clone)]
pub(crate) struct HolderTrust {
    light_client: Arc<AcpLightClient>,
    live: Option<Live>,
}

/// A schedule that follows committee rotations names the device that
/// signed a home's revision. The light client's proof client verifies under
/// the same schedule and does not name it.
#[derive(Clone)]
struct Live {
    finality: Arc<dyn FinalityTrust + Send + Sync>,
    /// The client the schedule reads committee evidence through, when the
    /// provider was given it: it holds the certified term as well, so its
    /// certified reads refuse the same revisions.
    archive: Option<Arc<VeraClient>>,
}

/// A revision [`HolderTrust::verified`] does not accept.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RevisionError {
    /// The proof client could not establish the revision's finality.
    #[error("{0}")]
    Proof(String),
    /// The revision is final, and the holder check refuses it.
    #[error(transparent)]
    Holder(#[from] LightBlockError),
}

impl HolderTrust {
    /// Under a consensus key: no revision names a signer, and the light
    /// client's verification stands as it is.
    pub(crate) fn unsigned(light_client: Arc<AcpLightClient>) -> Self {
        Self {
            light_client,
            live: None,
        }
    }

    /// Under a schedule the light client follows, persisted
    /// (`Mldsa65LiveFinality`) or in memory (`FollowedSchedule`): either
    /// names a home's signer.
    pub(crate) fn live(
        light_client: Arc<AcpLightClient>,
        finality: Arc<dyn FinalityTrust + Send + Sync>,
        archive: Option<Arc<VeraClient>>,
    ) -> Self {
        Self {
            light_client,
            live: Some(Live { finality, archive }),
        }
    }

    /// Verifies `light` as the proof client does, following the schedule
    /// into an epoch it does not trust yet, and then against the holder.
    pub(crate) async fn verified(&self, light: &LightBlock) -> Result<Block, RevisionError> {
        let block = edge::compat(self.proofs().verify_finalized_block(light))
            .await
            .map_err(|error| RevisionError::Proof(error.to_string()))?;
        if self.live.is_none() {
            return Ok(block);
        }
        Ok(self.finalized_block(light)?)
    }

    /// The light client's proof client, which this trust verifies with.
    pub(crate) fn proofs(&self) -> &ProofClient {
        self.light_client.proof_client()
    }

    fn held(&self) -> Option<TermChange> {
        self.light_client.header_chain().certified_term_change()
    }
}

impl FinalityTrust for HolderTrust {
    fn finalized_block(&self, light: &LightBlock) -> Result<Block, LightBlockError> {
        self.finalized_block_signed(light).map(|(block, _)| block)
    }

    fn finalized_block_signed(
        &self,
        light: &LightBlock,
    ) -> Result<(Block, Option<HomeSigner>), LightBlockError> {
        let Some(live) = &self.live else {
            return self
                .proofs()
                .finalized_block(light)
                .map(|block| (block, None));
        };
        let held = self.held();
        if let (Some(change), Some(archive)) = (held, &live.archive) {
            archive.hold_term(change);
        }
        let (block, signer) = live.finality.finalized_block_signed(light)?;
        if let (Some(change), Some(signer)) = (&held, &signer) {
            check_holder(change, signer)?;
        }
        Ok((block, signer))
    }
}

/// Refuses `signer` when it signed a block of `change`'s term and is not
/// that term's holder. A block of another term is accepted from any listed
/// device: the certificate held says nothing of who held that term.
fn check_holder(change: &TermChange, signer: &HomeSigner) -> Result<(), LightBlockError> {
    if change.term != signer.term || change.holder.as_slice() == signer.device.as_ref() {
        Ok(())
    } else {
        Err(LightBlockError::NotTermHolder { term: signer.term })
    }
}

#[cfg(test)]
#[path = "holder_tests.rs"]
mod tests;
