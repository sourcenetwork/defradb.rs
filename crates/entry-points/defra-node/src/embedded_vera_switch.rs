//! Switching this node's embedded Vera device from the node, which then
//! sends what it owes the document ACP provider by itself.
//!
//! A backup takes no submission, so a document created on it owes its
//! registration and a relationship change staged on it waits, and so does a
//! submission in flight when a switch stopped the Vera node. Once the device
//! is the active one, these calls send all of it, so a host that switches
//! devices through them makes no further call.

use vera_embedded::{SoloKeys, TermCertificate};

use crate::{Node, Result};

impl Node {
    /// Take the deployment over with `keys` in the term `certificate`
    /// starts ([`vera_embedded::HostedNode::take_over`]), then send every
    /// registration and relationship change the node owes, whoever's they
    /// are, each with the authority recorded with it. What the provider
    /// does not take stays owed, as [`Node::owed_acp`] reports. A failure to
    /// send it is logged rather than reported as a failed take-over.
    ///
    /// A switch that failed with the Vera node stopped is completed by
    /// [`Node::complete_embedded_vera_switch`].
    pub async fn take_over_embedded_vera(
        &self,
        keys: SoloKeys,
        certificate: TermCertificate,
    ) -> Result<()> {
        self.hosted_vera()?.take_over(keys, certificate).await?;
        self.send_owed_after_takeover().await;
        Ok(())
    }

    /// Promote this device under a verified hybrid term and send pending ACP work.
    pub async fn take_over_hybrid_embedded_vera(
        &self,
        keys: SoloKeys,
        authorization: vera_embedded::HybridTermAuthorization,
    ) -> Result<()> {
        self.hosted_vera()?
            .take_over_hybrid(keys, authorization)
            .await?;
        self.send_owed_after_takeover().await;
        Ok(())
    }

    /// Arm planned local retirement using an authenticated successor publication.
    pub async fn arm_embedded_vera_retirement(
        &self,
        destination: &vera_embedded::PublicKey,
        successor_epoch: u64,
        publication_evidence: Vec<u8>,
    ) -> Result<()> {
        Ok(self
            .hosted_vera()?
            .arm_planned_voter_retirement(destination, successor_epoch, publication_evidence)
            .await?)
    }

    /// Arm an embedded Vera retirement using both certified successor publications.
    pub async fn arm_embedded_vera_retirement_with_transport(
        &self,
        destination: &vera_embedded::PublicKey,
        successor_epoch: u64,
        publication_evidence: Vec<u8>,
        transport_evidence: Vec<u8>,
    ) -> Result<()> {
        Ok(self
            .hosted_vera()?
            .arm_planned_voter_retirement_with_transport(
                destination,
                successor_epoch,
                publication_evidence,
                Some(transport_evidence),
            )
            .await?)
    }

    /// Restore the exact public transport proof for a planned live backup takeover.
    pub async fn install_embedded_vera_takeover_transport_proof(
        &self,
        evidence: Vec<u8>,
    ) -> Result<()> {
        Ok(self
            .hosted_vera()?
            .install_transport_proof_for_takeover(evidence)
            .await?)
    }

    /// Promote at a certified successor boundary using the staged local finality key,
    /// then submit pending ACP work.
    pub async fn take_over_planned_hybrid_embedded_vera(
        &self,
        keys: SoloKeys,
        authorization: vera_embedded::HybridTermAuthorization,
    ) -> Result<()> {
        self.hosted_vera()?
            .take_over_hybrid_planned(keys, authorization)
            .await?;
        self.send_owed_after_takeover().await;
        Ok(())
    }

    async fn send_owed_after_takeover(&self) {
        if let Err(error) = self.core().send_all_owed_acp().await {
            tracing::warn!(%error, "the Vera take-over completed; owed ACP work remains");
        }
    }

    /// Follow the hybrid term holder and rebind this node’s Vera provider.
    pub async fn follow_hybrid_embedded_vera(
        &self,
        authorization: vera_embedded::HybridTermAuthorization,
    ) -> Result<Vec<vera_embedded::DiscardedSubmission>> {
        Ok(self.hosted_vera()?.follow_hybrid(authorization).await?)
    }

    /// Start the Vera node again in the role the last switch was heading to
    /// ([`vera_embedded::HostedNode::complete_switch`]), and send what the
    /// node owes once it is the active device. A failure to send it is logged
    /// rather than reported as a failed switch.
    pub async fn complete_embedded_vera_switch(&self) -> Result<()> {
        let hosted = self.hosted_vera()?;
        hosted.complete_switch().await?;
        if hosted.is_active().await {
            if let Err(error) = self.core().send_all_owed_acp().await {
                tracing::warn!(%error, "the Vera switch completed; owed ACP work remains");
            }
        }
        Ok(())
    }

    /// Complete a locally accepted follow without starting an active role.
    pub async fn complete_embedded_vera_follow(&self) -> Result<()> {
        Ok(self.hosted_vera()?.complete_follow().await?)
    }

    pub(crate) fn hosted_vera(&self) -> Result<&vera_embedded::HostedNode> {
        self.embedded_vera()
            .ok_or_else(|| vera_embedded::Error::from(vera_embedded::HostError::NotRunning).into())
    }
}
