//! The one Vera node every node of a remote-DAC scenario shares, as Go's
//! harness shares one Vera service (`setupRemoteDAC`) between the nodes of a
//! test run with remote document ACP.
//!
//! The node runs in the test process (`vera_embedded::HostedNode`) and serves
//! its JSON-RPC methods on a loopback port; each DefraDB node reaches it there
//! through vera.rs document ACP and verifies every read against the home's
//! committee schedule, which the fixture supplies as the node's home trust, so a policy, document or relationship one node writes is what every
//! other node decides on.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use vera_embedded::{Deployment, HostConfig, HostDevice, HostedNode};

/// The deployment every scenario's Vera node runs.
const DEPLOYMENT: u64 = 9001;
/// The compressed secp256k1 key of the deployment's only operator.
const OPERATOR: &str = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// How many times a start is tried on a fresh directory before it fails.
const START_ATTEMPTS: usize = 3;
/// How long a client identity's delegation holds: longer than any scenario.
const DELEGATION_LIFETIME: Duration = Duration::from_secs(15 * 60);

/// The last failed attempt to start the shared Vera node.
#[derive(Debug, thiserror::Error)]
pub enum VeraStartError {
    #[error("directory: {0}")]
    Directory(#[source] std::io::Error),
    #[error("clock: {0}")]
    Clock(#[source] std::time::SystemTimeError),
    #[error("{0}")]
    Host(#[from] vera_embedded::Error),
    #[error("{0}")]
    Worker(#[from] workers::Error),
    #[error("the Vera node bound no JSON-RPC listener")]
    NoListener,
}

/// The shared Vera node a DefraDB node decides document ACP on, and the
/// directory its Vera worker keeps its journal and key in across restarts.
pub type NodeVera = (Arc<SharedVera>, Arc<TempDir>);

/// A running Vera node, the address it serves JSON-RPC on, and its state.
pub struct SharedVera {
    node: regolith::sync::Mutex<Option<HostedNode>>,
    /// Whether the deployment was stopped, which `config` reports without
    /// waiting on the lock it is not allowed to take from a sync context.
    stopped: std::sync::atomic::AtomicBool,
    home: vera::vera_rs::HomeTrust,
    deployment_id: u64,
    rpc: SocketAddr,
    _directory: TempDir,
}

impl SharedVera {
    /// Starts the node, on a fresh directory each try.
    pub fn start(edge: &edge::Edge) -> crate::Result<Self> {
        let mut last = None;
        for _ in 0..START_ATTEMPTS {
            match workers::block_on(Self::start_once(edge)) {
                Ok(Ok(vera)) => return Ok(vera),
                Ok(Err(error)) => last = Some(error),
                Err(error) => last = Some(error.into()),
            }
        }
        Err(crate::Error::VeraStart(Box::new(
            last.expect("at least one start attempt"),
        )))
    }

    async fn start_once(edge: &edge::Edge) -> Result<Self, VeraStartError> {
        let directory = tempfile::tempdir().map_err(VeraStartError::Directory)?;
        let node = HostedNode::start_serving(
            HostConfig {
                transport: Default::default(),
                data_dir: directory.path().join("vera"),
                deployment: Deployment {
                    blocks_per_epoch: None,
                    sealed_bulletin: false,
                    chain_id: DEPLOYMENT,
                    threshold: 1,
                    operator_keys: vec![OPERATOR.to_owned()],
                    created: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_err(VeraStartError::Clock)?
                        .as_secs(),
                    policies: Vec::new(),
                    devices: Vec::new(),
                },
                device: HostDevice::Alone,
                listen: edge::testing::reserved_loopback(),
                dialable: None,
                start_deadline: Duration::from_secs(60),
                stop_deadline: Duration::from_secs(30),
            },
            Some(edge::testing::reserved_loopback()),
            edge,
        )
        .await?;
        let rpc = node.rpc_addr().ok_or(VeraStartError::NoListener)?;
        Ok(Self {
            home: node.home_trust_root()?,
            deployment_id: node.chain_id(),
            stopped: std::sync::atomic::AtomicBool::new(false),
            node: regolith::sync::Mutex::new(Some(node)),
            rpc,
            _directory: directory,
        })
    }

    /// Stop the deployment while the DefraDB nodes keep their connections.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "the stop action reports the message as its failure"
        )
    )]
    pub async fn stop(&self) -> Result<(), String> {
        let mut node = self.node.lock().await;
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(node) = node.take() {
            node.stop().await.map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// The configuration a DefraDB node acting as `actor_key`, a secp256k1
    /// key, reaches this Vera node with. Its worker keeps its journal and key
    /// under `home`, which must outlive the node and survive its restarts.
    pub fn config(&self, actor_key: &[u8], home: &Path) -> crate::Result<defra_node::VeraConfig> {
        if self.stopped.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::Error::VeraStopped);
        }
        let keyring: Arc<dyn keyring::Keyring> = Arc::new(
            keyring::FileKeyring::open(home.join("keys"), b"test-password")
                .map_err(crate::Error::VeraKeyring)?,
        );
        Ok(defra_node::VeraConfig {
            rpc_address: format!("http://{}", self.rpc),
            consensus_key: String::new(),
            genesis_id: None,
            home: Some(self.home.clone()),
            deployment_id: self.deployment_id,
            actor: defra_node::VeraActor::Secp256k1Key(actor_key.to_vec().into()),
            worker_dir: home.join("worker"),
            keyring,
            tuning: vera::AcpTuning::default(),
        })
    }
}

/// The Vera delegation client identity `seed` presents to `node`, `None` when
/// the node decides document ACP on no Vera node.
///
/// A vera.rs node acts on Vera for a caller only under the caller's own
/// delegation to the node's worker, as Go's remote ACP acts only under the
/// caller's bearer token: the caller signs it with its key for the audience
/// the node names, and sends it as its bearer token over HTTP.
pub fn delegation(node: &defra_node::Node, seed: u64) -> crate::Result<Option<String>> {
    use acp::RemotePolicies as _;
    use vera_delegation::{DelegationSigner, Ed25519Signer, Secp256k1Signer};
    let Some(vera) = node.vera_acp() else {
        return Ok(None);
    };
    let audience = vera
        .light_client_status()?
        .delegation
        .ok_or(crate::Error::VeraAudience)?;
    let signer: Box<dyn DelegationSigner> =
        match crate::scenario::identity::ed25519_private_key(seed) {
            Some(key) => Box::new(Ed25519Signer::from_slice(&key)?),
            None => {
                let key = crate::scenario::identity::private_key(seed);
                Box::new(Secp256k1Signer::from_slice(&key)?)
            }
        };
    Ok(Some(workers::block_on(
        vera_delegation::caller_delegation(signer.as_ref(), &audience, DELEGATION_LIFETIME),
    )??))
}

impl Drop for SharedVera {
    fn drop(&mut self) {
        if let Some(node) = self.node.get_mut().take() {
            if let Ok(Err(error)) = workers::block_on(node.stop()) {
                eprintln!("the shared Vera node did not stop: {error}");
            }
        }
    }
}
