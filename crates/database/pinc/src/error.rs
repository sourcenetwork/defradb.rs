use std::net::SocketAddr;
use std::path::PathBuf;

/// Errors returned by the Defra PINC transport.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("{0}")]
    P2p(#[from] p2p::Error),
    /// No connection to the peer was made: the dial or the handshake failed at
    /// or before the peer. Nothing was sent.
    #[error("{0}")]
    NotConnected(#[source] p2p::Error),
    /// This node refused before it sent anything, and the peer was not asked:
    /// its connection table is full, it disconnected the peer, its own access
    /// check refused the peer, or its endpoint stopped. The error says which.
    #[error("{0}")]
    NotSent(#[source] p2p::Error),
    /// This node's endpoint had no room to run the stream, before anything was
    /// sent.
    #[error("transport error: the pinc endpoint is busy")]
    EndpointBusy,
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
    #[error("transport error: {context}: {source}")]
    PeerIdentity {
        context: &'static str,
        #[source]
        source: identity::Error,
    },
}

/// How far a request got when an error stopped its stream: what a caller may
/// conclude of whether the peer ran it. Only what is listed here as coming
/// before the peer could run anything says so; every other error, one added
/// later included, is [`Reach::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// No connection to the peer was made.
    NoConnection,
    /// This node failed before it sent anything.
    NothingSent,
    /// The peer reset or stopped the stream with this code.
    Reset(u64),
    /// The request may have reached the peer, and the peer may have run it.
    Unknown,
}

impl Error {
    /// How far the request got when this error stopped its stream. The match
    /// has no wildcard over this type: a new variant does not compile until it
    /// says what it means.
    pub fn reach(&self) -> Reach {
        match self {
            Self::NotConnected(_) => Reach::NoConnection,
            Self::NotSent(_)
            | Self::EndpointBusy
            | Self::InvalidPeerId(_)
            | Self::EmptyAddress
            | Self::InvalidAddress { .. } => Reach::NothingSent,
            Self::StreamReset { code, .. } => Reach::Reset(*code),
            Self::P2p(error) => match error {
                p2p::Error::ChannelSend | p2p::Error::RequestTooLarge { .. } => Reach::NothingSent,
                p2p::Error::StreamReset(code) => Reach::Reset(*code),
                _ => Reach::Unknown,
            },
            Self::AllowlistEntry { .. }
            | Self::TooManyHubs { .. }
            | Self::MaxConnections { .. }
            | Self::MaxTopics { .. }
            | Self::HubAddressCount { .. }
            | Self::UnknownHubScheme(_)
            | Self::HubAddress(_)
            | Self::Tls(_)
            | Self::HubCa(_)
            | Self::Random(_)
            | Self::Bind { .. }
            | Self::LocalAddress(_)
            | Self::Protocol { .. }
            | Self::Refused { .. }
            | Self::ReservedStreamCode { .. }
            | Self::StreamCodeTooLarge { .. }
            | Self::ConnectionClosed { .. }
            | Self::UnexpectedEof { .. }
            | Self::Stream(_)
            | Self::GenerateSeed(_)
            | Self::SeedIo { .. }
            | Self::SeedTask(_)
            | Self::PeerIdentity { .. } => Reach::Unknown,
        }
    }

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

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
