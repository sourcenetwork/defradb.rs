//! Errors shared by the P2P operation surface and its adapters.

#[cfg(feature = "pinc")]
use crate::MANAGE_UNAUTHORIZED;
use thiserror::Error;

/// P2P error categories every edge maps to its own status or code.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum P2PError {
    #[cfg(feature = "pinc")]
    #[error(transparent)]
    Network(crate::CapturedCause<p2p::Error>),
    #[error("{context}: {source}")]
    ActorToken {
        context: &'static str,
        #[source]
        source: crate::CapturedCause<identity::Error>,
    },
    #[error(transparent)]
    Worker(#[from] workers::Error),
    #[error(transparent)]
    Edge(#[from] edge::EdgeError),
    #[cfg(feature = "pinc")]
    #[error("transport error: pinc peer did not start on the network runtime: {0}")]
    PeerStart(#[source] edge::EdgeError),
    #[cfg(feature = "pinc")]
    #[error(transparent)]
    Pinc(crate::CapturedCause<defra_pinc::Error>),
    #[cfg(feature = "pinc")]
    #[error("transport error: failed to create KMS transport: {0}")]
    KmsTransport(#[source] crate::CapturedCause<p2p::Error>),
    #[error("{0}")]
    Management(String),
    #[cfg(feature = "pinc")]
    #[error("{}", MANAGE_UNAUTHORIZED)]
    ManagementDenied(#[source] crate::CapturedCause<p2p::Error>),
    #[error(transparent)]
    Peer(#[from] Box<crate::peer::Error>),
    #[cfg(feature = "pinc")]
    #[error(transparent)]
    Database(crate::CapturedCause<db::Error>),

    #[error("invalid request: {0}")]
    InvalidInput(String),

    /// The governance sweep interval is zero, so its loop would spin.
    #[error("invalid request: the governance sweep interval must be non-zero")]
    ZeroGovernanceSweepInterval,

    #[error("not found: {0}")]
    NotFound(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("unsupported operation: {0}")]
    Unsupported(String),

    #[error("transport error: {0}")]
    Transport(String),

    #[error("internal error: {0}")]
    Internal(String),
}

pub type P2PResult<T, Cause = P2PError> = std::result::Result<T, Cause>;

impl From<String> for P2PError {
    fn from(message: String) -> Self {
        Self::Internal(message)
    }
}

impl From<&str> for P2PError {
    fn from(message: &str) -> Self {
        Self::Internal(message.to_string())
    }
}

impl P2PError {
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::Unsupported(message.into())
    }
}

#[cfg(feature = "pinc")]
impl P2PError {
    pub(crate) fn invalid_input(message: impl Into<String>) -> Self {
        Self::InvalidInput(message.into())
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub(crate) fn unauthorized(message: impl Into<String>) -> Self {
        Self::Unauthorized(message.into())
    }

    pub(crate) fn transport(message: impl Into<String>) -> Self {
        Self::Transport(message.into())
    }

    pub(crate) fn persistence(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }
}

#[cfg(feature = "pinc")]
impl From<p2p::Error> for P2PError {
    fn from(source: p2p::Error) -> Self {
        Self::Network(crate::CapturedCause::new(source))
    }
}

#[cfg(feature = "pinc")]
impl From<db::Error> for P2PError {
    fn from(source: db::Error) -> Self {
        Self::Database(crate::CapturedCause::new(source))
    }
}

#[cfg(feature = "pinc")]
impl From<defra_pinc::Error> for P2PError {
    fn from(source: defra_pinc::Error) -> Self {
        Self::Pinc(crate::CapturedCause::new(source))
    }
}

impl From<crate::peer::Error> for P2PError {
    fn from(source: crate::peer::Error) -> Self {
        Self::Peer(Box::new(source))
    }
}
