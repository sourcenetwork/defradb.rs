//! Configuration of the Vera node a DefraDB node runs in its own process.

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub use vera_embedded::Deployment as EmbeddedVeraDeployment;
pub use vera_embedded::HostDevice as EmbeddedVeraDevice;
pub use vera_embedded::HostedNode as EmbeddedVeraNode;
pub use vera_embedded::SeededPolicy as EmbeddedVeraPolicy;

pub use crate::vera_config::VeraActor as EmbeddedVeraActor;

/// Custody of the embedded node's post-quantum transport keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmbeddedVeraTransport {
    /// Use the supplied seeds and proof endpoint.
    Provided(vera_embedded::HostTransport),
    /// Follow locally and relay signed writes to the active device's RPC endpoint.
    PairedBackup {
        /// Device credentials and the RPC route used to refresh proof evidence.
        transport: vera_embedded::HostTransport,
        /// Finality pins provisioned with the verified deployment anchor.
        finality: Option<crate::Mldsa65FinalityConfig>,
    },
    /// Reopen a retired voter using the local committee archive and its certified follow route.
    RetiredBackup {
        /// Protected device credentials and the certified successor's RPC route.
        transport: vera_embedded::HostTransport,
        /// Finality pins matching the original installed deployment.
        finality: crate::Mldsa65FinalityConfig,
    },
    /// Serve as a switchable active device and retain its authenticated follow route.
    PairedActive {
        /// Admitted device credentials. A recovered promotion supplies the certified
        /// validator seed from its own keyring. Otherwise the incumbent's keyring slot is used.
        transport: vera_embedded::HostTransport,
        /// Pinned finality of this deployment.
        finality: crate::Mldsa65FinalityConfig,
    },
    /// Use a validator seed in the configured keyring.
    KeyringValidator {
        /// Create the seed if it is absent when initializing a deployment.
        create: bool,
        /// Start discovery with capacity for subsequent backup admissions.
        allow_backups: bool,
    },
}

impl Default for EmbeddedVeraTransport {
    fn default() -> Self {
        Self::Provided(vera_embedded::HostTransport::default())
    }
}

/// vera.rs document ACP from a single-validator Vera node the DefraDB node
/// starts before document ACP and stops on shutdown. The node is reached
/// in-process; every read is still verified against the deployment's
/// consensus key.
#[derive(Clone)]
pub struct EmbeddedVeraConfig {
    /// Directory the Vera node owns. It must not hold another store.
    pub data_dir: PathBuf,
    /// The deployment an [`EmbeddedVeraDevice::Alone`] node creates on
    /// first start and reopens afterwards. The account's other devices read
    /// their deployment from its record instead.
    pub deployment: EmbeddedVeraDeployment,
    /// Which of the account's devices this node's Vera node is: the only
    /// one, the active one with the key material the host holds, or a
    /// backup of the active one.
    pub device: EmbeddedVeraDevice,
    /// Host-held hybrid transport keys and the proof refresh endpoint.
    pub transport: EmbeddedVeraTransport,
    /// The Vera node's consensus listener. `127.0.0.1:0` keeps it on
    /// loopback with a port the system picks, which
    /// [`Node::embedded_vera_consensus_addr`](crate::Node::embedded_vera_consensus_addr)
    /// reports.
    pub listen: SocketAddr,
    /// The address the account's other devices reach the consensus listener
    /// at, when it is not the listener's own, as through a forwarder or
    /// address translation. The Vera node announces it to the devices it
    /// connects to, so it must reach this device from every one of them.
    /// `None` announces the listener's bound address.
    pub dialable: Option<SocketAddr>,
    /// How long the build waits for the Vera node to start. A directory a
    /// node stopped earlier still holds is waited for until then.
    pub start_deadline: Duration,
    /// How long shutdown waits for the Vera node to stop. Past it,
    /// [`Node::shutdown`](crate::Node::shutdown) returns the failure and the
    /// directory stays held until the Vera node's thread ends.
    pub stop_deadline: Duration,
    /// The actor that owns this node's policies.
    pub actor: EmbeddedVeraActor,
    /// Where the Vera node also serves its JSON-RPC methods, for another
    /// node of the same account that verifies against this deployment.
    /// `None` serves no listener.
    pub rpc_listen: Option<SocketAddr>,
    /// Where the worker journals a submission until Vera confirms it. It must
    /// survive restarts, or a pending submission is lost.
    pub worker_dir: PathBuf,
    /// Holds the worker's signing key.
    pub keyring: Arc<dyn keyring::Keyring>,
    /// Timeouts for requests and receipts.
    pub tuning: vera::AcpTuning,
}

impl fmt::Debug for EmbeddedVeraConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EmbeddedVeraConfig")
            .field("data_dir", &self.data_dir)
            .field("deployment", &self.deployment)
            .field("device", &self.device)
            .field("transport", &self.transport)
            .field("listen", &self.listen)
            .field("dialable", &self.dialable)
            .field("start_deadline", &self.start_deadline)
            .field("stop_deadline", &self.stop_deadline)
            .field("actor", &self.actor)
            .field("rpc_listen", &self.rpc_listen)
            .field("worker_dir", &self.worker_dir)
            .field("tuning", &self.tuning)
            .finish_non_exhaustive()
    }
}

impl PartialEq for EmbeddedVeraConfig {
    fn eq(&self, other: &Self) -> bool {
        self.data_dir == other.data_dir
            && self.deployment == other.deployment
            && self.device == other.device
            && self.transport == other.transport
            && self.listen == other.listen
            && self.dialable == other.dialable
            && self.start_deadline == other.start_deadline
            && self.stop_deadline == other.stop_deadline
            && self.actor == other.actor
            && self.rpc_listen == other.rpc_listen
            && self.worker_dir == other.worker_dir
            && Arc::ptr_eq(&self.keyring, &other.keyring)
            && self.tuning == other.tuning
    }
}

impl Eq for EmbeddedVeraConfig {}

/// The identity of a running embedded Vera deployment: what a verifying
/// client is configured with. It comes from the node that runs the
/// deployment, never from a node being asked over the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedVeraTrust {
    /// The deployment's chain identifier.
    pub chain_id: u64,
    /// Hex consensus key every proof and header is verified against.
    pub consensus_key: String,
}
