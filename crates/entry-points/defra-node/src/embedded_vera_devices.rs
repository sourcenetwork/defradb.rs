//! Changing the account's devices that this node's embedded Vera node
//! admits and switches between, while it runs.

use vera_embedded::Device;

use crate::{Node, Result};

impl Node {
    /// Replace the account's other devices on the running Vera node
    /// ([`vera_embedded::HostedNode::set_devices`]). On the active device a
    /// newly listed device is admitted at once, so a backup started against
    /// [`Node::embedded_vera_consensus_addr`] catches up without a restart,
    /// and one no longer listed is disconnected and refused. The list holds
    /// across the device's switches until the node stops; the next build
    /// takes the devices its configuration names.
    ///
    /// A refused list changes nothing and fails with
    /// [`vera_embedded::HostError::Devices`], whose
    /// [`vera_embedded::DeviceRefusal`] says why.
    pub async fn set_embedded_vera_devices(&self, devices: Vec<Device>) -> Result<()> {
        Ok(self.hosted_vera()?.set_devices(devices).await?)
    }
}
