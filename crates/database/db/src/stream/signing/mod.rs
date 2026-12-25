//! The client-sign session as a frame sequence.
//!
//! A client that keeps its own key creates one document or an array of them,
//! or updates or deletes one document, and signs every block the server
//! builds for it. The session runs:
//!
//! 1. the client sends [`ClientFrame::Start`]: the mutation and its public key;
//! 2. while the mutation runs, the server sends each [`ServerFrame::Wave`] of
//!    blocks to sign, one at a time, and the client answers it with
//!    [`ClientFrame::Signatures`];
//! 3. the server sends [`ServerFrame::Response`], and the session ends.
//!
//! [`serve`] is the server's side and [`converse`] the client's. Both run on
//! any transport that is a sink and a stream of frames; [`json`] is the frames'
//! JSON form, the one the HTTP WebSocket carries. A session ends with a
//! [`SessionEnd`]: a clean response leaves the transport open for another
//! start, which the surface admits again through [`SignedAdmission`].

mod client;
pub mod create;
pub mod delete;
mod frame;
pub mod json;
mod serve;
mod signer;
mod start;
pub mod update;
mod waves;

pub use client::{accept_response, converse, ClientSigningError, SignedGraph, SignedRequest};
pub use frame::{ClientFrame, Inbound, ServerFrame, SessionStart, WaveAnswer};
pub use serve::{
    current_lifetime, serve, session_lifetime, SessionEnd, SignedAdmission, SignedExecution,
    SESSION_TIMEOUT,
};
pub use start::{check_start, StartRefusal};
pub use waves::SigningWaveError;

#[cfg(test)]
#[path = "../../../tests/stream/signing_session.rs"]
mod session_tests;
