//! The account's device list, which the deployment's finalized state holds.
//!
//! The list names the devices whose approvals count for a term change, and
//! every node of the deployment admits, asks and follows by it
//! (`docs/consensus-membership.md` in vera.rs, "Device records"). Only the
//! deployment's operators, the account key, change it: the host asks for
//! the request ([`HostedNode::device_request`]), has the account key
//! approve its digest, and sends it ([`HostedNode::administer`]).

use alloy_sol_types::SolCall as _;
use serde_json::json;
use vera_client::{
    administration::DeviceTransportEnrollment,
    devices::{device_transport_key, DeviceTransportEvidence, DeviceTransportKey},
};
use vera_domain::{FinalityTrust, ModuleId, PublicKey, ViewCallResult};
use vera_jsonrpc::LocalRpc;
use vera_modules::vera::abi::IVera;
use vera_modules::vera::administration::{
    AdministrationState, AdministrativeCommand, AdministrativeRequest,
};
use vera_modules::vera::devices::DeviceSet;

use super::{HostError, HostedNode};
use crate::deadline::PROOF_READ;

/// A change of the account's device list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceChange {
    /// List the device with this transport key from the block that applies
    /// the change on: it approves term changes and may hold the active role.
    Add(PublicKey),
    /// Remove the listed device with this transport key: every node drops
    /// it, whatever its host names.
    Remove(PublicKey),
}

impl DeviceChange {
    /// The administrative command that makes the change. A transport key
    /// is an Ed25519 key, 32 bytes long.
    fn command(&self) -> Result<AdministrativeCommand, HostError> {
        let listed = |key: &PublicKey| {
            <[u8; 32]>::try_from(key.as_ref()).map_err(|_| {
                HostError::Administration(format!("device key {key} is not 32 bytes long"))
            })
        };
        Ok(match self {
            Self::Add(key) => AdministrativeCommand::AddDevice(listed(key)?),
            Self::Remove(key) => AdministrativeCommand::RemoveDevice(listed(key)?),
        })
    }
}

/// Values needed by a joining device to sign an enrollment attempt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeviceTransportEnrollmentContext {
    /// The deployment the device is joining.
    pub genesis_id: [u8; 32],
    /// The Ed25519 device's network identity.
    pub device: [u8; 32],
    /// Current device admission in finalized state.
    pub admission: u64,
    /// Next operator request sequence.
    pub sequence: u64,
}

impl HostedNode {
    /// Read the active admission and operator sequence for the joining device to sign.
    pub async fn device_transport_context(
        &self,
        device: [u8; 32],
    ) -> crate::Result<DeviceTransportEnrollmentContext> {
        let devices = self.devices().await?;
        let admission = devices
            .get(&device)
            .filter(|entry| entry.removed.is_none())
            .ok_or_else(|| HostError::Administration("device has no active admission".into()))?
            .admission;
        let rpc = self.rpc().await?;
        let sequence = self.administrative_sequence(&rpc).await?;
        Ok(DeviceTransportEnrollmentContext {
            genesis_id: self.genesis_id(),
            device,
            admission,
            sequence,
        })
    }

    /// Prepare the account operator's approval for a device-held transport key.
    pub async fn device_transport_request(
        &self,
        enrollment: &DeviceTransportEnrollment,
        expires_at: u64,
    ) -> crate::Result<AdministrativeRequest> {
        let challenge = self.device_transport_context(enrollment.device).await?;
        if enrollment.key.genesis_id != challenge.genesis_id
            || enrollment.key.admission != challenge.admission
        {
            return Err(HostError::Administration(
                "transport enrollment does not match the current device admission".into(),
            )
            .into());
        }
        enrollment
            .verify_possession(challenge.sequence)
            .map_err(|error| {
                HostError::Administration(format!(
                    "transport enrollment proof rejected for sequence {}: {error}",
                    challenge.sequence
                ))
            })?;
        Ok(AdministrativeRequest {
            genesis_id: challenge.genesis_id,
            sequence: challenge.sequence,
            expires_at,
            command: AdministrativeCommand::EnrollDeviceTransportKey(enrollment.encode()),
        })
    }

    /// Verify transport evidence against the home's authenticated committee history.
    pub async fn verify_device_transport(
        &self,
        context: &DeviceTransportEnrollmentContext,
        evidence: &DeviceTransportEvidence,
        minimum: u64,
    ) -> crate::Result<DeviceTransportKey> {
        self.checked_device_transport(context, evidence, minimum)
            .await?
            .ok_or_else(|| HostError::Trust("device has no certified transport key".into()).into())
    }

    async fn checked_device_transport(
        &self,
        context: &DeviceTransportEnrollmentContext,
        evidence: &DeviceTransportEvidence,
        minimum: u64,
    ) -> crate::Result<Option<DeviceTransportKey>> {
        if context.genesis_id != self.genesis_id() {
            return Err(HostError::Trust(
                "transport proof does not match the expected home".into(),
            )
            .into());
        }
        let binding = self
            .verified_device_transport(&context.device, evidence, minimum)
            .await?;
        if binding
            .as_ref()
            .is_some_and(|key| key.admission != context.admission)
        {
            return Err(HostError::Trust(
                "transport proof does not certify the expected admission".into(),
            )
            .into());
        }
        Ok(binding)
    }

