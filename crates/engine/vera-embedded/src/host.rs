//! The Vera node the transports reach, started and stopped by its host.
//!
//! The node builds a runtime and threads of its own: Commonware's runner
//! takes no runtime from outside. Its node thread is pinned to the network
//! runtime's CPUs before that runtime is built, so where a thread inherits
//! its creator's CPUs every thread of the node runs on the edge's cores and
//! none shares a core with a database worker.
//!
//! Stopping is modeled by proofs/tla/EmbeddedVeraStop.tla, and switching
//! the active device beside a stop by proofs/tla/EmbeddedVeraSwitch.tla.

mod active;
mod administer;
mod approval;
mod device;
mod device_list;
mod devices;
mod finality;
mod held;
#[cfg(test)]
mod pruned_tests;
mod release;
mod restart;
mod submission;
mod switch;
#[cfg(test)]
mod tests;
mod voter;
pub use voter::home_trust;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use edge::Edge;
use futures::future::{select, Either};
use regolith::sync::{Atom, Event};
use vera_domain::PublicKey;
use vera_node::{EmbeddedConfig, EmbeddedNode, SoloGenesis, ThreadSetup};

pub use device::HostDevice;
pub use device_list::{DeviceChange, DeviceTransportEnrollmentContext};
pub use vera_node::ThreadBudget;

use crate::link::Link;
use crate::EmbeddedTransport;
use held::Held;

/// How long a start waits before it asks again for a directory still held.
const DIRECTORY_RETRY: Duration = Duration::from_millis(50);

/// The deployment a hosted node creates on first start and reopens later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deployment {
    /// Chain identifier, fixed when the directory is first used.
    pub chain_id: u64,
    /// Enable sealed bulletin operations at genesis.
    pub sealed_bulletin: bool,
    /// How many distinct operator approvals an administrative change needs.
    /// A home's deployment is administered by its account key alone: one.
    pub threshold: u16,
    /// The administrator: operator keys in ascending string order, lowercase
    /// hexadecimal compressed secp256k1 keys and `did:key` for Ed25519 and
    /// P-256 keys. A home lists its account key, a passkey's P-256 key, and
    /// no device key: the operators approve every change of the device list
    /// and may approve a term change; a device's key approves neither.
    pub operator_keys: Vec<String>,
    /// The transport keys ([`DeviceKey`](vera_node::DeviceKey)) of the
    /// account's first devices, which the deployment's device list starts
    /// with: normally the key of the device that creates the deployment,
    /// its [`Switching::device_key`](vera_node::Switching::device_key), which
    /// becomes the holder of term 0. Vera adds no key, so a host lists its
    /// own. The creator enrolls its local ML-DSA-65 voter key at genesis.
    /// Other devices enroll their own keys and become eligible in the next
    /// epoch. A majority of the listed
    /// devices approves a term change ([`HostedNode::approve_term`],
    /// [`HostedNode::term_approvals_required`]); later devices are listed
    /// by the account key ([`HostedNode::device_request`]). Part of the
    /// deployment's identity: a directory is reopened only with the same
    /// keys in the same order. A lone validator ([`HostDevice::Alone`]),
    /// which never switches, may list none.
    pub devices: Vec<PublicKey>,
    /// The time the deployment is created, in Unix seconds. Read on first
    /// start only.
    pub created: u64,
    /// Policies the deployment starts with. Part of its identity: a
    /// directory is reopened only with the list it was created with.
    pub policies: Vec<SeededPolicy>,
    /// Blocks in each epoch, fixed when the deployment is created. Part of its
    /// identity: a directory is reopened only with the same epoch length.
    /// `None` uses [`vera_node::SOLO_BLOCKS_PER_EPOCH`]; shorter epochs let
    /// tests cross epoch boundaries in fewer blocks. `vera.rs` refuses an epoch
    /// shorter than four blocks (too short to hold a committee), and the epoch
    /// length bounds how many devices a node tracks.
    pub blocks_per_epoch: Option<u64>,
}

