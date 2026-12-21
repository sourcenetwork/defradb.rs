//! Changing the account's devices that this node's embedded Vera node
//! admits and switches between, while it runs.

use vera_embedded::{AdministrativeRequest, Device, DeviceVoterEnrollment};

use crate::{Node, Result};

impl Node {
    /// Replace the account's other devices on the running Vera node
    /// ([`vera_embedded::HostedNode::set_devices`]): the keys the host admits
    /// before the deployment's device list holds them, and their addresses.
    /// On the active device a newly named device is admitted at once, so a
    /// backup started against [`Node::embedded_vera_consensus_addr`] catches
    /// up without a restart, and one neither named nor in the deployment's
    /// device list is disconnected and refused. The list holds
    /// across the device's switches until the node stops; the next build
    /// takes the devices its configuration names.
    ///
    /// A refused list changes nothing. [`crate::Error::EmbeddedVera`]
    /// wraps [`vera_embedded::HostError::Devices`], whose
    /// [`vera_embedded::DeviceRefusal`] says why.
    pub async fn set_embedded_vera_devices(&self, devices: Vec<Device>) -> Result<()> {
        self.hosted_vera()?.set_devices(devices).await?;
        Ok(())
    }

    /// This device's voter key enrollment at the account key's
    /// administrative sequence `operator_sequence`
    /// ([`vera_embedded::HostedNode::voter_enrollment`]): the node creates
    /// its voter key in its own directory, and the account key approves
    /// `EnrollDeviceVoterKey` with it once it listed the device. The key
    /// counts from the next epoch.
    pub async fn embedded_vera_voter_enrollment(
        &self,
        operator_sequence: u64,
    ) -> Result<DeviceVoterEnrollment> {
        Ok(self
            .hosted_vera()?
            .voter_enrollment(operator_sequence)
            .await?)
    }

    /// The administrative request that enrolls this device's voter key, at
    /// the sequence its Vera node's state expects next and expiring at
    /// `expires_at` ([`vera_embedded::HostedNode::voter_enrollment_request`]),
    /// for the account key to approve and the active device to apply.
    pub async fn embedded_vera_voter_enrollment_request(
        &self,
        expires_at: u64,
    ) -> Result<AdministrativeRequest> {
        Ok(self
            .hosted_vera()?
            .voter_enrollment_request(expires_at)
            .await?)
    }
}
