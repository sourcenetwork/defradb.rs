//! Peer exchange: a node hands a new peer its other peers, and the peer dials
//! them, so peers of peers connect.
//!
//! Each peer goes with the address its connection runs to, and with the signed
//! record it sent on that connection once it sent one. A node that names hubs
//! signs its record only once pinc settles it on a relay, seconds after it
//! connects, so the address is what lets peers meet at once. Neither is
//! trusted: a dial authenticates the peer's id in its handshake, and pinc
//! verifies a record before a dial uses it, so a forged address or record
//! fails that dial and nothing else.

use std::net::SocketAddr;
use std::rc::Rc;

use pinc::{Connection, Hosted, NodeId};
use serde::{Deserialize, Serialize};
use tracing::debug;

use p2p::error::Result;
use p2p::transport::TransportEvent;

use super::addr::node_to_peer_id;
use super::endpoint::Node;
use super::local_link::LinkAddr;
use super::seen_addr::{lasting, named_by, AddrSource};
use super::services::{self, MAX_SHARED_PEERS};
use super::wire;

/// One peer of a peer exchange.
#[derive(Serialize, Deserialize)]
struct SharedPeer {
    id: String,
    /// The signed record the peer sent, once it sent one.
    record: Option<Vec<u8>>,
    /// The address the sharing node's connection to the peer runs to.
    addr: Option<SocketAddr>,
}

impl<H> Node<H>
where
    H: Hosted + 'static,
{
    /// Give the peer of `connection` this node's other peers.
    pub(super) async fn share_peers(&self, connection: &Connection<H>) {
        let to = connection.remote();
        let others: Vec<(NodeId, Connection<H>, AddrSource)> = self
            .peers
            .borrow()
            .iter()
            .filter(|(peer, _)| **peer != to)
            .filter_map(|(peer, links)| {
                let link = links.first()?;
                Some((*peer, link.connection.clone(), link.source))
            })
            .take(MAX_SHARED_PEERS)
            .collect();
        let mut shared = Vec::with_capacity(others.len());
        for (peer, link, source) in others {
            let record = self.directory.get(&peer);
            let remote = link
                .stats()
                .await
                .ok()
                .and_then(|stats| stats.route)
                .map(|(_, remote)| remote)
                .filter(|remote| !LinkAddr::is_link(remote));
            // Until the record arrives the seen address goes out as it is: it
            // works now, and the receiver keeps none that comes without a record.
            let addr = match (remote, record.as_deref()) {
                (Some(remote), Some(record)) if source == AddrSource::Seen => {
                    let named = named_by(record, &peer);
                    if named.is_empty() {
                        None
                    } else {
                        lasting(remote, &named)
                    }
                }
                (remote, _) => remote,
            };
            if addr.is_some() || record.is_some() {
                shared.push(SharedPeer {
                    id: pinc::node_to_string(&peer),
                    record,
                    addr,
                });
            }
        }
        if shared.is_empty() {
            return;
        }
        let sent = async {
            let payload = wire::encode(&shared)?;
            let (mut send, mut recv) = connection
                .open_bi_tagged(services::STREAM_PEERS)
                .await
                .map_err(|e| wire::pinc_error("open peers stream", e))?;
            send.set_urgency(services::urgency_of(services::STREAM_PEERS))
                .await
                .map_err(|e| wire::pinc_error("peers urgency", e))?;
            wire::write_payload(&mut send, &payload).await?;
            send.finish()
                .await
                .map_err(|e| wire::pinc_error("finish peers", e))?;
            let _ = p2p::rt::time::timeout(std::time::Duration::from_secs(5), recv.read_to_end(16))
                .await;
            Ok::<_, p2p::error::Error>(())
        };
        if let Err(error) = sent.await {
            debug!(%error, "pinc peer exchange not delivered");
        }
    }

    /// Keep the records `payload` carries and dial each peer this node is not
    /// connected to, then tell the engine the list from `from` is done with:
    /// `PeersLearned` follows every dial it scheduled, landed or failed.
    pub(super) fn learn_peers(self: &Rc<Self>, from: &NodeId, payload: &[u8]) -> Result<()> {
        let shared: Vec<SharedPeer> = wire::decode(payload)?;
        let mut dials = Vec::new();
        for peer in shared.into_iter().take(MAX_SHARED_PEERS) {
            let Ok(node) = pinc::node_from_str(&peer.id) else {
                continue;
            };
            if self.known_or_barred(&node) {
                continue;
            }
            let with_record = peer.record.is_some();
            if let Some(record) = peer.record {
                self.directory.insert(node, record);
            }
            let direct = peer.addr.into_iter().collect();
            let dialer = Rc::clone(self);
            // A disconnect can land after this list was read and before the
            // dial does, and a peer a disconnect keeps away is dialed too:
            // pinc's access hook reads the gate at the dial and refuses it.
            dials.push(async move {
                let dialed = if with_record {
                    dialer.connection(&node, direct).await
                } else {
                    dialer.connection_at_seen(&node, direct).await
                };
                if let Err(error) = dialed {
                    debug!(peer_id = %node_to_peer_id(&node), %error, "pinc dial of an exchanged peer failed");
                }
            });
        }
        let learner = Rc::clone(self);
        let from = node_to_peer_id(from);
        self.spawn(async move {
            futures::future::join_all(dials).await;
            if learner
                .events
                .send(TransportEvent::PeersLearned { peer_id: from })
                .await
                .is_err()
            {
                debug!("Event channel closed, cannot emit PeersLearned");
            }
        });
        Ok(())
    }

    fn known_or_barred(&self, node: &NodeId) -> bool {
        *node == self.ep.id() || self.link(node).is_some() || self.ep.is_revoked(node)
    }
}
