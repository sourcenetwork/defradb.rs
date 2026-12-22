//! What a pinc endpoint is built from.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rapidhash::RapidHashSet;
use zeroize::Zeroizing;

#[cfg(not(target_arch = "wasm32"))]
use super::local_link::LinkConfig;
use super::stream_protocols::{DefraRegistration, StreamRegistration};

/// Who may open a connection to this node. Revocation is separate and bars a
/// peer in both directions whatever this says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PincAllowlistConfig {
    /// Accept a connection from any peer.
    #[default]
    AcceptAll,
    /// Accept a connection only from the listed peer ids.
    Explicit(RapidHashSet<String>),
}

/// A pinc endpoint's configuration.
#[derive(Clone)]
pub struct PincEndpointConfig {
    /// The stored Ed25519 seed the node's hybrid pinc identity is derived from.
    pub seed: Zeroizing<[u8; 32]>,
    /// The UDP address to bind; port 0 picks one. A wildcard IP (`0.0.0.0`,
    /// `[::]`) listens on every interface and lists each interface's
    /// address, never loopback.
    pub bind: SocketAddr,
    /// Addresses peers reach this node at that are on none of its
    /// interfaces, such as a public address in front of a NAT or a
    /// forwarded port. The node lists them first.
    pub public_addrs: Vec<SocketAddr>,
    pub allowlist: PincAllowlistConfig,
    /// The node's DID identity, which answers identity challenges.
    pub node_identity: Option<Arc<identity::RawIdentity>>,
    /// The most established sessions with peers. pinc's session table, which
    /// hub sessions share, holds the power of two at or above it, so at a
    /// power of two the hubs count against it. A peer that would go past
    /// either is refused: one past the table is dropped before its handshake
    /// (counted in pinc's `NodeStats::dropped_in`), one past this limit is
    /// closed as busy once its handshake ends. No open session is closed to
    /// make room. pinc reserves about 360 KiB per table slot when it starts,
    /// so this is sized to the node, not left at pinc's default of 1024.
    /// pinc checks a dial against it only as the dial starts, so dials racing
    /// each other or an incoming handshake can go past it, up to the table
    /// (sourcenetwork/pinc#786).
    pub max_connections: usize,
    /// The most topics the endpoint tracks at once (`1..=MAX_TOPICS`).
    pub max_topics: usize,
    /// The most tasks the endpoint runs at once: its own loops, one per
    /// connection, stream, dial and request. A command that needs one more
    /// is answered `the pinc endpoint is busy`.
    pub max_tasks: usize,
    /// How long a block sync (a CAR fetch) waits for a provider's blocks
    /// once its request is written.
    pub block_sync_timeout: Duration,
    /// How long writing a request may go without the peer taking any of
    /// its bytes, once its stream is open. A peer that stops taking them has
    /// the stream reset then, so the request ends instead of waiting on it;
    /// a slow peer that keeps taking bytes renews it.
    pub request_write_timeout: Duration,
    /// The hubs topic broadcast runs through, at most four, each `<peer
    /// id>@<address>` with one address: `<ip>:<port>` for the hub's UDP
    /// socket, `tcp://<ip>:<port>` for a plain TCP carrier, `ws://<ip>:<port>`
    /// or `wss://<ip>:<port>` for a WebSocket one. With no hubs, a node publishes
    /// topic messages directly to its connected peers. A hub running the relay
    /// role also carries sessions to peers the node cannot reach directly.
    pub hubs: Vec<String>,
    /// The certificate the node trusts besides the system's roots when it
    /// dials an `wss://` hub carrier (a self-signed hub's own, as PEM). A
    /// hub behind a certificate the system already trusts needs none.
    pub hub_ca: Option<std::path::PathBuf>,
    /// The embedder's stream protocols, each with its handler.
    pub stream_protocols: Vec<StreamRegistration>,
    /// Defra's own stream protocols a crate above this one serves.
    pub defra_protocols: Vec<DefraRegistration>,
    /// The embedder's local links (a phone's Bluetooth channels, say), each
    /// one more path to a nearby peer.
    #[cfg(not(target_arch = "wasm32"))]
    pub links: Option<LinkConfig>,
    /// The most bytes of topic payloads the endpoint holds for direct sends
    /// at once, shared by every peer of a publish. A hubless publish with no
    /// room is refused instead of retaining more payloads, and a publish
    /// larger than the whole budget runs alone, taking all of it. 0 refuses
    /// every hubless publish.
    pub outbound_topic_bytes: usize,
    /// The base of the pause before a direct topic send retries a receiver's
    /// busy refusal: it doubles with each refusal and is jittered per peer,
    /// like every retry of a capacity refusal
    /// (`p2p::sync::capacity_cooldown`).
    pub direct_send_retry_base: Duration,
}

