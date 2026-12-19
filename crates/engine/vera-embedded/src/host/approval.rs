//! A device's approval of a term change, for the host that collects a
//! majority of the account's devices.
//!
//! A majority of the devices the deployment's device list holds at the cut
//! approves a term change, each with its transport key: the host asks the
//! node how many ([`HostedNode::term_approvals_required`]), collects that
//! many approvals ([`HostedNode::approve_term`] on each device) and builds
//! the certificate with [`TermCertificate::by_devices`]. With one device
//! counting, the account key approves it instead
//! ([`TermCertificate::by_operators`]).
//! The rules are Vera's (`docs/active-term.md` in vera.rs, "Who signs").

use vera_domain::{DeviceApproval, TermChange};

#[cfg(doc)]
use vera_domain::TermCertificate;

use super::{HostError, HostedNode};

impl HostedNode {
    /// Restore the accepted route before exposing the provider.
    pub async fn restore_hybrid_rpc(
        &self,
        endpoint: vera_client::HybridRpcEndpoint,
    ) -> crate::Result<()> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .restore_hybrid_rpc(endpoint)
            .await
            .map_err(|error| HostError::refused(error).into())
    }

    /// Approve the certified cut with this device's enrolled hybrid keys.
    pub async fn approve_hybrid_term(
        &self,
        change: &TermChange,
        evidence: vera_client::HybridTermEvidence,
    ) -> crate::Result<vera_domain::HybridDeviceApproval> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .approve_hybrid_term(change, evidence)
            .await
            .map_err(|error| HostError::Approve(error).into())
    }

    /// Authenticate the active listener for a fresh device-channel challenge.
    pub async fn announce_hybrid_rpc(
        &self,
        challenge: alloy_primitives::B256,
    ) -> crate::Result<vera_domain::HybridRpcRoute> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .announce_hybrid_rpc(challenge)
            .await
            .map_err(|error| HostError::Approve(error).into())
    }

    /// Answer a peer’s authenticated request for the current RPC endpoint.
    pub async fn answer_hybrid_rpc(
        &self,
        request: vera_domain::HybridRpcRequest,
    ) -> crate::Result<vera_domain::HybridRpcRoute> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .answer_hybrid_rpc(request)
            .await
            .map_err(|error| HostError::Approve(error).into())
    }

    /// Serve the current certified holder and route to an enrolled device.
    pub async fn discover_hybrid_term(
        &self,
        query: vera_domain::HybridTermQuery,
    ) -> crate::Result<vera_node::HybridTermAuthorization> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .discover_hybrid_term(query)
            .await
            .map_err(|error| HostError::Approve(error).into())
    }

    /// This device's approval of `change`, signed with its transport key.
    ///
    /// The active device approves only the change of the handover it
    /// announced ([`hand_over`](Self::hand_over)); a backup approves a change
    /// whose holder the device list in its state holds and whose cut voids
    /// none of its blocks. A device approves one change per term: asked
    /// again for the same change it returns the same approval, and asked
    /// for another change of that term, or one of a lower term, it refuses
    /// with [`TermRefusal::Approved`](vera_node::TermRefusal::Approved), whose
    /// change is the one it approved. A refusal fails with
    /// [`HostError::Approve`], [`HostError::term_refusal`] says which, and
    /// the node runs on.
    pub async fn approve_term(&self, change: &TermChange) -> crate::Result<DeviceApproval> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .approve_term(change)
            .await
            .map_err(|error| HostError::Approve(error).into())
    }

    /// How many device approvals a certificate of `change` by devices needs:
    /// a majority of the devices that count at its cut, and never fewer than
    /// two ([`vera_domain::term_device_quorum`]). The count is the one this
    /// node verifies the certificate with, from the device list in its
    /// finalized state. With one device counting, devices certify nothing
    /// and the account key approves. A refusal fails with
    /// [`HostError::Approve`] and the node runs on.
    pub async fn term_approvals_required(&self, change: &TermChange) -> crate::Result<usize> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .term_approvals_required(change)
            .await
            .map_err(|error| HostError::Approve(error).into())
    }
}
