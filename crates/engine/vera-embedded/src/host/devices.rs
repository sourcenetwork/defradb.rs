//! Changing the account's devices while the hosted node runs.
//!
//! Each call is the embedded node's own `set_devices` (`docs/embedded-node.md`
//! in vera.rs, "Changing the devices of a running node"), made on the node
//! the host runs. Vera keeps the new list across a take-over and a follow,
//! and the slot records it, so the device a later switch heads to, and a
//! [`HostedNode::complete_switch`] after a failed one, start with it too.
//!
//! Modeled by proofs/tla/EmbeddedVeraDevices.tla.

use vera_node::{Device, EmbedError, Switching};

use super::{Bounded, HostDevice, HostError, HostedNode};

impl HostedNode {
    /// Replace the account's other devices ([`Switching::devices`]) on the
    /// running node, without restarting it: the keys the host admits before
    /// the deployment's device list holds them, and the addresses it reaches
    /// the account's devices at. The device list in state
    /// ([`devices`](Self::devices)) decides for every key it holds a record
    /// of: a listed device stays admitted whether or not it is named here,
    /// and a removed one stays out although it is.
    ///
    /// On the active device a newly named device is admitted at once, so a
    /// backup started against [`consensus_addr`](Self::consensus_addr)
    /// connects and catches up before the account key lists it; a device
    /// neither named nor listed is disconnected and refused from then on. A
    /// backup admits no device: it takes the addresses for the switches it
    /// is asked for. Nothing is stored: a later [`start`](Self::start) takes
    /// the devices its configuration names.
    ///
    /// A refused list changes nothing and fails with [`HostError::Devices`],
    /// the node running on: a device listed twice or this device itself, a
    /// list that drops the holder of the newest term this device knows of or
    /// the successor of a handover it announced, more devices than the
    /// deployment tracks, or any device on a node started without
    /// switching ([`HostDevice::Alone`], or an active device or a backup
    /// without it). Fails with
    /// [`HostError::NotRunning`] once the node is stopped, also during a stop,
    /// and with [`HostError::DevicesElapsed`] when Vera takes longer than
    /// the start deadline.
    pub async fn set_devices(&self, devices: Vec<Device>) -> crate::Result<()> {
        if self.stopping.is_set() {
            return Err(HostError::NotRunning.into());
        }
        let mut held = self.held.replace().await;
        let target = with_devices(&held.device, &devices);
        let node = held.node.as_mut().ok_or(HostError::NotRunning)?;
        let error = match self
            .unless_stopped(node.set_devices(Vec::new(), devices))
            .await
        {
            Bounded::Done(Ok(())) => {
                held.device = target;
                return Ok(());
            }
            Bounded::Done(Err(EmbedError::Devices(refusal))) => HostError::Devices(refusal),
            Bounded::Done(Err(source)) => HostError::Stopped(source),
            Bounded::Elapsed => HostError::DevicesElapsed(self.start_deadline),
            Bounded::Stopped => HostError::NotRunning,
            Bounded::Runtime(error) => HostError::Runtime(error),
        };
        Err(error.into())
    }
}

/// `device` with `devices` as the account's other devices. A device without
/// switching is returned as it is: Vera refuses it any device.
fn with_devices(device: &HostDevice, devices: &[Device]) -> HostDevice {
    let listed = |switching: &Switching| Switching {
        devices: devices.to_vec(),
        ..switching.clone()
    };
    match device {
        HostDevice::Alone => HostDevice::Alone,
        HostDevice::Active {
            deployment,
            switching,
        } => HostDevice::Active {
            deployment: deployment.clone(),
            switching: switching.as_ref().map(listed),
        },
        HostDevice::Backup {
            record,
            active,
            switching,
        } => HostDevice::Backup {
            record: record.clone(),
            active: *active,
            switching: switching.as_ref().map(listed),
        },
    }
}
