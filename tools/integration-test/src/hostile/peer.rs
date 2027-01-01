//! An in-process pinc peer that pushes the root of the fragment it is handed.
//!
//! It speaks the production transport and message types, so the receiving
//! node cannot tell it from another defra node: it holds its own endpoint key
//! and signs its PushLog envelopes with it.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use cid::Cid;
use defra_pinc::{spawn_endpoint, PeerSeeds, PincEndpointConfig, PincTransport};
use p2p::transport::{P2PTransport, PeerId, TransportEvent};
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
        Self::dial_with(p2p_addrs, None).await
    }

    /// Connect to the node and hold only `blocks`, one root and what it links
    /// to. A CAR fetch that names one of them is answered with `blocks`, one
    /// that names none with nothing, as a node that lacks a block answers.
    /// Other requests stay open until the peer drops.
    pub async fn dial_serving(p2p_addrs: &[String], blocks: Vec<(Cid, Vec<u8>)>) -> Self {
        Self::dial_with(p2p_addrs, Some(blocks)).await
    }

    async fn dial_with(p2p_addrs: &[String], blocks: Option<Vec<(Cid, Vec<u8>)>>) -> Self {
        // On loopback, where the harness binds its nodes.
        let config = PincEndpointConfig::new(
            PeerSeeds::generate().expect("seeds"),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        );
        let edge = edge::testing::edge();
        let (transport, mut events, _replicators, endpoint) = spawn_endpoint(config, edge.clone())
            .await
            .expect("endpoint spawns");

        // A held request keeps its reply stream open until the drain stops,
        // and the queue must keep moving or the endpoint stalls.
        let serving_transport = transport.clone();
        let drain = edge.spawn_service(async move {
            let mut held = Vec::new();
            while let Some(event) = events.recv().await {
                match event {
                    TransportEvent::CarFetchRequest {
                        request,
                        token: Some(token),
                        ..
                    } if blocks.is_some() => {
                        let roots = request.response_roots();
                        let car = held_car(&roots, blocks.as_deref().unwrap_or_default());
                        let _ = serving_transport.send_car_response_token(token, car).await;
                    }
                    event if held.len() < HELD_REQUESTS => held.push(event),
                    _ => {}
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

    /// This peer's own ID, in the form the node's sync status reports a
    /// pushing peer as.
    pub fn peer_id(&self) -> String {
        self.transport.local_peer_id().to_string()
    }

    /// Push the root bytes under the announced CID, which a hostile peer can lie about.
    pub async fn push_root(
        &self,
        fragment: &Fragment,
        announced: Cid,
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

/// `blocks` as a CAR when `roots` names one of them, else no bytes.
fn held_car(roots: &[Cid], blocks: &[(Cid, Vec<u8>)]) -> Vec<u8> {
    if blocks.iter().any(|(cid, _)| roots.contains(cid)) {
        encode_car(roots, blocks)
    } else {
        Vec::new()
    }
}

fn encode_car(roots: &[Cid], blocks: &[(Cid, Vec<u8>)]) -> Vec<u8> {
    use ciborium::Value;

    let roots = roots
        .iter()
        .map(|root| Value::Bytes(root.to_bytes()))
        .collect();
    let header = Value::Map(vec![
        (Value::Text("roots".into()), Value::Array(roots)),
        (Value::Text("version".into()), Value::Integer(1.into())),
    ]);
    let mut header_bytes = Vec::new();
    ciborium::into_writer(&header, &mut header_bytes).expect("CAR header encodes");

    let mut car = Vec::new();
    car::encode_varint(header_bytes.len() as u64, &mut car);
    car.extend_from_slice(&header_bytes);
    for (cid, data) in blocks {
        let mut section = cid.to_bytes();
        section.extend_from_slice(data);
        car::encode_varint(section.len() as u64, &mut car);
        car.extend_from_slice(&section);
    }
    car
}