/// A policy a deployment holds from its first block. vera.rs derives its ID
/// from the definition, the creator and the nonce ([`SeededPolicy::id`]), so
/// the host knows the ID before the deployment exists, and a deployment of
/// another creator gets another ID for the same definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeededPolicy {
    /// The policy as YAML.
    pub definition: String,
    /// The nonce its ID is derived from. Zeroes are fine: the creator
    /// already tells one host's policies from another's.
    pub nonce: vera::PolicyNonce,
    /// The DID that created and owns the policy, part of its ID.
    pub creator: String,
}

impl SeededPolicy {
    /// The ID vera.rs gives the policy; the same ID the creator's own create
    /// of the definition under the nonce names, which then returns this
    /// policy and makes no second one.
    ///
    /// # Errors
    /// The definition does not compile.
    pub fn id(&self) -> crate::Result<String> {
        vera::vera_rs::predict_policy_id(&self.definition, self.nonce, &self.creator)
            .map_err(crate::Error::from)
    }
}

/// Where a hosted node keeps its state and how long its host waits for it.
#[derive(Clone, Debug)]
pub struct HostConfig {
    /// Directory the node owns. No other store shares it.
    pub data_dir: PathBuf,
    /// The deployment a [`HostDevice::Alone`] node, or an active device
    /// that creates it, starts. The other devices read their deployment's
    /// identity from its record instead.
    pub deployment: Deployment,
    /// Which of the account's devices this node is.
    pub device: HostDevice,
    /// Host-held hybrid transport keys and the proof refresh endpoint.
    pub transport: vera_node::HostTransport,
    /// Consensus listener. A lone validator dials no peer but still binds
    /// it; `127.0.0.1:0` keeps it on loopback with a port the system picks,
    /// which [`HostedNode::consensus_addr`] reports.
    pub listen: SocketAddr,
    /// The address the account's other devices reach the consensus listener
    /// at, when it is not the listener's own, as through a forwarder or
    /// address translation. The node announces it to the devices it
    /// connects to, and they dial it again after a connection ends, so it
    /// must reach this device from every one of them. `None` announces the
    /// listener's bound address. A changed address takes a restart of this
    /// device and of every device that dials it.
    pub dialable: Option<SocketAddr>,
    /// How long [`HostedNode::start`] waits for the node to serve requests.
    /// A directory another node still holds is waited for until then.
    pub start_deadline: Duration,
    /// How long [`HostedNode::stop`] waits for the node's thread to finish.
    pub stop_deadline: Duration,
}