impl PincEndpointConfig {
    /// The default session table: enough for a small mesh at about 23 MiB.
    pub const DEFAULT_MAX_CONNECTIONS: usize = 64;
    /// The default topic table ceiling (`MAX_TOPICS`).
    pub const DEFAULT_MAX_TOPICS: usize = Self::MAX_TOPICS;
    /// The most topics an endpoint can track, pinc's own ceiling (`1..=4096`).
    pub const MAX_TOPICS: usize = 4096;
    /// The default task table.
    pub const DEFAULT_MAX_TASKS: usize = 8192;
    /// The default block sync timeout, Go's `net.p2pblocksynctimeout`.
    pub const DEFAULT_BLOCK_SYNC_TIMEOUT: Duration = Duration::from_secs(30);
    /// The default request write timeout, as long as a reply may take.
    pub const DEFAULT_REQUEST_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
    /// The default byte budget for direct topic payloads retained by the
    /// endpoint.
    pub const DEFAULT_OUTBOUND_TOPIC_BYTES: usize = 16 * 1024 * 1024;

    /// The most sessions an endpoint can hold, pinc's own ceiling.
    pub const MAX_CONNECTIONS: usize = pinc::MAX_CONNECTIONS;

    /// Whether pinc can run a session table of `count` slots; the error
    /// names the accepted range.
    pub fn check_max_connections(count: usize) -> crate::Result<()> {
        match (1..=Self::MAX_CONNECTIONS).contains(&count) {
            true => Ok(()),
            false => Err(crate::Error::MaxConnections {
                max: Self::MAX_CONNECTIONS,
                count,
            }),
        }
    }

    /// Whether pinc can run a topic table of `count` slots; the error
    /// names the accepted range.
    pub fn check_max_topics(count: usize) -> crate::Result<()> {
        match (1..=Self::MAX_TOPICS).contains(&count) {
            true => Ok(()),
            false => Err(crate::Error::MaxTopics {
                max: Self::MAX_TOPICS,
                count,
            }),
        }
    }

    pub fn new(seed: Zeroizing<[u8; 32]>, bind: SocketAddr) -> Self {
        Self {
            seed,
            bind,
            public_addrs: Vec::new(),
            allowlist: PincAllowlistConfig::AcceptAll,
            node_identity: None,
            max_connections: Self::DEFAULT_MAX_CONNECTIONS,
            max_topics: Self::DEFAULT_MAX_TOPICS,
            max_tasks: Self::DEFAULT_MAX_TASKS,
            block_sync_timeout: Self::DEFAULT_BLOCK_SYNC_TIMEOUT,
            request_write_timeout: Self::DEFAULT_REQUEST_WRITE_TIMEOUT,
            hubs: Vec::new(),
            hub_ca: None,
            stream_protocols: Vec::new(),
            defra_protocols: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            links: None,
            outbound_topic_bytes: Self::DEFAULT_OUTBOUND_TOPIC_BYTES,
            direct_send_retry_base: p2p::sync::DEFAULT_PEER_CAPACITY_COOLDOWN_BASE,
        }
    }
}

impl std::fmt::Debug for PincEndpointConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("PincEndpointConfig");
        debug
            .field("bind", &self.bind)
            .field("public_addrs", &self.public_addrs)
            .field("allowlist", &self.allowlist)
            .field("max_connections", &self.max_connections)
            .field("max_topics", &self.max_topics)
            .field("max_tasks", &self.max_tasks)
            .field("block_sync_timeout", &self.block_sync_timeout)
            .field("request_write_timeout", &self.request_write_timeout)
            .field("outbound_topic_bytes", &self.outbound_topic_bytes)
            .field("direct_send_retry_base", &self.direct_send_retry_base)
            .field("hubs", &self.hubs)
            .field("hub_ca", &self.hub_ca)
            .field("stream_protocols", &self.stream_protocols.len());
        #[cfg(not(target_arch = "wasm32"))]
        debug.field("links", &self.links);
        debug.finish_non_exhaustive()
    }
}
