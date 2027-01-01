use std::net::SocketAddr;
use std::path::PathBuf;

/// Errors returned by the Defra PINC transport.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Only for a protocol that asks for it
    /// ([`StreamProtocol::ends_on_newer_connection`](crate::StreamProtocol::ends_on_newer_connection)).
    #[error("the peer has a newer connection")]
    NewerConnection,
    #[error("{0}")]
    P2p(#[from] p2p::Error),
    #[error("invalid peer ID: invalid pinc peer ID: {0}")]
    InvalidPeerId(#[source] pinc::Error),
    #[error("invalid peer ID: empty pinc address")]
    EmptyAddress,
    #[error("invalid peer ID: invalid pinc address {address:?}: {source}")]
    InvalidAddress {
        address: String,
        #[source]
        source: pinc::Error,
    },
    /// `entry` names the list: `pinc allowlist entry`, `pinc hub member`.
    #[error("invalid {entry} {id}: {source}")]
    AllowlistEntry {
        entry: &'static str,
        id: String,
        #[source]
        source: pinc::Error,
    },
    #[error("a pinc node names at most {max} hubs, not {count}")]
    TooManyHubs { max: usize, count: usize },
    #[error("the pinc connection limit must be between 1 and {max}, not {count}")]
    MaxConnections { max: usize, count: usize },
    #[error("the pinc topic limit must be between 1 and {max}, not {count}")]
    MaxTopics { max: usize, count: usize },
    #[error(
        "pinc hub {ticket} names {count} addresses: a hub is named by one, its UDP socket or a stream carrier"
    )]
    HubAddressCount { ticket: String, count: usize },
    #[error(
        "pinc hub {0} names an address this node does not speak: a hub is <ip>:<port>, tcp://<ip>:<port>, ws://<ip>:<port> or wss://<ip>:<port>"
    )]
    UnknownHubScheme(String),
    #[error("pinc hub {0} has no <ip>:<port> address")]
    HubAddress(String),
    #[error("invalid TLS configuration: {0}")]
    Tls(String),
    #[error("a pinc hub certificate the node trusts could not be read: {0}")]
    HubCa(String),
    #[error("no randomness for a WebSocket key: {0}")]
    Random(String),
    #[error("transport error: failed to bind {socket} {address}: {source}")]
    Bind {
        socket: &'static str,
        address: SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("transport error: pinc socket has no address: {0}")]
    LocalAddress(#[source] std::io::Error),
    #[error("transport error: {context}: {detail}{source}")]
    Protocol {
        context: &'static str,
        detail: &'static str,
        #[source]
        source: pinc::Error,
    },
    #[error("unauthorized: {context}: {source}")]
    Refused {
        context: &'static str,
        #[source]
        source: pinc::Error,
    },
    #[error("stream reset by the peer with code {code}")]
    StreamReset {
        code: u64,
        #[source]
        source: pinc::Error,
    },
    #[error("stream code {code} is reserved; application codes start at {min}")]
    ReservedStreamCode { code: u64, min: u64 },
    #[error("stream code {code} is too large; application codes end at {max}")]
    StreamCodeTooLarge { code: u64, max: u64 },
    #[error("connection closed")]
    ConnectionClosed {
        #[source]
        source: Option<pinc::Error>,
    },
    /// The stream ended before a requested number of bytes arrived.
    #[error("unexpected end of stream after {received} of {expected} bytes")]
    UnexpectedEof { expected: usize, received: usize },
    #[error("transport error: {0}")]
    Stream(#[source] pinc::Error),
    #[error("failed to generate a peer key: {0}")]
    GenerateSeed(#[source] crypto::Error),
    #[cfg(not(target_arch = "wasm32"))]
    #[error("peer key file task failed: {0}")]
    SeedTask(#[source] edge::EdgeError),
    #[error("{operation} '{}': {source}", path.display())]
    SeedIo {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Prolly(#[from] prolly::Error),
    /// A pull's peer gave no answer the opener can take: none in time, or
    /// one that is not signed by it or not well formed, a node that fails the
    /// walk's checks included (`cause`). Ask the next peer.
    #[error("prolly pull from {peer} got no answer: {reason}")]
    PullUnanswered {
        peer: String,
        reason: String,
        #[source]
        cause: Option<prolly::Error>,
    },
    /// A pull's peer does not hold a node of the tree it offered.
    #[error("prolly pull from {peer}: the peer does not hold node {hash} of the tree it offered")]
    PullNodeMissing { peer: String, hash: String },
    #[error("transport error: {context}: {source}")]
    PeerIdentity {
        context: &'static str,
        #[source]
        source: identity::Error,
    },
}

impl Error {
    pub(super) fn protocol(context: &'static str, source: pinc::Error) -> Self {
        match source.kind() {
            pinc::ErrorKind::Stopped(code) | pinc::ErrorKind::Reset(code) => {
                Self::StreamReset { code, source }
            }
            pinc::ErrorKind::Refused => Self::Refused { context, source },
            kind => Self::Protocol {
                context,
                detail: match kind {
                    pinc::ErrorKind::Closed { .. } | pinc::ErrorKind::Shutdown => {
                        "connection closed: "
                    }
                    pinc::ErrorKind::TimedOut => "timed out: ",
                    _ => "",
                },
                source,
            },
        }
    }
}

/// A fallible operation on the PINC transport.
pub type Result<T, E = Error> = std::result::Result<T, E>;
