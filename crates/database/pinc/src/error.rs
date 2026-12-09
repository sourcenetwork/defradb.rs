use std::net::SocketAddr;
use std::path::PathBuf;

/// Errors returned by the Defra PINC transport.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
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
    #[error("connection closed")]
    ConnectionClosed {
        #[source]
        source: Option<pinc::Error>,
    },
    #[error("transport error: {0}")]
    Stream(#[source] pinc::Error),
    #[error("failed to generate a peer key: {0}")]
    GenerateSeed(#[source] crypto::Error),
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