    /// Whether an authenticated record at or above `minimum` enrolls this
    /// device's hybrid transport key. An unavailable proof is an error,
    /// never a statement of absence.
    pub async fn device_transport_enrolled_at_least(
        &self,
        device: &[u8; 32],
        minimum: u64,
    ) -> crate::Result<bool> {
        let evidence = self.read_device_transport_evidence(device, minimum).await?;
        Ok(self
            .verified_device_transport(device, &evidence, minimum)
            .await?
            .is_some())
    }

    async fn verified_device_transport(
        &self,
        device: &[u8; 32],
        evidence: &DeviceTransportEvidence,
        minimum: u64,
    ) -> crate::Result<Option<DeviceTransportKey>> {
        if evidence.height() < minimum {
            return Err(HostError::Trust(
                "transport proof does not match the expected height".into(),
            )
            .into());
        }
        let rpc = self.rpc().await?;
        let epoch_length = self.home_trust_root()?.epoch_length.get();
        let epoch = evidence.height() / epoch_length;
        match self
            .unless_stopped(self.refresh_finality_through(&rpc, epoch))
            .await
        {
            super::Bounded::Done(result) => result?,
            super::Bounded::Elapsed => {
                return Err(
                    HostError::Trust("transport proof committee catch-up timed out".into()).into(),
                )
            }
            super::Bounded::Stopped => return Err(HostError::NotRunning.into()),
            super::Bounded::Runtime(error) => return Err(HostError::Runtime(error).into()),
        }
        Ok(self
            .finality
            .with_schedule(|trust| evidence.verify(&self.genesis_id(), device, minimum, trust))?
            .map_err(|error| HostError::Trust(error.to_string()))?)
    }

    /// Whether the running host was configured with the device seed named by
    /// this certified binding. A backup can hold the seed before the holder's
    /// first hybrid term enables its hybrid handshake signer.
    pub fn has_device_transport(&self, binding: &DeviceTransportKey) -> bool {
        binding.genesis_id == self.genesis_id()
            && self
                .config
                .transport
                .device
                .as_ref()
                .is_some_and(|seed| seed.public_key() == binding.public_key)
    }

    /// Report the live handshake suites and connections of the local Vera node.
    pub async fn transport_status(&self) -> crate::Result<Option<vera_jsonrpc::TransportStatus>> {
        let rpc = self.rpc().await?;
        let status: vera_jsonrpc::NodeStatus = self.ask(&rpc, "vera_nodeStatus", vec![]).await?;
        Ok(status.transport)
    }

    pub(super) async fn accepted_holder(&self) -> crate::Result<Option<alloy_primitives::B256>> {
        Ok(self
            .accepted_term_change()
            .await?
            .map(|change| change.holder))
    }

    /// Attach the successor's and current holder's public transport proofs
    /// while the account certificate's cut is current.
    pub(super) async fn account_transport_authorization(
        &self,
        certificate: vera_domain::TermCertificate,
    ) -> crate::Result<vera_node::AccountTermAuthorization> {
        let change = &certificate.change;
        let rpc = self.rpc().await?;
        self.catch_up_for_administration(&rpc).await?;
        let predecessor = match self.accepted_holder().await? {
            Some(holder) => holder,
            None => alloy_primitives::B256::from(self.home_trust_root()?.creator),
        };
        let mut devices = vec![change.holder, predecessor];
        devices.sort_unstable();
        devices.dedup();
        let mut evidence: vera_client::HybridTermEvidence = self
            .ask(
                &rpc,
                "vera_getHybridTermEvidence",
                vec![json!(change.cut), json!(devices)],
            )
            .await?;
        // A predecessor without an enrolled key has no transport proof to carry.
        evidence.credentials.retain(|proof| proof.value.is_some());
        let genesis = alloy_primitives::B256::from(self.genesis_id());
        self.finality
            .with_schedule(|trust| {
                evidence.verify_account_holder_transport(change, &genesis, trust)
            })?
            .map_err(|error| HostError::Trust(error.to_string()))?;
        Ok(vera_node::AccountTermAuthorization {
            certificate,
            evidence,
        })
    }

    /// Export a finalized binding suitable for the backup's proof cache.
    pub async fn device_transport_evidence(
        &self,
        device: &[u8; 32],
        minimum: u64,
        trust: &impl FinalityTrust,
    ) -> crate::Result<DeviceTransportEvidence> {
        let response = self.read_device_transport_evidence(device, minimum).await?;
        if response
            .verify(&self.genesis_id(), device, minimum, trust)
            .map_err(|error| HostError::Administration(error.to_string()))?
            .is_none()
        {
            return Err(
                HostError::Administration("device has no certified transport key".into()).into(),
            );
        }
        Ok(response)
    }

