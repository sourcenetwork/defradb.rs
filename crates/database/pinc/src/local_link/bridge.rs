//! The bridge between the host's links and the pinc endpoint, on the
//! endpoint's thread.
//!
//! It takes the host's events off their queues, keeps the link table, runs
//! each new link's handshake (`proof`): the hellos, then the opener's proof,
//! then, once that checked, the acceptor's. It hands
//! ready links' datagrams to the endpoint's I/O, tells the engine when a
//! peer comes near or goes, and dials a peer that comes near. Nothing here
//! waits on the host: its calls return at once.

use std::cell::RefCell;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;

use futures::FutureExt;
use nuclei::sync::local::mpsc;
use pinc::{Hosted, NodeId};
use rapidhash::{HashMapExt, RapidHashMap};
use tracing::debug;

use p2p::transport::TransportEvent;

use super::frame::{encode_frame, Deframer};
use super::host::{HostQueues, Inbound, LinkId, Opened, Opening, Shared, Sighting};
use super::io::{LinkIo, DATAGRAM_QUEUE};
use super::proof::{self, Handshake, Message};
use super::table::{keeps_own_link, LinkTable, Proved};
use crate::addr::node_to_peer_id;
use crate::endpoint::Node;
use crate::identity::PincIdentity;

/// One link's handshake state.
struct LinkState {
    deframer: Deframer,
    /// Whether this node opened the link: the opener proves first.
    opened: bool,
    nonce: [u8; 32],
    /// The other side's hello: its nonce and the node it named.
    hello: Option<([u8; 32], NodeId)>,
    ready: bool,
}

impl LinkState {
    /// The link's handshake, once the other side's hello came.
    fn handshake<'a>(&'a self, me: &'a NodeId) -> Option<Handshake<'a>> {
        let (their_nonce, them) = self.hello.as_ref()?;
        Some(Handshake {
            opened: self.opened,
            my_nonce: &self.nonce,
            their_nonce,
            me,
            them,
        })
    }
}

pub(crate) struct LinkBridge {
    io: Rc<LinkIo>,
    shared: Arc<Shared>,
    identity: PincIdentity,
    me: NodeId,
    states: RefCell<RapidHashMap<LinkId, LinkState>>,
    datagrams: mpsc::Sender<(Vec<u8>, SocketAddr)>,
}

impl LinkBridge {
    /// The bridge and the link half of the endpoint's I/O it shares.
    pub(crate) fn new(
        host: Arc<dyn super::LinkHost>,
        max_links: usize,
        shared: Arc<Shared>,
        identity: PincIdentity,
        v6: bool,
    ) -> (Rc<Self>, Rc<LinkIo>) {
        let me = identity.keypair().node_id();
        let (datagrams, received) = mpsc::channel(DATAGRAM_QUEUE);
        let io = Rc::new(LinkIo {
            table: RefCell::new(LinkTable::new(me, max_links)),
            host,
            datagrams: RefCell::new(received),
            v6,
        });
        let bridge = Rc::new(Self {
            io: Rc::clone(&io),
            shared,
            identity,
            me,
            states: RefCell::new(RapidHashMap::new()),
            datagrams,
        });
        (bridge, io)
    }

    /// Send a handshake message on `link`. Nothing sends it again, so a
    /// message the host does not queue would leave the handshake waiting
    /// forever: the link closes instead, and the table, looking again after
    /// the close, opens a fresh one while the device is in range.
    fn send(&self, link: LinkId, message: &Message<'_>) {
        let sent =
            encode_frame(&message.body()).is_ok_and(|framed| self.io.host.send(link, &framed));
        if !sent {
            debug!(
                link = link.0,
                "the host did not queue a local link's handshake message; closing it"
            );
            self.close(link);
        }
    }

    fn close(&self, link: LinkId) {
        self.io.host.close(link);
    }

    /// Send this node's proof on `link`.
    fn prove(&self, link: LinkId) {
        let signature = {
            let states = self.states.borrow();
            let Some(handshake) = states.get(&link).and_then(|s| s.handshake(&self.me)) else {
                return;
            };
            handshake.prove(self.identity.keypair())
        };
        match signature {
            Ok(signature) => self.send(
                link,
                &Message::Proof {
                    signature: &signature,
                },
            ),
            Err(error) => {
                debug!(link = link.0, %error, "could not sign the local link proof; closing it");
                self.close(link);
            }
        }
    }

