//! Switching this node's embedded Vera device from the node, which then
//! sends what it owes the document ACP provider by itself.
//!
//! A backup takes no submission, so a document created on it owes its
//! registration and a relationship change staged on it waits, and so does a
//! submission in flight when a switch stopped the Vera node. Once the device
//! is the active one, these calls send all of it, so a host that switches
//! devices through them makes no further call.

use vera_embedded::{DiscardedSubmission, TermAuthorization};

use crate::{Node, Result};

impl Node {
    /// Take the deployment over in the term `authorization` starts, a term
    /// certificate the account key approved or a hybrid authorization a
    /// majority of the listed devices approved
    /// ([`vera_embedded::HostedNode::take_over`]); the device validates
    /// under its own voter key, and no key moves. Then send every
    /// registration and relationship change the node owes, whoever's they
    /// are, each with the authority recorded with it. What the provider
    /// does not take stays owed, as [`Node::owed_acp`] reports. A failure to
    /// send it is logged rather than reported as a failed take-over.
    ///
    /// A device whose voter key the committee of the epoch after the cut
    /// does not list is refused with
    /// [`vera_embedded::TermRefusal::NotListed`]. A switch that failed with
    /// the Vera node stopped is completed by
    /// [`Node::complete_embedded_vera_switch`].
    pub async fn take_over_embedded_vera(
        &self,
        authorization: impl Into<TermAuthorization>,
    ) -> Result<()> {
        self.hosted_vera()?.take_over(authorization).await?;
        self.send_owed_after_takeover().await;
        Ok(())
    }

    /// Follow the device that holds the term `authorization` starts
    /// ([`vera_embedded::HostedNode::follow`]), and return the submissions
    /// the term voided on this device.
    pub async fn follow_embedded_vera(
        &self,
        authorization: impl Into<TermAuthorization>,
    ) -> Result<Vec<DiscardedSubmission>> {
        Ok(self.hosted_vera()?.follow(authorization).await?)
    }

    async fn send_owed_after_takeover(&self) {
        if let Err(error) = self.core().send_all_owed_acp().await {
            self.ops().document_acp.schedule_owed_retry(true);
            tracing::warn!(%error, "the Vera take-over completed; owed ACP work remains");
        }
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
                self.ops().document_acp.schedule_owed_retry(true);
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