    /// Export a binding checked under the home's own committee schedule.
    pub async fn certified_device_transport_evidence(
        &self,
        context: &DeviceTransportEnrollmentContext,
        minimum: u64,
    ) -> crate::Result<DeviceTransportEvidence> {
        let evidence = self
            .read_device_transport_evidence(&context.device, minimum)
            .await?;
        self.verify_device_transport(context, &evidence, minimum)
            .await?;
        Ok(evidence)
    }

    /// Read the certified binding, distinguishing proved absence from read failures.
    pub async fn current_device_transport_evidence(
        &self,
        context: &DeviceTransportEnrollmentContext,
    ) -> crate::Result<Option<(DeviceTransportEvidence, DeviceTransportKey)>> {
        let evidence = self
            .read_device_transport_evidence(&context.device, 0)
            .await?;
        Ok(self
            .checked_device_transport(context, &evidence, 0)
            .await?
            .map(|binding| (evidence, binding)))
    }

    async fn read_device_transport_evidence(
        &self,
        device: &[u8; 32],
        minimum: u64,
    ) -> crate::Result<DeviceTransportEvidence> {
        let rpc = self.rpc().await?;
        let response: DeviceTransportEvidence = self
            .ask(
                &rpc,
                "vera_getCurrentRecordProof",
                vec![
                    json!(ModuleId::Vera),
                    json!(alloy_primitives::Bytes::from(device_transport_key(device))),
                    json!(minimum),
                ],
            )
            .await?;
        Ok(response)
    }

    /// The device list in the node's finalized state, removed devices
    /// included ([`DeviceSet::entries`]). Fails with
    /// [`HostError::DeviceList`] while the node has not read it, as after a
    /// read that failed; the node reads it again after its next block.
    pub async fn devices(&self) -> crate::Result<DeviceSet> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .devices()
            .map_err(|error| HostError::DeviceList(error).into())
    }

    /// The administrative request that makes `change`, for the account key
    /// to approve: it signs [`AdministrativeRequest::signing_digest`], and
    /// the host sends the request with that approval through
    /// [`administer`](Self::administer). The request names the deployment's
    /// genesis block ([`genesis_id`](Self::genesis_id)), and the administrative sequence the
    /// node's state expects next; it is valid until `expires_at`, in Unix
    /// seconds. Another administrative request applied first takes that
    /// sequence, and this one is then refused: ask for it again.
    pub async fn device_request(
        &self,
        change: DeviceChange,
        expires_at: u64,
    ) -> crate::Result<AdministrativeRequest> {
        self.administrative_request(change.command()?, expires_at)
            .await
    }

    /// The method table of the node in the slot, which outlives the slot's
    /// lock: a switch is not held up by a read that waits for the node.
    pub(super) async fn rpc(&self) -> Result<LocalRpc, HostError> {
        let slot = self.held.read().await;
        Ok(slot
            .node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .rpc()
            .clone())
    }

    /// The administrative sequence the node's state expects next.
    pub(super) async fn administrative_sequence(&self, rpc: &LocalRpc) -> Result<u64, HostError> {
        let calldata = IVera::getAdministrationCall {}.abi_encode();
        let answer: ViewCallResult = self
            .ask(
                rpc,
                "vera_call",
                vec![
                    json!(vera_client::VERA_ADDRESS),
                    json!(format!("0x{}", hex::encode(calldata))),
                ],
            )
            .await?;
        if let Some(refusal) = answer.refusal {
            return Err(HostError::Administration(format!(
                "the administration state was not read: {refusal}"
            )));
        }
        let bytes = IVera::getAdministrationCall::abi_decode_returns(&answer.output)
            .map_err(|error| HostError::Administration(error.to_string()))?;
        let state: Option<AdministrationState> = serde_json::from_slice(&bytes)
            .map_err(|error| HostError::Administration(error.to_string()))?;
        state.map(|state| state.sequence).ok_or_else(|| {
            HostError::Administration("the deployment has no operator policy".into())
        })
    }

    /// `method`'s answer from `rpc`, within a light client read's deadline.
    pub(super) async fn ask<R>(
        &self,
        rpc: &LocalRpc,
        method: &str,
        params: Vec<serde_json::Value>,
    ) -> Result<R, HostError>
    where
        R: serde::de::DeserializeOwned,
    {
        match self
            .edge
            .timeout(PROOF_READ, rpc.request(method, params))
            .await
        {
            Ok(answer) => {
                answer.map_err(|error| HostError::Administration(format!("{method}: {error}")))
            }
            Err(edge::EdgeError::Deadline(deadline)) => Err(HostError::Administration(format!(
                "{method}: no answer within {deadline:?}"
            ))),
            Err(error) => Err(HostError::Runtime(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use vera_node::DeviceKey;

    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
    fn a_device_change_names_the_transport_key_it_changes() {
        let key = DeviceKey::generate().unwrap().public_key();
        let listed = <[u8; 32]>::try_from(key.as_ref()).unwrap();
        assert_eq!(
            DeviceChange::Add(key.clone()).command().unwrap(),
            AdministrativeCommand::AddDevice(listed)
        );
        assert_eq!(
            DeviceChange::Remove(key).command().unwrap(),
            AdministrativeCommand::RemoveDevice(listed)
        );
    }
}
