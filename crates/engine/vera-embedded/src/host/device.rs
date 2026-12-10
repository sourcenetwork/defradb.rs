//! The part a hosted node takes in its account's deployment, and the node
//! settings that part gives.

use std::net::SocketAddr;

use vera_node::{EmbeddedConfig, Switching};

use super::{active, genesis, HostConfig, HostError};

/// Which device of the account a hosted node is. No device holds another
/// device's key material: each validates under its own transport key and
/// the ML-DSA-65 voter key it generated in its own directory.
#[derive(Clone, Debug, Default)]
pub enum HostDevice {
    /// The deployment's only device. The node creates the deployment from
    /// [`HostConfig::deployment`] on first start under the transport key it
    /// keeps in its directory. It cannot switch.
    #[default]
    Alone,
    /// The device that validates the deployment.
    Active {
        /// The deployment's genesis record, for a device that took the
        /// deployment over ([`HostedNode::record`](super::HostedNode::record)
        /// on any device). `None` for the device that creates it from
        /// [`HostConfig::deployment`], the holder of term 0, whose
        /// [`Switching::device_key`] the deployment's devices list.
        record: Option<Vec<u8>>,
        /// This device's transport key and the account's other devices, so
        /// the active role can move between them and the host can admit a
        /// device later ([`HostedNode::set_devices`](super::HostedNode::set_devices)).
        ///
        /// A device of a deployment the account shares between devices
        /// passes `Some`, even with no other device listed yet: the node
        /// starts with switching, stays active until a device is listed and
        /// a switch moves the role, and takes devices while it runs. Vera
        /// sizes the peer channels of such a node for the devices it may
        /// admit, whether or not any is listed.
        ///
        /// `None` keeps the transport key in the directory: the device never
        /// switches and runs as a node with no peers. It refuses devices at
        /// runtime ([`HostError::Devices`](super::HostError::Devices)), and a
        /// start with `Some` is needed to take any.
        switching: Option<Switching>,
    },
    /// A backup of the device that validates the deployment. It holds the
    /// deployment's genesis record, follows the active device it reaches at
    /// `active`, and serves reads and proofs from its own state. It refuses
    /// submissions with a retryable error. [`HostConfig::deployment`] is not
    /// read: the identity is the record's. Once the account key listed it
    /// and enrolled its voter key
    /// ([`HostedNode::voter_enrollment`](super::HostedNode::voter_enrollment)),
    /// it can take the deployment over from the next epoch on.
    Backup {
        /// The deployment's genesis record, as
        /// [`HostedNode::record`](super::HostedNode::record) returns it.
        record: Vec<u8>,
        /// The active device's consensus listener.
        active: SocketAddr,
        /// The account's devices, with this device's transport key. `None`
        /// keeps the transport key in the directory and follows for good.
        switching: Option<Switching>,
    },
}

impl HostDevice {
    pub(super) const fn is_backup(&self) -> bool {
        matches!(self, Self::Backup { .. })
    }

    /// The account's devices, when this device may switch.
    pub fn switching(&self) -> Option<&Switching> {
        match self {
            Self::Alone => None,
            Self::Active { switching, .. } | Self::Backup { switching, .. } => switching.as_ref(),
        }
    }
}

/// Two configurations of one device: the same role, the same record, and the
/// same devices under the same transport key.
impl PartialEq for HostDevice {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Alone, Self::Alone) => true,
            (
                Self::Active { record, switching },
                Self::Active {
                    record: theirs,
                    switching: their_switching,
                },
            ) => record == theirs && same_switching(switching.as_ref(), their_switching.as_ref()),
            (
                Self::Backup {
                    record,
                    active,
                    switching,
                },
                Self::Backup {
                    record: theirs,
                    active: their_active,
                    switching: their_switching,
                },
            ) => {
                record == theirs
                    && active == their_active
                    && same_switching(switching.as_ref(), their_switching.as_ref())
            }
            _ => false,
        }
    }
}

impl Eq for HostDevice {}

fn same_switching(ours: Option<&Switching>, theirs: Option<&Switching>) -> bool {
    match (ours, theirs) {
        (None, None) => true,
        (Some(ours), Some(theirs)) => {
            ours.device_key.public_key() == theirs.device_key.public_key()
                && ours.devices == theirs.devices
                && ours.freshness == theirs.freshness
                && ours.answer_timeout == theirs.answer_timeout
        }
        _ => false,
    }
}

/// The settings of the node `config` describes, before the host places its
/// threads.
pub(super) fn settings(config: &HostConfig) -> Result<EmbeddedConfig, HostError> {
    // A backup dials the address its active device moved to, as the host's
    // record keeps it.
    let device = active::applied(&config.device, active::recorded(config)?);
    let mut settings = match &device {
        HostDevice::Alone => EmbeddedConfig::new(
            config.data_dir.clone(),
            genesis(config.deployment.clone())?,
            config.listen,
        ),
        HostDevice::Active {
            record: None,
            switching,
        } => {
            let mut settings = EmbeddedConfig::new(
                config.data_dir.clone(),
                genesis(config.deployment.clone())?,
                config.listen,
            );
            settings.switching = switching.clone();
            settings
        }
        // A device that took the deployment over validates under its own
        // keys, as the backup it was (`EmbeddedConfig::validating`).
        HostDevice::Active {
            record: Some(record),
            switching,
        } => {
            let mut settings = EmbeddedConfig::backup(
                config.data_dir.clone(),
                record.clone(),
                config.listen,
                config.listen,
            )
            .map_err(HostError::Device)?;
            settings.switching = switching.clone();
            settings.validating()
        }
        HostDevice::Backup {
            record,
            active,
            switching,
        } => {
            let mut settings = EmbeddedConfig::backup(
                config.data_dir.clone(),
                record.clone(),
                config.listen,
                *active,
            )
            .map_err(HostError::Device)?;
            settings.switching = switching.clone();
            settings
        }
    };
    settings.p2p_dialable = config.dialable;
    settings.transport = config.transport.clone();
    if let Some(pacing) = settings.pacing.as_mut() {
        pacing.batch = std::time::Duration::ZERO;
    }
    Ok(settings)
}
