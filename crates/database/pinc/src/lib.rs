//! DefraDB's P2P transport: a node over a pinc endpoint.
//!
//! Built on pinc's async facade (`sourcenetwork/pinc`), native only. It
//! carries what DefraDB needs: a hybrid identity derived from the shared Ed25519 seed, dial by
//! address or by a peer id seen before, every request service with its reply
//! on the request's own stream, CAR sync, urgency by service class, admission
//! and revocation, path info, `network_change`, peer exchange (peers of a peer
//! connect), and topic pubsub (gossip head hints and the raw topics KMS uses)
//! through the hubs the node names.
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
//! - Topics run through pinc hubs ([`spawn_hub`] runs one); what reaches the
//!   engine is modeled in `proofs/tla/PincTopicDelivery.tla`.

#![cfg(not(target_arch = "wasm32"))]

mod addr;
mod admission;
mod admission_probe;
mod carrier_stream;
mod command;
mod config;
mod direct_push;
mod directory;
mod disconnect_gate;
mod endpoint;
mod error;
mod exchange;
mod fetch_stats;
mod hub;
mod hub_carrier;
mod hub_members;
mod hub_ticket;
mod identity;
mod inbound_budget;
mod local_link;
mod node_carrier;
mod protocol_stream;
mod reply_table;
mod requests;
mod seed;
mod serve;
mod services;
mod stream_open;
mod stream_protocols;
mod token;
mod topics;
mod transport;
mod wire;

#[cfg(test)]
mod tests;

pub use addr::{
    best_shareable_public_addr, canonical_peer_id, format_public_listen_addrs,
    parse_canonical_peer_id, parse_public_peer_addr,
};
pub use admission::{check_allowed_peer, AdmissionAuthority};
pub use config::{PincAllowlistConfig, PincEndpointConfig};
pub use endpoint::spawn_endpoint;
pub use error::{Error, Result};
pub use hub::{spawn_hub, HubConfig};
pub use hub_members::{hub_member_count, HubRefusals, MAX_COUNTED_PEERS};
pub use hub_ticket::{check_hub_count, check_hub_tickets};
pub use identity::peer_id_from_seed;
pub use inbound_budget::peer_share_bytes;
/// An in-memory radio for tests of local links.
#[cfg(any(test, feature = "testing"))]
pub use local_link::memory::{MemoryHost, MemoryRadio, RADIO_NODES};
pub use local_link::{
    DeviceToken, LinkAddr, LinkConfig, LinkHost, LinkId, LinkPort, LinkRequest, LocalLinks,
    Received,
};
pub use protocol_stream::{ProtocolRecvStream, ProtocolSendStream, RESET_CANCELLED, STOP_HANDLED};
pub use seed::{generate_seed, load_or_generate_seed};
pub use serve::{RESET_BUSY, RESET_MESSAGE_TOO_LARGE, RESET_STALLED, RESET_UNKNOWN_SERVICE};
pub use services::{Priority, ALPN_MUX};
pub use stream_protocols::{
    InboundStream, ProtocolRequest, StreamHandler, StreamProtocol, StreamRegistration,
    MAX_STREAM_DEADLINE, RESERVED_TAG_PREFIX,
};
pub use token::PincResponseToken;
pub use topics::PublishStats;
pub use transport::{PincPeerIdentityResolver, PincTransport};

#[cfg(feature = "testing")]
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
pub type PincSyncCoordinator<B> = p2p::SyncCoordinator<B, PincTransport>;
