//! DefraDB's P2P transport: a node over a pinc endpoint.
//!
//! Built on pinc's async facade (`sourcenetwork/pinc`). It carries what
//! DefraDB needs: a hybrid identity from two independent stored seeds, dial
//! by address or by a peer id seen before, every request service with its reply
//! on the request's own stream, CAR sync, urgency by service class, admission
//! and revocation, path info, `network_change`, peer exchange (peers of a peer
//! connect), local links to nearby devices, and topic pubsub (gossip head
//! hints and the raw topics KMS uses) through the hubs the node names, or
//! directly between connected peers when it names none.
//!
//! One part is transport independent and builds for wasm32 as it does
//! natively: address text, the hybrid identity, configuration, the
//! command queue, the service classes and their urgency, the stream tags and
//! registrations, the reply table, admission, the disconnect gate, the fetch
//! statistics, the inbound budget and the wire format. A browser carrier drives
//! those over its own carrier. What is native only is the endpoint and
//! everything that owns pinc state: the hub and its WebSocket and TCP carriers,
//! the carrier itself (a nuclei UDP socket or TLS stream), the admission probe,
//! local links to nearby devices, the request and serve paths, peer exchange,
//! the seed file and topics.
//!
//! # Shape
//!
//! - [`PincTransport`] is the `Clone + Send + Sync` facade the engine holds.
//!   It reaches the endpoint over one bounded command queue.
//! - The endpoint task owns the pinc endpoint, which is `!Send`: it runs on
//!   one edge thread ([`edge::Edge::spawn_pinned`]) over a nuclei UDP socket,
//!   with every connection and stream task local to that thread. It never
//!   enters `edge::compat`, and nothing here touches tokio.
//! - An inbound request hands the engine a [`PincResponseToken`]: a `Send`
//!   id the endpoint maps to the request's `!Send` send stream. The bridge is
//!   modeled in `proofs/tla/PincReplyBridge.tla` and its table proved in
//!   `proofs/lean/PincReplyTable`.
//! - Topics run through pinc hubs (`spawn_hub`, gated behind the `hub`
//!   feature, runs one) or directly between connected peers; what reaches the
//!   engine is modeled in `proofs/tla/PincTopicDelivery.tla`.
//!
//! # Lints
//!
//! No carrier ships in this crate yet, so on wasm32 the core the native
//! endpoint alone calls reads as dead. `dead_code` is expected there and only
//! there: natively every item below has its caller, so the expectation failing
//! is itself the signal that a carrier has landed or that real dead code has
//! appeared.
#![cfg_attr(
    target_arch = "wasm32",
    expect(dead_code, reason = "the native endpoint is the only caller so far")
)]

// The transport-independent core: what a carrier drives. Public items are
// re-exported below; the modules themselves stay inside the crate.
pub(crate) mod addr;
pub(crate) mod admission;
pub mod command;
pub mod config;
pub mod directory;
pub mod disconnect_gate;
pub mod error;
pub mod fetch_stats;
pub mod identity;
pub(crate) mod inbound_budget;
pub mod message_signer;
pub mod protocol_stream;
pub mod reply_table;
pub(crate) mod seen_addr;
pub mod services;
pub mod stream_protocols;
pub mod token;
pub(crate) mod wire;

// The endpoint, the hub and the paths that own pinc state: native only, they
// run on a nuclei UDP socket.
#[cfg(not(target_arch = "wasm32"))]
mod admission_probe;
#[cfg(not(target_arch = "wasm32"))]
mod carrier_stream;
#[cfg(not(target_arch = "wasm32"))]
mod direct_push;
#[cfg(not(target_arch = "wasm32"))]
mod endpoint;
#[cfg(not(target_arch = "wasm32"))]
mod exchange;
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "hub")))]
mod hub;
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "hub")))]
mod hub_carrier;
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "hub")))]
mod hub_members;
#[cfg(not(target_arch = "wasm32"))]
mod hub_ticket;
#[cfg(not(target_arch = "wasm32"))]
mod local_link;
#[cfg(not(target_arch = "wasm32"))]
mod node_carrier;
#[cfg(not(target_arch = "wasm32"))]
pub mod prolly_pull;
#[cfg(not(target_arch = "wasm32"))]
mod requests;
mod seed;
#[cfg(not(target_arch = "wasm32"))]
mod serve;
#[cfg(not(target_arch = "wasm32"))]
mod stream_open;
#[cfg(not(target_arch = "wasm32"))]
mod topics;
#[cfg(not(target_arch = "wasm32"))]
mod transport;
#[cfg(not(target_arch = "wasm32"))]
mod udp_ports;

