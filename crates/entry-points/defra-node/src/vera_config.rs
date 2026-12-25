//! Configuration of vera.rs document ACP.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

/// vera.rs document ACP: a Vera node reached over JSON-RPC, with every read
/// verified against an independently provisioned consensus key.
#[derive(Clone)]
pub struct VeraConfig {
    /// HTTP JSON-RPC address of the Vera node; headers arrive over the same
    /// address by WebSocket.
    pub rpc_address: String,
    /// Hex consensus key that proofs are verified against. It must come from
    /// the deployment's operators, not from the node being asked.
    pub consensus_key: String,
    /// The identifier of the deployment's genesis block. Like the consensus
    /// key, it must come from the deployment's operators, not from the node
    /// being asked. With it the node follows the deployment when another of
    /// the account's devices becomes the active one: a later term is taken
    /// under its certificate, and what the switch voided is checked again.
    /// Without it every term above 0 is refused, as before terms existed:
    /// after a switch every verified read fails, and access decisions with
    /// them, until it is configured. The start says so in a warning.
    pub genesis_id: Option<[u8; 32]>,
    /// The trust root of a home, whose finality `consensus_key` does not
    /// verify: a Vera node embedded in another DefraDB node of the account
    /// (`EmbeddedVeraTrust::home`). With it the provider verifies under the
    /// home's committees from epoch 0 and ignores `consensus_key` and
    /// `genesis_id`.
    pub home: Option<vera::vera_rs::HomeTrust>,
    /// The deployment the node's worker signs for.
    pub deployment_id: u64,
    /// The actor that owns this node's policies.
    pub actor: VeraActor,
    /// Where the worker journals a submission until Vera confirms it. It must
    /// survive restarts, or a pending submission is lost.
    pub worker_dir: PathBuf,
    /// Holds the worker's signing key.
    pub keyring: Arc<dyn keyring::Keyring>,
    /// Request and receipt timeouts and the trust period for verified revisions.
    pub tuning: vera::AcpTuning,
}

impl fmt::Debug for VeraConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VeraConfig")
            .field("rpc_address", &self.rpc_address)
            .field("consensus_key", &self.consensus_key)
            .field("genesis_id", &self.genesis_id.map(hex::encode))
            .field(
                "home",
                &self.home.as_ref().map(|home| hex::encode(home.genesis)),
            )
            .field("deployment_id", &self.deployment_id)
            .field("worker_dir", &self.worker_dir)
            .field("tuning", &self.tuning)
            .finish_non_exhaustive()
    }
}

impl PartialEq for VeraConfig {
    fn eq(&self, other: &Self) -> bool {
        self.rpc_address == other.rpc_address
            && self.consensus_key == other.consensus_key
            && self.genesis_id == other.genesis_id
            && self.home == other.home
            && self.deployment_id == other.deployment_id
            && self.actor == other.actor
            && self.worker_dir == other.worker_dir
            && Arc::ptr_eq(&self.keyring, &other.keyring)
            && self.tuning == other.tuning
    }
}

impl Eq for VeraConfig {}

/// Who a node's Vera policies belong to: the key that signs the delegations
/// the node's worker acts under.
#[derive(Clone)]
pub enum VeraActor {
    /// A 32-byte secp256k1 private key this process holds, wiped when the
    /// last copy of the configuration goes.
    Secp256k1Key(zeroize::Zeroizing<Vec<u8>>),
    /// A signer for a key of any type vera.rs accepts (secp256k1, Ed25519,
    /// P-256), which may be held outside the process. The node builds every
    /// delegation itself and sends one only when the signer's signature
    /// verifies under its DID's key.
    Signer(Arc<dyn vera::vera_rs::DelegationSigner>),
}

impl fmt::Debug for VeraActor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Secp256k1Key(_) => formatter.write_str("Secp256k1Key(..)"),
            Self::Signer(signer) => formatter
                .debug_tuple("Signer")
                .field(&signer.did())
                .finish(),
        }
    }
}

impl PartialEq for VeraActor {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Secp256k1Key(a), Self::Secp256k1Key(b)) => a == b,
            (Self::Signer(a), Self::Signer(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for VeraActor {}