/// Why a hosted node did not start or did not stop.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HostError {
    #[error("invalid operator policy: {0}")]
    Operators(#[source] serde_json::Error),
    #[error("invalid seeded policy: {0}")]
    Policies(#[source] serde_json::Error),
    #[error("the embedded Vera node did not start: {0}")]
    Start(#[source] vera_node::EmbedError),
    #[error(
        "the embedded Vera node in {} did not start within {deadline:?}; another node may \
         still hold the directory",
        directory.display()
    )]
    StartElapsed {
        directory: PathBuf,
        deadline: Duration,
    },
    #[error("the embedded Vera node stopped: {0}")]
    Stopped(#[source] vera_node::EmbedError),
    #[error("the embedded Vera node did not stop within {0:?}")]
    StopElapsed(Duration),
    #[error("the embedded Vera node's directory cannot be checked for a node still running: {0}")]
    Directory(#[source] std::io::Error),
    #[error("the network runtime ended the wait for the embedded Vera node: {0}")]
    Runtime(#[source] edge::EdgeError),
    #[error("the embedded Vera node's deployment cannot be opened: {0}")]
    Device(#[source] vera_node::SoloError),
    #[error("the embedded Vera node did not switch: {source}")]
    Switch {
        #[source]
        source: vera_node::EmbedError,
        /// Whether the node still serves requests: a refusal leaves it as it
        /// was; a started follow whose discarded report cannot be read leaves
        /// it in its new role; an error once it stopped for the switch does
        /// not.
        running: bool,
    },
    #[error(
        "the embedded Vera node did not switch within {deadline:?}; {}",
        if *running {
            "it runs in its earlier role"
        } else {
            "it is stopped, and HostedNode::complete_switch starts it in its new role"
        }
    )]
    SwitchElapsed { deadline: Duration, running: bool },
    #[error("the embedded Vera node refused the devices: {0}")]
    Devices(#[source] vera_node::DeviceRefusal),
    #[error(
        "the embedded Vera node did not take the devices within {0:?}; it runs on, and asking \
         again sets them"
    )]
    DevicesElapsed(Duration),
    #[error("the embedded Vera node did not enroll its voter key: {0}")]
    Enrollment(#[source] vera_node::EmbedError),
    #[error("the home's finality cannot be verified: {0}")]
    Trust(String),
    #[error("the home's finality cannot be verified at startup: {0}")]
    StartTrust(#[source] Box<HostError>),
    #[error("the embedded Vera node did not approve the term change: {0}")]
    Approve(#[source] vera_node::EmbedError),
    #[error("the embedded Vera node holds no device list: {0}")]
    DeviceList(#[source] vera_node::EmbedError),
    #[error("the administrative request was not applied: {0}")]
    Administration(String),
    #[error("the administrative request was refused: {0}")]
    AdministrationRefused(String),
    #[error("the address the active device moved to was not recorded: {0}")]
    ActiveRecord(#[source] std::io::Error),
    #[error("the host's record of the address the active device moved to cannot be read: {0}")]
    ActiveRecordUnreadable(#[source] std::io::Error),
    #[error("the embedded Vera node is stopped")]
    NotRunning,
    #[error("the embedded Vera node is running; only a stopped node is started again")]
    Running,
    #[error(
        "the embedded Vera node started in {} belongs to another deployment; {}",
        directory.display(),
        match stop {
            None => "it was stopped".to_owned(),
            Some(error) => format!("stopping it failed: {error}"),
        }
    )]
    OtherDeployment {
        directory: PathBuf,
        /// Why that node did not stop within the stop deadline, if it did
        /// not. A stop of the host that begins meanwhile takes the wait over.
        #[source]
        stop: Option<Box<HostError>>,
    },
}

impl HostError {
    /// Whether the node did not start because the RPC address it was given
    /// could not be bound.
    pub const fn is_rpc_bind(&self) -> bool {
        matches!(self, Self::Start(vera_node::EmbedError::RpcBind { .. }))
    }

    /// Whether the node did not start because its consensus listener's
    /// address could not be bound: it is in use, or not this machine's.
    pub const fn is_p2p_bind(&self) -> bool {
        matches!(self, Self::Start(vera_node::EmbedError::P2pBind { .. }))
    }

    /// Why the node's stored term refused a start or a switch, for a host
    /// that asks again (a backup not yet at its cut) or asks the user.
    /// Whether a refusal before the switch's certificate was accepted
    /// ([`node_runs`](Self::node_runs) then says the node runs on) or one
    /// after, which left the node stopped.
    pub const fn term_refusal(&self) -> Option<&vera_node::TermRefusal> {
        match self {
            Self::Start(vera_node::EmbedError::Term(refusal))
            | Self::Approve(vera_node::EmbedError::Term(refusal))
            | Self::Enrollment(vera_node::EmbedError::Term(refusal))
            | Self::Switch {
                source: vera_node::EmbedError::Term(refusal),
                ..
            } => Some(refusal),
            _ => None,
        }
    }

    /// Whether the hosted node still serves requests after the call that
    /// failed: a refused switch or handover leaves it as it was. `false`
    /// once it is stopped: a switch that failed after the node stopped for
    /// it, one a stop interrupted, and every error of a start or a stop.
    /// [`HostedNode::complete_switch`] or [`HostedNode::restart`] start a
    /// stopped node again, unless the host is stopping it.
    pub const fn node_runs(&self) -> bool {
        match self {
            Self::Switch { running, .. } | Self::SwitchElapsed { running, .. } => *running,
            Self::Running
            | Self::DevicesElapsed(_)
            | Self::DeviceList(_)
            | Self::Administration(_)
            | Self::AdministrationRefused(_)
            | Self::Trust(_)
            | Self::ActiveRecord(_) => true,
            Self::Approve(error) | Self::Enrollment(error) => {
                !matches!(error, vera_node::EmbedError::Interrupted)
            }
            Self::Devices(refusal) => !matches!(refusal, vera_node::DeviceRefusal::Stopped),
            _ => false,
        }
    }

    /// A refusal of a call on a node that runs on.
    fn refused(source: vera_node::EmbedError) -> Self {
        Self::Switch {
            source,
            running: true,
        }
    }
}

/// A running Vera node and the network runtime its host waits on.
#[derive(Debug)]
pub struct HostedNode {
    /// Replaced by a switch, taken by [`HostedNode::stop`].
    held: Arc<Held>,
    /// Set once [`HostedNode::stop`] began: a switch or restart in progress
    /// is abandoned, and none starts a node after it.
    stopping: Event,
    /// The configuration the node was first started with, for a restart.
    /// The device the node runs as is the slot's.
    config: HostConfig,
    finality_pin: Option<vera_node::Mldsa65ActivationPin>,
    hybrid_rpc: Option<vera_client::HybridRpcEndpoint>,
    link: Link,
    /// The deployment's genesis record, the same on every device.
    record: Vec<u8>,
    /// The home's committees, which receipts the host reads are verified
    /// under.
    finality: finality::HomeFinality,
    /// The deployment's genesis block identifier, from the node's genesis
    /// record: the same on every device, and kept after pruning.
    genesis_id: [u8; 32],
    chain_id: u64,
    edge: Edge,
    threads: ThreadBudget,
    rpc_addr: Option<SocketAddr>,
    /// Where the first node bound its consensus listener, which a restart
    /// binds again.
    first_bound: SocketAddr,
    /// Where the node in the slot bound it, recorded each time a start, a
    /// switch or a restart leaves a node there.
    bound: Atom<SocketAddr>,
    /// The address a backup's active device moved to, as the host's record
    /// in the node's directory holds it.
    moved: Atom<Option<active::Moved>>,
    start_deadline: Duration,
    stop_deadline: Duration,
}

#[cfg(test)]
trait ConfigureTestNode: FnOnce(&mut EmbeddedConfig) {}

#[cfg(test)]
impl<Callback> ConfigureTestNode for Callback where Callback: FnOnce(&mut EmbeddedConfig) {}

impl HostedNode {
    /// Share the verified endpoint with backup submission and archived proofs.
    #[must_use]
    pub fn with_hybrid_rpc(mut self, endpoint: vera_client::HybridRpcEndpoint) -> Self {
        self.hybrid_rpc = Some(endpoint);
        self
    }

    /// The route used by the backup’s submission and evidence clients.
    #[must_use]
    pub fn hybrid_rpc(&self) -> Option<&vera_client::HybridRpcEndpoint> {
        self.hybrid_rpc.as_ref()
    }

    /// Creates or reopens the deployment and returns once the node serves
    /// requests. Its threads run on `edge`'s CPUs when `edge` holds cores of
    /// its own; a refused pin fails the start before the node builds its
    /// runtime.
    ///
    /// The wait ends at the start deadline. A node that has not started by
    /// then, for one because a node stopped past its own deadline still
    /// holds the directory, is told to stop and left to finish alone.
    pub async fn start(config: HostConfig, edge: &Edge) -> crate::Result<Self> {
        Self::start_serving(config, None, edge).await
    }

    /// As [`start`](Self::start), with the node's JSON-RPC methods also
    /// served on `rpc_listen`, for a client in another process. What it reads
    /// there it verifies as it would from any Vera node.
    pub async fn start_serving(
        config: HostConfig,
        rpc_listen: Option<SocketAddr>,
        edge: &Edge,
    ) -> crate::Result<Self> {
        Self::start_serving_with_finality(config, rpc_listen, None, edge).await
    }

    /// Start with the host's pinned ML-DSA activation and optional evidence archive.
    pub async fn start_serving_with_finality(
        config: HostConfig,
        rpc_listen: Option<SocketAddr>,
        finality_pin: Option<vera_node::Mldsa65ActivationPin>,
        edge: &Edge,
    ) -> crate::Result<Self> {
        let (mut settings, threads) = placed(&config, rpc_listen, edge)?;
        settings.finality_pin = finality_pin;
        Self::start_placed(config, settings, threads, edge)
            .await
            .map_err(crate::Error::Host)
    }

    /// Open an existing backup for offline term recovery without waiting for
    /// an absent active device to answer. For a backup role, sets
    /// [`vera_node::Backup::offline`] and clears `transport.proof_rpc` for this
    /// start; switches made directly on this recovery host copy the running
    /// settings (keeping `proof_rpc` cleared), while later starts or
    /// [`HostedNode::restart`] rebuild settings from [`HostConfig`] with
    /// `offline` cleared and `proof_rpc` restored.
    pub async fn start_offline_recovery(config: HostConfig, edge: &Edge) -> crate::Result<Self> {
        let (mut settings, threads) = placed(&config, None, edge)?;
        configure_offline_recovery(&mut settings);
        Self::start_placed(config, settings, threads, edge)
            .await
            .map_err(crate::Error::Host)
    }

    /// [`start`](Self::start) with the node's settings changed by `tune`,
    /// for a test that needs what no host configures.
    #[cfg(test)]
    async fn start_tuned<T>(config: HostConfig, edge: &Edge, tune: T) -> Result<Self, HostError>
    where
        T: ConfigureTestNode,
    {
        let (mut settings, threads) = placed(&config, None, edge)?;
        tune(&mut settings);
        Self::start_placed(config, settings, threads, edge).await
    }

    async fn start_placed(
        config: HostConfig,
        settings: EmbeddedConfig,
        threads: ThreadBudget,
        edge: &Edge,
    ) -> Result<Self, HostError> {
        let moved = active::recorded(&config)?;
        let finality_pin = settings.finality_pin.clone();
        let node = match edge
            .timeout(config.start_deadline, start_held(settings, edge))
            .await
        {
            Ok(started) => started.map_err(HostError::Start)?,
            Err(edge::EdgeError::Deadline(_)) => {
                return Err(HostError::StartElapsed {
                    directory: config.data_dir.clone(),
                    deadline: config.start_deadline,
                });
            }
            Err(error) => return Err(HostError::Runtime(error)),
        };
        let record = node.record().map_err(HostError::Start)?;
        let genesis_id = node.genesis_id().0;
        let trust = voter::trust(&record, genesis_id)
            .map_err(|error| HostError::StartTrust(Box::new(error)))?;
        let terms = node
            .accepted_home_terms()
            .map_err(|error| HostError::StartTrust(Box::new(HostError::refused(error))))?;
        let finality = finality::HomeFinality::new(trust.with_home_terms(terms));
        Ok(Self {
            link: Link::hosted(&node, config.device.is_backup()),
            record,
            finality,
            genesis_id,
            chain_id: node.genesis().chain_id,
            rpc_addr: node.rpc_addr(),
            first_bound: node.p2p_addr(),
            bound: Atom::new(node.p2p_addr()),
            moved: Atom::new(moved),
            held: Arc::new(Held::new(node, config.device.clone())),
            stopping: Event::new(),
            edge: edge.clone(),
            threads,
            start_deadline: config.start_deadline,
            stop_deadline: config.stop_deadline,
            config,
            finality_pin,
            hybrid_rpc: None,
        })
    }

    /// Fail the next `count` native submission RPCs on transports bound to
    /// this hosted node with a transient unavailability error, for tests.
    #[cfg(feature = "testing")]
    pub fn fail_next_submissions(&self, count: usize) {
        self.link.fail_next_submissions(count);
    }

    /// While `fail` is true, fail every native submission RPC on transports
    /// bound to this hosted node with a transient unavailability error, for
    /// tests.
    #[cfg(feature = "testing")]
    pub fn fail_submissions(&self, fail: bool) {
        self.link.fail_submissions(fail);
    }

    /// How many native submission RPCs have failed due to injected transient
    /// faults on this hosted node, for tests.
    #[cfg(feature = "testing")]
    pub fn failed_submissions(&self) -> usize {
        self.link.failed_submissions()
    }

    /// `work`'s value, unless the start deadline passes first or a stop
    /// begins: either drops `work` where it stands. The stop is looked at
    /// before every step of `work`, so once it began `work` takes no other
    /// (proofs/tla/EmbeddedVeraSwitch.tla, AbortOnStop).
    async fn unless_stopped<F>(&self, work: F) -> Bounded<F::Output>
    where
        F: Future,
    {
        let timed = self.edge.timeout(self.start_deadline, work);
        let stop = self.stopping.wait();
        futures::pin_mut!(timed, stop);
        match select(stop, timed).await {
            Either::Left(_) => Bounded::Stopped,
            Either::Right((Ok(value), _)) => Bounded::Done(value),
            Either::Right((Err(edge::EdgeError::Deadline(_)), _)) => Bounded::Elapsed,
            Either::Right((Err(error), _)) => Bounded::Runtime(error),
        }
    }

    /// The in-process channel to this node, and to the node a switch starts
    /// in its place. `request_timeout` bounds each submission call.
    pub fn transport(&self, request_timeout: Duration) -> EmbeddedTransport {
        EmbeddedTransport::linked(self.link.clone(), request_timeout, &self.edge)
    }

    /// The identifier of the deployment's genesis block, which term changes,
    /// administrative requests and request-bound delegations name. Vera
    /// reads it from the node's genesis record (`EmbeddedNode::genesis_id`),
    /// so it is known from the start, on a backup too, and after history
    /// retention pruned the deployment's first block.
    pub fn genesis_id(&self) -> [u8; 32] {
        self.genesis_id
    }

    /// The deployment's chain identifier.
    pub fn chain_id(&self) -> u64 {
        self.chain_id
    }

    /// The bound JSON-RPC address when the host requested a listener. A
    /// switch keeps it.
    pub fn rpc_addr(&self) -> Option<SocketAddr> {
        self.rpc_addr
    }

    /// The address the node's consensus listener is bound to, with the port
    /// the system chose when [`HostConfig::listen`] asked for port 0: the
    /// address the account's other devices dial, unless
    /// [`HostConfig::dialable`] announces another. It is the address of the
    /// node a start, a switch or a restart last left in the slot: a switch
    /// and a restart bind the first node's address again, so it does not
    /// change while the host runs.
    pub fn consensus_addr(&self) -> SocketAddr {
        self.bound.load_clone()
    }

    /// The threads this node runs.
    pub fn threads(&self) -> ThreadBudget {
        self.threads
    }

    /// Stops the node and waits for its thread, at most the stop deadline.
    /// Its transports refuse every call from here on, and every switching
    /// call fails with [`HostError::NotRunning`]. A switch or restart in
    /// progress is abandoned where it stands, as an interruption Vera
    /// recovers at the next start: a certificate it accepted is kept, and a
    /// node it was stopping or starting is told to stop. A handover, resume
    /// or takeover change in progress is waited for within the deadline.
    /// `Ok` means no Vera node thread runs in the node's directory any more:
    /// also one an abandoned switch or start left behind, which the stop
    /// waits for by the directory's lock. At the deadline the wait ends: a
    /// node the stop reached has been told to stop and finishes alone, and
    /// one a call still held is told to stop, by a task on the network
    /// runtime that waits one more stop deadline for the call to let go of
    /// it. Dropping the stop before it returns, as a cancelled
    /// `Node::shutdown` does, leaves that same task, so a node the stop had
    /// not reached is still told to stop. Stopping again waits only for a
    /// thread still running there.
    pub async fn stop(&self) -> crate::Result<()> {
        self.stopping.set();
        self.link.close();
        let reaper = Reaper(Some(self));
        let stopped = async {
            let mut held = self.held.replace().await;
            let stopped = match held.node.take() {
                Some(node) => node.stop().await.map_err(HostError::Stopped),
                None => Ok(()),
            };
            let released = release::released(&self.config.data_dir, &self.edge)
                .await
                .map_err(HostError::Directory);
            stopped.and(released)
        };
        match self.edge.timeout(self.stop_deadline, stopped).await {
            Ok(stopped) => {
                reaper.disarm();
                stopped.map_err(Into::into)
            }
            Err(edge::EdgeError::Deadline(_)) => {
                Err(HostError::StopElapsed(self.stop_deadline).into())
            }
            Err(error) => Err(HostError::Runtime(error).into()),
        }
    }
}

/// The stop's hand-over of the slot to a reaper on the network runtime,
/// unless the stop returned what it waited for: at its deadline, and when
/// its caller drops it first (proofs/tla/EmbeddedVeraSwitch.tla, Reaps).
/// Nobody else would take a node left in the slot. The reaper gives up
/// after one more stop deadline, so it holds up the network runtime's drain
/// no longer; a node it did not reach, or that a closing runtime refused
/// it, is told to stop when the host drops the slot.
struct Reaper<'host>(Option<&'host HostedNode>);

impl Reaper<'_> {
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for Reaper<'_> {
    fn drop(&mut self) {
        let Some(host) = self.0.take() else {
            return;
        };
        let held = Arc::clone(&host.held);
        let edge = host.edge.clone();
        let deadline = host.stop_deadline;
        drop(host.edge.spawn(async move {
            let reaped = async { drop(held.replace().await.node.take()) };
            drop(edge.timeout(deadline, reaped).await);
        }));
    }
}

/// A host dropped without [`HostedNode::stop`] tells the node to stop and
/// waits for nothing; its transports are closed all the same.
impl Drop for HostedNode {
    fn drop(&mut self) {
        self.link.close();
    }
}

/// How a switch or a restart bounded by the start deadline and the stop ended.
enum Bounded<T> {
    Done(T),
    Elapsed,
    Stopped,
    Runtime(edge::EdgeError),
}

/// The settings of the node `config` describes, its threads placed on
/// `edge`'s CPUs, and the threads it runs.
fn placed(
    config: &HostConfig,
    rpc_listen: Option<SocketAddr>,
    edge: &Edge,
) -> Result<(EmbeddedConfig, ThreadBudget), HostError> {
    let mut settings = device::settings(config)?;
    // External header-only clients still need periodic finalized headers.
    settings.demand_driven = rpc_listen.is_none() && !matches!(config.device, HostDevice::Alone);
    settings.rpc_listen = rpc_listen;
    // The node runs no more worker or verification threads than the
    // network runtime runs, pinned or not.
    let threads = edge.threads().max(1);
    settings.worker_threads = Some(threads);
    settings.verification_threads = settings.verification_threads.min(threads);
    if !edge.cpus().is_empty() {
        let placed = edge.clone();
        settings.thread_setup = Some(ThreadSetup::new(move || {
            if placed.pin_current_thread() {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    "the node thread was refused the network runtime's CPUs",
                ))
            }
        }));
    }
    let threads = settings.thread_budget();
    Ok((settings, threads))
}

/// Starts the node, asking again while another node holds the directory.
///
/// A node that was told to stop releases it shortly, so the caller bounds
/// this by its deadline. Dropping the start drops its stop sender, so a node
/// that got its directory stops by itself.
async fn start_held(
    settings: EmbeddedConfig,
    edge: &Edge,
) -> Result<EmbeddedNode, vera_node::EmbedError> {
    loop {
        match launch(settings.clone()).await {
            Err(vera_node::EmbedError::DirectoryInUse(_)) => {
                edge.sleep(DIRECTORY_RETRY).await;
            }
            started => return started,
        }
    }
}

/// The node's start, behind a pointer. Its future is nested deeper than the
/// compiler's default limit; built here, it is laid out in this crate and
/// not in every program that hosts a node.
#[inline(never)]
fn launch(
    settings: EmbeddedConfig,
) -> Pin<Box<dyn Future<Output = Result<EmbeddedNode, vera_node::EmbedError>> + Send>> {
    Box::pin(EmbeddedNode::start(settings))
}

fn configure_offline_recovery(settings: &mut EmbeddedConfig) {
    if let Some(backup) = settings.backup_mut() {
        backup.offline = true;
        settings.transport.proof_rpc = None;
    }
}

fn genesis(deployment: Deployment) -> Result<SoloGenesis, HostError> {
    Ok(SoloGenesis {
        blocks_per_epoch: deployment
            .blocks_per_epoch
            .unwrap_or(vera_node::SOLO_BLOCKS_PER_EPOCH),
        sealed_bulletin: deployment.sealed_bulletin,
        chain_id: deployment.chain_id,
        operators: serde_json::from_value(serde_json::json!({
            "threshold": deployment.threshold,
            "keys": deployment.operator_keys,
        }))
        .map_err(HostError::Operators)?,
        timestamp: deployment.created,
        devices: deployment.devices,
        policies: deployment
            .policies
            .into_iter()
            .map(|policy| {
                serde_json::from_value(serde_json::json!({
                    "definition": policy.definition,
                    "marshal_type": "ShortYaml",
                    "nonce": policy.nonce,
                    "owner": vera::vera_rs::did_spelling::wire(&policy.creator),
                }))
                .map_err(HostError::Policies)
            })
            .collect::<Result<_, _>>()?,
    })
}