    /// The other side's hello on `link`, naming `node`. Only the first
    /// counts. Whether the link goes on: one whose hello names this node
    /// (its own hello sent back) or, on a link this node asked for, another
    /// node than it asked for, closes before this node signs anything on it.
    fn hello(&self, link: LinkId, nonce: [u8; 32], node: NodeId) -> bool {
        let opened = {
            let states = self.states.borrow();
            match states.get(&link) {
                Some(state) if state.hello.is_none() => state.opened,
                _ => return true,
            }
        };
        if !self.io.table.borrow_mut().claimed(link, &node) {
            debug!(
                link = link.0,
                "a local link's hello names this node or another node than asked for; closing it"
            );
            self.close(link);
            return false;
        }
        if let Some(state) = self.states.borrow_mut().get_mut(&link) {
            state.hello = Some((nonce, node));
        }
        if opened {
            self.prove(link);
        }
        true
    }
}

impl<H> Node<H>
where
    H: Hosted + 'static,
{
    /// Whether this node would open a link to `peer`: its allowlist admits
    /// it, and it is not revoked or hung up on.
    fn admits_link(&self, peer: &NodeId) -> bool {
        self.allowlist.admits_inbound(peer) && self.gate.may_dial(peer)
    }

    /// Serve the host's links until the endpoint stops.
    pub(crate) async fn run_links(self: Rc<Self>, bridge: Rc<LinkBridge>, mut queues: HostQueues) {
        loop {
            futures::select_biased! {
                link = queues.closes.recv().fuse() => match link {
                    Some(link) => self.link_closed(&bridge, link).await,
                    None => return,
                },
                opened = queues.opened.recv().fuse() => match opened {
                    Some(opened) => self.link_opened(&bridge, opened),
                    None => return,
                },
                wake = queues.wakes.recv().fuse() => match wake {
                    // Cleared before the sweep below, so a link paused after
                    // it sends a wake of its own.
                    Some(()) => bridge.shared.woken(),
                    None => return,
                },
                inbound = queues.inbound.recv().fuse() => match inbound {
                    Some(inbound) => self.link_bytes(&bridge, inbound).await,
                    None => return,
                },
            }
            // After every event, so a link paused while the endpoint was busy
            // is resumed once the bytes waiting are down to RESUME_AT.
            for link in bridge.shared.unpause() {
                bridge.io.host.resume(link);
            }
            for request in bridge.shared.released() {
                bridge.io.table.borrow_mut().open_failed(request);
            }
            for (device, sighting) in bridge.shared.sightings() {
                let mut table = bridge.io.table.borrow_mut();
                match sighting {
                    Sighting::Near(hint) => table.discovered(device, hint),
                    Sighting::Gone => table.lost(device),
                }
            }
            self.pump_links(&bridge);
        }
    }

    fn pump_links(&self, bridge: &LinkBridge) {
        let asked = bridge
            .io
            .table
            .borrow_mut()
            .pump(|peer| self.admits_link(peer));
        for (request, device) in asked {
            bridge.io.host.open(request, device);
        }
    }

    fn link_opened(&self, bridge: &LinkBridge, Opened { opening, link }: Opened) {
        // The host reported the link closed before the endpoint took it: its
        // close is queued or already handled and retires it, so the table
        // never holds it. A handle is never reused, so it cannot be live
        // again. The request it answered is released to be asked again.
        if !bridge.shared.is_live(link) {
            if let Opening::Asked(request) = opening {
                bridge.io.table.borrow_mut().open_failed(request);
            }
            return;
        }
        let added = bridge.io.table.borrow_mut().opened(opening, link);
        let Some(nonce) = added.and(proof::nonce()) else {
            bridge.close(link);
            return;
        };
        bridge.states.borrow_mut().insert(
            link,
            LinkState {
                deframer: Deframer::default(),
                opened: matches!(opening, Opening::Asked(_)),
                nonce,
                hello: None,
                ready: false,
            },
        );
        bridge.send(
            link,
            &Message::Hello {
                nonce,
                node: bridge.me,
            },
        );
    }

    async fn link_bytes(self: &Rc<Self>, bridge: &Rc<LinkBridge>, inbound: Inbound) {
        bridge.shared.taken(inbound.bytes.len());
        let link = inbound.link;
        let mut bodies = Vec::new();
        let pushed = {
            let mut states = bridge.states.borrow_mut();
            let Some(state) = states.get_mut(&link) else {
                return;
            };
            state
                .deframer
                .push(&inbound.bytes, |body| bodies.push(body.to_vec()))
        };
        if pushed.is_err() {
            debug!(
                link = link.0,
                "a local link sent a broken frame; closing it"
            );
            bridge.close(link);
            return;
        }
        for body in bodies {
            match Message::parse(&body) {
                Some(Message::Datagram(datagram)) => {
                    let ready = bridge
                        .states
                        .borrow()
                        .get(&link)
                        .is_some_and(|state| state.ready);
                    let addr = bridge
                        .io
                        .table
                        .borrow()
                        .entry(link)
                        .map(|entry| entry.addr.to_socket(bridge.io.v6));
                    if let (true, Some(addr)) = (ready, addr) {
                        let _ = bridge.datagrams.try_send((datagram.to_vec(), addr));
                    }
                }
                Some(Message::Hello { nonce, node }) => {
                    if !bridge.hello(link, nonce, node) {
                        return;
                    }
                }
                Some(Message::Proof { signature }) => {
                    let checked = {
                        let states = bridge.states.borrow();
                        match states.get(&link) {
                            Some(state) if state.ready => continue,
                            Some(state) => state
                                .handshake(&bridge.me)
                                .and_then(|handshake| handshake.check(signature)),
                            None => None,
                        }
                    };
                    let Some(peer) = checked else {
                        debug!(
                            link = link.0,
                            "a local link's identity proof failed; closing it"
                        );
                        bridge.close(link);
                        return;
                    };
                    self.link_proved(bridge, link, peer).await;
                }
                None => {
                    debug!(
                        link = link.0,
                        "a local link sent a malformed message; closing it"
                    );
                    bridge.close(link);
                    return;
                }
            }
        }
    }

    async fn link_proved(self: &Rc<Self>, bridge: &Rc<LinkBridge>, link: LinkId, peer: NodeId) {
        let near_before = bridge.io.table.borrow().ready_addr(&peer).is_some();
        let outcome = bridge
            .io
            .table
            .borrow_mut()
            .proved(link, peer, |peer| self.admits_link(peer));
        match outcome {
            Proved::Ready | Proved::ReadyOver(_) => {
                if let Proved::ReadyOver(rival) = outcome {
                    // The rival gave its address up: what it still carries
                    // until the host closes it would reach pinc from an
                    // address pinc has no path to the peer at.
                    if let Some(state) = bridge.states.borrow_mut().get_mut(&rival) {
                        state.ready = false;
                    }
                    bridge.close(rival);
                }
                let accepted = bridge
                    .states
                    .borrow_mut()
                    .get_mut(&link)
                    .is_some_and(|state| {
                        state.ready = true;
                        !state.opened
                    });
                // The acceptor proves itself only now that the opener's
                // proof checked and the table took the link, so it signs
                // nothing for a device that has proved nothing.
                if accepted {
                    bridge.prove(link);
                }
                let Some(addr) = bridge
                    .io
                    .table
                    .borrow()
                    .entry(link)
                    .map(|entry| entry.addr.to_socket(bridge.io.v6))
                else {
                    return;
                };
                // A link that replaces another keeps its address, which pinc
                // already reaches the peer at.
                if near_before {
                    return;
                }
                self.ep.add_address(peer, addr);
                let _ = self
                    .events
                    .send(TransportEvent::PeerLinkUp(node_to_peer_id(&peer)))
                    .await;
                if keeps_own_link(&bridge.me, &peer) {
                    let dialer = Rc::clone(self);
                    self.spawn(async move {
                        if let Err(error) = dialer.connection(&peer, vec![addr]).await {
                            debug!(%error, "dial over a local link failed");
                        }
                    });
                }
            }
            Proved::Rival | Proved::Liar | Proved::Refused => bridge.close(link),
        }
    }

    async fn link_closed(&self, bridge: &LinkBridge, link: LinkId) {
        bridge.shared.retired();
        bridge.states.borrow_mut().remove(&link);
        let entry = bridge.io.table.borrow_mut().closed(link);
        let Some(peer) = entry.and_then(|entry| entry.peer) else {
            return;
        };
        if bridge.io.table.borrow().ready_addr(&peer).is_none() {
            let _ = self
                .events
                .send(TransportEvent::PeerLinkDown(node_to_peer_id(&peer)))
                .await;
        }
    }
}
