//! Changing the account's devices that this node's embedded Vera node
//! admits and switches between, while it runs.

use vera_embedded::Device;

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
}
