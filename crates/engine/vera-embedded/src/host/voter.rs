//! This device's own voter key, and the finality a client of the home trusts.
//!
//! Every device of a home votes under an ML-DSA-65 key it generated in its
//! own directory (`docs/embedded-node.md` in vera.rs, "Device keys"); no key
//! moves between devices. The host only carries the public enrollment to the
//! account key, which approves it as an administrative request.

use commonware_codec::Encode as _;
use vera::vera_rs::HomeTrust;
use vera_domain::Mldsa65TransitionTrust;
use vera_modules::vera::devices::{DeviceVoterEnrollment, DeviceVoterKey};

use super::{HostError, HostedNode};

impl HostedNode {
    /// The next operator sequence and voter enrollment from one finalized
    /// snapshot. A removal conditional on non-enrollment must use this sequence.
    pub async fn device_voter_status(&self, device: &[u8; 32]) -> crate::Result<(u64, bool)> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .device_voter_status(device)
            .map_err(|error| HostError::DeviceList(error).into())
    }

    /// The finalized voter enrollment for the current device admission.
    /// A newly enrolled key can still be waiting for its activation epoch.
    pub async fn device_voter(&self, device: &[u8; 32]) -> crate::Result<Option<DeviceVoterKey>> {
        let slot = self.held.read().await;
        slot.node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .device_voter(device)
            .map_err(|error| HostError::DeviceList(error).into())
    }

    /// This device's voter key enrollment, for the account key to approve
    /// with `AdministrativeCommand::EnrollDeviceVoterKey(enrollment.encode())`
    /// at `operator_sequence`.
    ///
    /// The node creates its voter key in its directory if it has none and
    /// signs a proof of possession bound to the deployment, the sequence and
    /// the device's admission, so the account key lists the device with
    /// `AddDevice` first. The key counts from the epoch after the one that
    /// executes the enrollment: before then a term naming this device is
    /// refused with [`TermRefusal::NotListed`](vera_node::TermRefusal::NotListed).
    /// A refusal fails with [`HostError::Enrollment`] and the node runs on.
    pub async fn voter_enrollment(
        &self,
        operator_sequence: u64,
    ) -> crate::Result<DeviceVoterEnrollment> {
        let slot = self.held.read().await;
        Ok(slot
            .node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .voter_enrollment(operator_sequence)
            .await
            .map_err(HostError::Enrollment)?)
    }

    /// The deployment's genesis record, which a new device starts from as a
    /// backup ([`HostDevice::Backup`](super::HostDevice::Backup)).
    pub fn record(&self) -> &[u8] {
        &self.record
    }

    /// What a client of this home trusts: the anchor of its committee
    /// schedule and its committee of epoch 0, derived from the genesis record
    /// and the genesis block identifier alone, so no device vouches for it.
    /// A DefraDB node that verifies against this home over the network is
    /// configured with it.
    pub fn home_trust_root(&self) -> crate::Result<HomeTrust> {
        Ok(root(&self.record, self.genesis_id)?)
    }

    /// The schedule [`home_trust_root`](Self::home_trust_root) starts, which
    /// `VeraRsProvider::with_transition` verifies the home's finality under,
    /// admitting each later committee from the node's committee evidence
    /// only when its predecessor certified it.
    pub fn home_trust(&self) -> crate::Result<Mldsa65TransitionTrust> {
        let terms = self
            .finality
            .with_schedule(|schedule| schedule.home_terms().clone())?;
        Ok(trust(&self.record, self.genesis_id)?.with_home_terms(terms))
    }
}

/// The schedule a client trusts of the home whose genesis record is `record`
/// and whose genesis block is `genesis_id`, as [`HostedNode::home_trust`]
/// gives it for a hosted node: for a client of an `EmbeddedNode`
/// (`EmbeddedNode::record`, `EmbeddedNode::genesis_id`).
///
/// # Errors
/// The record does not describe a home, or its committee does not verify.
pub fn home_trust(record: &[u8], genesis_id: [u8; 32]) -> crate::Result<Mldsa65TransitionTrust> {
    Ok(trust(record, genesis_id)?)
}

pub(super) fn trust(
    record: &[u8],
    genesis_id: [u8; 32],
) -> Result<Mldsa65TransitionTrust, HostError> {
    root(record, genesis_id)?
        .schedule()
        .map_err(|error| HostError::Trust(error.to_string()))
}

fn root(record: &[u8], genesis_id: [u8; 32]) -> Result<HomeTrust, HostError> {
    let failed = |error: &dyn std::fmt::Display| HostError::Trust(error.to_string());
    let root = vera_node::home_trust_root(record, genesis_id.into())
        .map_err(|error| failed(&error))?
        .ok_or_else(|| failed(&"the deployment is not a home"))?;
    Ok(HomeTrust {
        genesis: root.anchor.genesis.0 .0,
        epoch_length: root.anchor.epoch_length,
        historical_key: root.anchor.historical_key.encode().to_vec(),
        activation_commitment: root.anchor.activation_commitment.0,
        committee: root.committee,
        creator: root
            .creator
            .as_ref()
            .try_into()
            .map_err(|error| failed(&error))?,
    })
}
