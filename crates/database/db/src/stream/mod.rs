//! Client operations that are streams, run over any socket.
//!
//! Two client operations are more than one request and one reply: the
//! client-sign session ([`signing`]) and subscription delivery
//! ([`delivery`]). Each is a typed frame sequence the core drives over a
//! generic sink and stream. A surface only carries the frames on its own
//! socket: HTTP on a WebSocket and as Server-Sent Events, P2P on the
//! request's own stream.

mod closing;
pub mod delivery;
mod duplex;
pub mod signing;

pub use closing::{next_unless_closing, unless_closing};
pub use duplex::Duplex;

/// Why a frame did not cross its transport.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// The frame is larger than the transport carries in one message.
    #[error("frame exceeds the transport's message limit")]
    TooLarge,
    /// The transport failed or closed.
    #[error("connection failed: {0}")]
    Connection(String),
    /// The peer sent something that is not a frame.
    #[error("invalid frame: {0}")]
    Protocol(String),
}
