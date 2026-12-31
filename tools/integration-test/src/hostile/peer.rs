//! An in-process pinc peer that pushes the root of the fragment it is handed.
//!
//! It speaks the production transport and message types, so the receiving
//! node cannot tell it from another defra node: it holds its own endpoint key
//! and signs its PushLog envelopes with it.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use defra_pinc::{
    format_public_listen_addrs, spawn_endpoint, PeerSeeds, PincEndpointConfig, PincTransport,
    StreamRegistration,
};
use p2p::transport::{P2PTransport, PeerId};
use p2p::{PushLogReply, PushLogRequest};

use super::blocks::Fragment;

pub struct HostilePeer {
    transport: PincTransport,
    target: PeerId,
    _drain: edge::Service,
    _endpoint: edge::Task<()>,
}

/// The most requests the peer keeps open; later ones are dropped, which the
/// node reads as a failed reply.
const HELD_REQUESTS: usize = 64;

impl HostilePeer {
    /// Connect to the node. Every request the node sends this peer, such as
    /// a fetch for blocks it is missing, stays open and unanswered until the
    /// peer drops, so a fetch from it runs to its own timeout.
    pub async fn dial(p2p_addrs: &[String]) -> Self {
        Self::dial_serving(p2p_addrs, PeerSeeds::generate().expect("seeds"), Vec::new()).await
    }

    /// [`dial`](Self::dial) as the peer `seeds` name, serving `protocols` to
    /// the node.
    pub async fn dial_serving(
        p2p_addrs: &[String],
        seeds: PeerSeeds,
        protocols: Vec<StreamRegistration>,
    ) -> Self {
        // On loopback, where the harness binds its nodes.
        let mut config =
            PincEndpointConfig::new(seeds, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
        config.stream_protocols = protocols;
        let edge = edge::testing::edge();
        let (transport, mut events, _replicators, endpoint) = spawn_endpoint(config, edge.clone())
            .await
            .expect("endpoint spawns");

        // A held request keeps its reply stream open until the drain stops,
        // and the queue must keep moving or the endpoint stalls.
        let drain = edge.spawn_service(async move {
            let mut held = Vec::new();
            while let Some(event) = events.recv().await {
                if held.len() < HELD_REQUESTS {
                    held.push(event);
                }
            }
        });

        let mut target = None;
        let mut addrs = Vec::new();
        for p2p_addr in p2p_addrs {
            let (peer_id, peer_addrs) = transport
                .parse_dial_addr(p2p_addr)
                .expect("node address parses");
            addrs.extend(peer_addrs);
            target = Some(peer_id);
        }
        let target = target.expect("the node reports an address");
        // A dial can time out while sibling tests saturate the machine; a real
        // peer would simply redial, and connecting is not what is under test.
        let mut attempt = 1;
        loop {
            let connected = match transport.dial(&target, addrs.clone()).await {
                Ok(()) => {
                    transport
                        .poll_until_connected(&target, Duration::from_secs(15))
                        .await
                }
                Err(error) => Err(error),
            };
            match connected {
                Ok(()) => break,
                Err(error) if attempt < 5 => {
                    eprintln!("hostile peer dial attempt {attempt} failed: {error}");
                    attempt += 1;
                }
                Err(error) => panic!("hostile peer could not connect to {p2p_addrs:?}: {error}"),
            }
        }

        Self {
            transport,
            target,
            _drain: drain,
            _endpoint: endpoint,
        }
    }

    /// The peer's transport.
    pub fn transport(&self) -> &PincTransport {
        &self.transport
    }

    /// The node this peer dialed.
    pub fn target(&self) -> &PeerId {
        &self.target
    }

    /// The addresses other nodes reach this peer at.
    pub async fn addresses(&self) -> Vec<String> {
        let listening = self
            .transport
            .listen_addresses()
            .await
            .expect("the peer lists its addresses");
        format_public_listen_addrs(self.transport.local_peer_id(), &listening)
    }

    /// This peer's own ID, in the form the node's sync status reports a
    /// pushing peer as.
    pub fn peer_id(&self) -> String {
        self.transport.local_peer_id().to_string()
    }

    /// Push the root bytes under the announced CID, which a hostile peer can lie about.
    pub async fn push_root(
        &self,
        fragment: &Fragment,
        announced: cid::Cid,
        collection_id: &str,
    ) -> PushLogReply {
        let bytes = fragment
            .blocks
            .iter()
            .find(|(cid, _)| *cid == fragment.root)
            .map(|(_, bytes)| bytes.clone())
            .expect("the fragment holds its root block");
        let request = PushLogRequest::new(
            fragment.doc_id.clone(),
            announced.to_bytes().into(),
            collection_id.to_string(),
            fragment.creator.clone(),
            bytes.into(),
        );
        self.transport
            .send_two_stream_request(&self.target, request)
            .await
            .expect("the node answers the push")
    }
}