// The core's tests are the same tests in a browser, run there by
// `wasm-bindgen-test`; natively `cargo test` runs them as usual. One test
// binary for both, so no test can pass in one place and not the other. The
// default runner (node) is enough: the core reads no DOM.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

pub use admission::{check_allowed_peer, AdmissionAuthority};
pub use config::{PincAllowlistConfig, PincEndpointConfig};
pub use error::{Error, Result};
pub use identity::peer_id_from_seeds;
pub use inbound_budget::peer_share_bytes;
pub use message_signer::{verify_signed, MessageSigner};
pub use p2p::transport::PeerId;
pub use protocol_stream::{
    ProtocolRecvStream, ProtocolSendStream, APP_CODE_MAX, APP_CODE_MIN, RESET_CANCELLED,
    STOP_HANDLED,
};
pub use services::{Priority, ALPN_MUX, STREAM_PIECES};
pub use stream_protocols::{
    InboundStream, ProtocolRequest, StreamHandler, StreamProtocol, StreamRegistration,
    DEFAULT_MAX_STREAMS_PER_PEER, MAX_STREAMS_PER_CONNECTION, MAX_STREAM_DEADLINE,
    RESERVED_TAG_PREFIX,
};
pub use token::PincResponseToken;

#[cfg(not(target_arch = "wasm32"))]
pub use addr::{
    best_shareable_public_addr, canonical_peer_id, format_public_listen_addrs,
    parse_canonical_peer_id, parse_public_peer_addr,
};
#[cfg(not(target_arch = "wasm32"))]
pub use endpoint::spawn_endpoint;
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "hub")))]
pub use hub::{spawn_hub, HubConfig};
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "hub")))]
pub use hub_members::{hub_member_count, HubRefusals, MAX_COUNTED_PEERS};
#[cfg(not(target_arch = "wasm32"))]
pub use hub_ticket::{check_hub_count, check_hub_tickets};
/// An in-memory radio for tests of local links.
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "testing")))]
pub use local_link::memory::{MemoryHost, MemoryRadio, RADIO_NODES};
#[cfg(not(target_arch = "wasm32"))]
pub use local_link::{
    DeviceToken, LinkAddr, LinkConfig, LinkHost, LinkId, LinkPort, LinkRequest, LocalLinks,
    Received,
};
#[cfg(not(target_arch = "wasm32"))]
pub use seed::load_or_generate_seeds;
pub use seed::{generate_ed25519_seed, generate_ml_dsa_seed, PeerSeeds};
#[cfg(not(target_arch = "wasm32"))]
pub use serve::{RESET_BUSY, RESET_MESSAGE_TOO_LARGE, RESET_STALLED, RESET_UNKNOWN_SERVICE};
#[cfg(not(target_arch = "wasm32"))]
pub use topics::PublishStats;
#[cfg(not(target_arch = "wasm32"))]
pub use transport::{PincPeerIdentityResolver, PincTransport};

#[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
#[doc(hidden)]
pub fn verify_signed_sender_for_testing<M>(
    peer_id: &p2p::transport::PeerId,
    msg: &mut M,
) -> Result<()>
where
    M: p2p::message::Message + serde::Serialize,
{
    serve::verify_signed_sender(peer_id, msg).map_err(Error::from)
}

/// The sync coordinator over the pinc transport.
#[cfg(not(target_arch = "wasm32"))]
pub type PincSyncCoordinator = p2p::SyncCoordinator;
