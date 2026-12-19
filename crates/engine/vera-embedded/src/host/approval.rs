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

use alloy_primitives::B256;
use serde_json::json;
use vera_client::devices::DeviceTransportKey;
use vera_client::{HybridTermEvidence, HybridTermProofError};
use vera_domain::{
    DeviceApproval, HybridDeviceApproval, HybridTermCertificate, HybridTermDevice, TermChange,
    TermError, MAX_HYBRID_APPROVALS,
};
use vera_node::HybridTermAuthorization;

#[cfg(doc)]
use vera_domain::TermCertificate;

use super::{HostError, HostedNode};

impl HostedNode {
    /// Fetch the credentials of `signers` and the nominated holder from the
    /// exact finalized cut. Verify all records and the complete device list
    /// using the home's authenticated committee schedule.
    pub async fn hybrid_term_evidence(
        &self,
        change: &TermChange,
        signers: &[[u8; 32]],
    ) -> crate::Result<HybridTermEvidence> {
        Ok(self.hybrid_term_credentials(change, signers).await?.0)
    }

    /// Verify an individual hybrid approval before counting it toward a quorum.
    pub async fn verify_hybrid_approval(
        &self,
        change: &TermChange,
        approval: &HybridDeviceApproval,
    ) -> crate::Result<()> {
        let (_, credentials) = self
            .hybrid_term_credentials(change, &[approval.device.0])
            .await?;
        let (_, binding) = credentials
            .iter()
            .find(|(device, _)| *device == approval.device)
            .ok_or_else(|| HostError::Trust("term approval has no certified credential".into()))?;
        if !approval.verifies(
            change,
            HybridTermDevice {
                admission: binding.admission,
                public_key: &binding.public_key,
            },
        ) {
            return Err(
                HostError::Trust("hybrid term approval does not verify at the cut".into()).into(),
            );
        }
        Ok(())
    }

    /// Assemble and verify a quorum certificate with exactly the holder's
    /// and signers' credentials. A new holder signs its route after takeover.
    pub async fn certify_hybrid_term(
        &self,
        mut certificate: HybridTermCertificate,
    ) -> crate::Result<HybridTermAuthorization> {
        if certificate.devices.len() > MAX_HYBRID_APPROVALS {
            return Err(HostError::Trust(TermError::TooLarge.to_string()).into());
        }
        certificate
            .devices
            .sort_unstable_by_key(|approval| approval.device);
        let signers: Vec<_> = certificate
            .devices
            .iter()
            .map(|approval| approval.device.0)
            .collect();
        let evidence = self
            .hybrid_term_evidence(&certificate.change, &signers)
            .await?;
        let genesis = B256::from(self.genesis_id());
        self.finality
            .with_schedule(|trust| evidence.verify(&certificate, &genesis, trust))?
            .map_err(|error| HostError::Trust(error.to_string()))?;
        Ok(HybridTermAuthorization {
            certificate,
            evidence,
            rpc: None,
        })
    }

    async fn hybrid_term_credentials(
        &self,
        change: &TermChange,
        signers: &[[u8; 32]],
    ) -> crate::Result<(HybridTermEvidence, Vec<(B256, DeviceTransportKey)>)> {
        let genesis = B256::from(self.genesis_id());
        if change.genesis_id != genesis || signers.len() > MAX_HYBRID_APPROVALS {
            return Err(HostError::Trust(
                "term evidence request names another home or too many signers".into(),
            )
            .into());
        }
        let mut devices: Vec<_> = signers.iter().copied().map(B256::from).collect();
        devices.push(change.holder);
        devices.sort_unstable();
        devices.dedup();
        let rpc = self.rpc().await?;
        let evidence: HybridTermEvidence = self
            .ask(
                &rpc,
                "vera_getHybridTermEvidence",
                vec![json!(change.cut), json!(devices)],
            )
            .await?;
        let epoch = change.cut.height / self.home_trust_root()?.epoch_length.get();
        match self
            .unless_stopped(self.refresh_finality_through(&rpc, epoch))
            .await
        {
            super::Bounded::Done(result) => result?,
            super::Bounded::Elapsed => {
                return Err(
                    HostError::Trust("term evidence committee catch-up timed out".into()).into(),
                )
            }
            super::Bounded::Stopped => return Err(HostError::NotRunning.into()),
            super::Bounded::Runtime(error) => return Err(HostError::Runtime(error).into()),
        }
        let credentials = self
            .finality
            .with_schedule(|trust| {
                let credentials = evidence.verify_credentials(change, &genesis, &devices, trust)?;
                let listed = evidence.listed(change, &genesis, trust)?;
                for (device, binding) in devices.iter().zip(&credentials) {
                    if !listed.counts(&device.0, change.cut.height, change.term, 0)
                        || listed
                            .get(&device.0)
                            .is_none_or(|entry| entry.admission != binding.admission)
                    {
                        return Err(if *device == change.holder {
                            TermError::Holder(*device)
                        } else {
                            TermError::Device(*device)
                        }
                        .into());
                    }
                }
                Ok::<_, HybridTermProofError>(credentials)
            })?
            .map_err(|error| HostError::Trust(error.to_string()))?;
        Ok((evidence, devices.into_iter().zip(credentials).collect()))
    }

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
    /// change is the one it approved. A device whose certified transport key
    /// is enrolled refuses classical approval and uses `approve_hybrid_term`.
    /// Classical approval requires verified absence of a transport binding at
    /// or after the cut. An unavailable proof cannot establish that absence.
    /// A refusal fails with [`HostError::Approve`], [`HostError::term_refusal`] says which, and
    /// the node runs on.
    pub async fn approve_term(&self, change: &TermChange) -> crate::Result<DeviceApproval> {
        let device = self.identity().await?;
        let device: [u8; 32] = device
            .as_ref()
            .try_into()
            .map_err(|_| HostError::Trust("device key is not 32 bytes".into()))?;
        if self
            .device_transport_enrolled_at_least(&device, change.cut.height)
            .await?
        {
            return Err(HostError::Approve(vera_node::EmbedError::Term(
                vera_node::TermRefusal::Policy(
                    "the device's certified transport key requires hybrid term approval".into(),
                ),
            ))
            .into());
        }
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
