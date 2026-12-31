//! The endpoint's UDP sockets: the listening one and the spare a dead flow moves to.
//!
//! A network can lose every packet of one flow, the same two addresses and
//! ports on both sides, while other ports between the machines work. A run of
//! dials to a peer that never answers flips the peer's dialed addresses to a
//! second local port, so the next dial leaves from a flow the network still
//! carries. A datagram that arrives from an address answers from the socket it
//! arrived on, so both sides follow.
//!
//! What the node advertises stays the listening address; the spare is never
//! written into the peer's address book.

use std::cell::{Cell, RefCell};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::rc::Rc;

use futures::FutureExt;
use nuclei::sync::Notify;
use rapidhash::RapidHashMap;
use tracing::{info, warn};

/// How many remote addresses and peers the map remembers; past that the oldest is dropped.
const REMOTES_MAX: usize = 1024;

/// Which local socket a remote address is reached from, and heard on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Which {
    Listening,
    Spare,
}

impl Which {
    fn other(self) -> Self {
        match self {
            Self::Listening => Self::Spare,
            Self::Spare => Self::Listening,
        }
    }
}

/// The outcome of one dial to a peer that ended without any answer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DialMiss {
    /// Dials in a row to this peer that ended without an answer.
    pub(crate) count: u32,
    /// Whether this dial flipped the addresses to the other socket.
    pub(crate) flip: bool,
    /// The socket the addresses are dialed from after this dial.
    pub(crate) which: Which,
}

/// One remote address: the local socket it is reached from and heard on.
struct Route {
    /// The socket the address is reached from: the one a datagram arrived on,
    /// or the one a flip named.
    which: Which,
    /// The peer last dialed at this address, for the log lines.
    peer: Option<Box<str>>,
    stamp: u64,
}

struct PeerState {
    /// Dials in a row that ended without an answer.
    missed: u32,
    stamp: u64,
}

/// Remote addresses to the socket they are reached from, and per-peer runs of
/// unanswered dials.
///
/// Plain data on the endpoint's one thread.
#[derive(Default)]
pub(crate) struct PortMap {
    routes: RapidHashMap<SocketAddr, Route>,
    peers: RapidHashMap<Box<str>, PeerState>,
    stamp: u64,
}

impl PortMap {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The socket that sends to `remote`; the listening one unless the map says otherwise.
    pub(crate) fn which(&self, remote: SocketAddr) -> Which {
        self.routes
            .get(&remote)
            .map_or(Which::Listening, |route| route.which)
    }

    /// The peer last dialed at `remote`, if any.
    #[cfg(test)]
    pub(crate) fn peer_at(&self, remote: SocketAddr) -> Option<&str> {
        self.routes
            .get(&remote)
            .and_then(|route| route.peer.as_deref())
    }

    /// The unanswered dials to `peer` in a row.
    #[cfg(test)]
    pub(crate) fn missed(&self, peer: &str) -> u32 {
        self.peers.get(peer).map_or(0, |state| state.missed)
    }

    /// A datagram arrived from `remote` on `which`: answers leave from there.
    /// The listening socket is the default, so an arrival on it only changes
    /// an address the map already holds. The run of unanswered dials goes on:
    /// only the outcome of a dial ends it.
    pub(crate) fn arrive(&mut self, remote: SocketAddr, which: Which) {
        if which == Which::Listening && !self.routes.contains_key(&remote) {
            return;
        }
        let stamp = self.next_stamp();
        self.touch(remote, stamp).which = which;
    }

    /// A dial to `peer` at `remotes` ended without an answer. The second,
    /// fourth and every further even one flips those addresses to the other
    /// socket; no other address moves.
    pub(crate) fn dial_missed(&mut self, peer: &str, remotes: &[SocketAddr]) -> DialMiss {
        let stamp = self.next_stamp();
        if !self.peers.contains_key(peer) && self.peers.len() >= REMOTES_MAX {
            self.drop_oldest_peer();
        }
        let state = self
            .peers
            .entry(peer.into())
            .or_insert(PeerState { missed: 0, stamp });
        state.missed = state.missed.saturating_add(1);
        state.stamp = stamp;
        let count = state.missed;
        let flip = count > 0 && count.is_multiple_of(2);
        let mut which = Which::Listening;
        for remote in remotes {
            let route = self.touch(*remote, stamp);
            route.peer = Some(peer.into());
            if flip {
                route.which = route.which.other();
            }
            which = route.which;
        }
        DialMiss { count, flip, which }
    }

    /// `peer` answered: the run of unanswered dials ends, and the count it
    /// ended is returned. A refusal is an answer.
    pub(crate) fn dial_answered(&mut self, peer: &str) -> u32 {
        let Some(state) = self.peers.get_mut(peer) else {
            return 0;
        };
        std::mem::take(&mut state.missed)
    }

    /// `peer` was seen at `remote`.
    pub(crate) fn remember(&mut self, peer: &str, remote: SocketAddr) {
        let stamp = self.next_stamp();
        let route = self.touch(remote, stamp);
        route.peer = Some(peer.into());
    }

    /// Move `remote` to the spare socket without waiting for two unanswered
    /// dials.
    #[cfg(test)]
    pub(crate) fn move_to_spare(&mut self, remote: SocketAddr) {
        let stamp = self.next_stamp();
        self.touch(remote, stamp).which = Which::Spare;
    }

    /// The addresses known for `peer`, oldest first.
    pub(crate) fn remotes_of(&self, peer: &str) -> Vec<SocketAddr> {
        let mut known: Vec<(u64, SocketAddr)> = self
            .routes
            .iter()
            .filter(|(_, route)| route.peer.as_deref() == Some(peer))
            .map(|(addr, route)| (route.stamp, *addr))
            .collect();
        known.sort_unstable_by_key(|(stamp, _)| *stamp);
        known.into_iter().map(|(_, addr)| addr).collect()
    }

    fn next_stamp(&mut self) -> u64 {
        let stamp = self.stamp;
        self.stamp = self.stamp.wrapping_add(1);
        stamp
    }

    /// The route of `remote`, made if it is new; the oldest goes when the map is full.
    fn touch(&mut self, remote: SocketAddr, stamp: u64) -> &mut Route {
        if !self.routes.contains_key(&remote) && self.routes.len() >= REMOTES_MAX {
            let oldest = self
                .routes
                .iter()
                .min_by_key(|(_, route)| route.stamp)
                .map(|(addr, _)| *addr);
            if let Some(oldest) = oldest {
                self.routes.remove(&oldest);
            }
        }
        let route = self.routes.entry(remote).or_insert(Route {
            which: Which::Listening,
            peer: None,
            stamp,
        });
        route.stamp = stamp;
        route
    }

    /// Forget the least recently dialed peer past the bound.
    fn drop_oldest_peer(&mut self) {
        let oldest = self
            .peers
            .iter()
            .min_by_key(|(_, state)| state.stamp)
            .map(|(peer, _)| peer.clone());
        if let Some(oldest) = oldest {
            self.peers.remove(&oldest);
        }
    }
}

/// The node's UDP sockets and the map that picks between them.
pub(crate) struct UdpPorts {
    listening: Rc<nuclei::Handle<UdpSocket>>,
    spare: RefCell<Option<Rc<nuclei::Handle<UdpSocket>>>>,
    routes: RefCell<PortMap>,
    /// The spare's own buffer: the two reads cannot borrow the caller's one.
    spare_buf: RefCell<Vec<u8>>,
    /// Whether the next read looks at the spare's socket first.
    spare_first: Cell<bool>,
    opened: Notify,
    open_tried: Cell<bool>,
    warned: Cell<bool>,
}

impl UdpPorts {
    pub(crate) fn new(listening: Rc<nuclei::Handle<UdpSocket>>) -> Rc<Self> {
        Rc::new(Self {
            listening,
            spare: RefCell::new(None),
            routes: RefCell::new(PortMap::new()),
            spare_buf: RefCell::new(Vec::new()),
            spare_first: Cell::new(false),
            opened: Notify::new(),
            open_tried: Cell::new(false),
            warned: Cell::new(false),
        })
    }

    /// A dial to `peer`, known at `remotes`, ended without any answer.
    pub(crate) async fn dial_missed(&self, peer: &str, remotes: &[SocketAddr]) {
        let miss = self.routes.borrow_mut().dial_missed(peer, remotes);
        if !miss.flip {
            return;
        }
        // The spare opens at the first flip, not at start.
        let Some(spare) = self.spare().await else {
            return;
        };
        let socket = match miss.which {
            Which::Spare => spare,
            Which::Listening => Rc::clone(&self.listening),
        };
        let port = socket.local_addr().map_or(0, |addr| addr.port());
        info!(
            peer,
            unanswered = miss.count,
            port,
            "dialing the peer from the other local port"
        );
    }

    /// `peer` was seen at `remote`: remember it so a flip of the peer's
    /// addresses can name it.
    pub(crate) fn remember(&self, peer: &str, remote: SocketAddr) {
        self.routes.borrow_mut().remember(peer, remote);
    }

    /// The addresses the map knows for `peer`.
    pub(crate) fn remotes_of(&self, peer: &str) -> Vec<SocketAddr> {
        self.routes.borrow().remotes_of(peer)
    }

    /// Send to `remote` from the spare socket, as a flipped dial does.
    #[cfg(test)]
    pub(crate) async fn move_to_spare(&self, peer: &str, remote: SocketAddr) {
        let _ = self.spare().await;
        let mut routes = self.routes.borrow_mut();
        routes.remember(peer, remote);
        routes.move_to_spare(remote);
    }

    /// `peer` answered, or refused: the run of unanswered dials ends. A refusal
    /// is an answer.
    pub(crate) fn dial_answered(&self, peer: &str) {
        let missed = self.routes.borrow_mut().dial_answered(peer);
        if missed == 0 {
            return;
        }
        let port = self.answered_port(peer);
        info!(
            peer,
            unanswered = missed,
            port,
            "the peer answered on the local port it is dialed from"
        );
    }

    /// The spare socket, opened on a free port of the listening socket's address
    /// family and IP. A failure is warned once; the node goes on listening.
    pub(crate) async fn spare(&self) -> Option<Rc<nuclei::Handle<UdpSocket>>> {
        if let Some(spare) = self.spare.borrow().clone() {
            return Some(spare);
        }
        if self.open_tried.replace(true) {
            return None;
        }
        let Ok(ip) = self.listening.local_addr().map(|addr| addr.ip()) else {
            return None;
        };
        match bind_spare(ip).await {
            Ok(spare) => {
                *self.spare.borrow_mut() = Some(Rc::clone(&spare));
                // A pending recv watches the listening socket alone: wake it.
                self.opened.notify_one();
                Some(spare)
            }
            Err(error) => {
                if !self.warned.replace(true) {
                    warn!(%error, "cannot open a second local port; dialing from the listening one");
                }
                None
            }
        }
    }

    /// The next datagram and its remote address, from either socket.
    pub(crate) async fn recv(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        loop {
            let Some(spare) = self.spare.borrow().clone() else {
                // One socket, and a wake when the spare opens. A pending socket
                // read loses nothing when its future is dropped.
                let listening = self.listening.recv_from(&mut *buf).fuse();
                let opened = self.opened.notified().fuse();
                futures::pin_mut!(listening, opened);
                futures::select_biased! {
                    received = listening => {
                        let (n, from) = received?;
                        self.note(from, Which::Listening);
                        return Ok((n, from));
                    }
                    () = opened => continue,
                }
            };
            // The spare reads into its own buffer, taken out for the read and
            // put back after it: no borrow is held across the await. A pending
            // socket read loses nothing when its future is dropped.
            let mut spare_buf = self.spare_buf.take();
            let want = buf.len();
            if spare_buf.len() < want {
                spare_buf.resize(want, 0);
            }
            // Whichever socket is looked at first on this call changes each
            // call, so a busy listening socket cannot starve the spare.
            let spare_first = self.spare_first.replace(!self.spare_first.get());
            let picked = {
                let listening = self.listening.recv_from(&mut *buf).fuse();
                let spare_read = spare.recv_from(&mut spare_buf[..want]).fuse();
                futures::pin_mut!(listening, spare_read);
                if spare_first {
                    futures::select_biased! {
                        received = spare_read => read_outcome(received, Which::Spare),
                        received = listening => read_outcome(received, Which::Listening),
                    }
                } else {
                    futures::select_biased! {
                        received = listening => read_outcome(received, Which::Listening),
                        received = spare_read => read_outcome(received, Which::Spare),
                    }
                }
            };
            let (n, from, which) = match picked {
                Ok(read) => read,
                Err(error) => {
                    self.spare_buf.replace(spare_buf);
                    return Err(error);
                }
            };
            if which == Which::Spare {
                buf[..n].copy_from_slice(&spare_buf[..n]);
            }
            self.spare_buf.replace(spare_buf);
            self.note(from, which);
            return Ok((n, from));
        }
    }

    /// One datagram to `to`, from the socket the map names, the listening one by default.
    pub(crate) async fn send(&self, datagram: &[u8], to: SocketAddr) -> std::io::Result<usize> {
        let socket = match self.routes.borrow().which(to) {
            Which::Spare => self
                .spare
                .borrow()
                .clone()
                .unwrap_or_else(|| Rc::clone(&self.listening)),
            Which::Listening => Rc::clone(&self.listening),
        };
        socket.send_to(datagram, to).await?;
        Ok(datagram.len())
    }

    /// A datagram arrived from `from` on `which`.
    fn note(&self, from: SocketAddr, which: Which) {
        self.routes.borrow_mut().arrive(from, which);
    }

    /// The local port `peer`'s addresses are dialed from.
    fn answered_port(&self, peer: &str) -> u16 {
        let which = {
            let routes = self.routes.borrow();
            routes
                .remotes_of(peer)
                .first()
                .map_or(Which::Listening, |remote| routes.which(*remote))
        };
        match which {
            Which::Spare => self.spare_port(),
            Which::Listening => self.listen_port(),
        }
    }

    fn listen_port(&self) -> u16 {
        self.listening.local_addr().map_or(0, |addr| addr.port())
    }

    fn spare_port(&self) -> u16 {
        self.spare
            .borrow()
            .as_ref()
            .and_then(|spare| spare.local_addr().ok())
            .map_or(0, |addr| addr.port())
    }
}

/// A UDP socket on a free port of `ip`.
async fn bind_spare(ip: IpAddr) -> std::io::Result<Rc<nuclei::Handle<UdpSocket>>> {
    let addr = SocketAddr::new(ip, 0);
    let socket = nuclei::Handle::<UdpSocket>::bind(addr).await?;
    Ok(Rc::new(socket))
}

/// One socket's read result, with the socket it came from.
fn read_outcome(
    received: std::io::Result<(usize, SocketAddr)>,
    which: Which,
) -> std::io::Result<(usize, SocketAddr, Which)> {
    received.map(|(n, from)| (n, from, which))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    #[test]
    fn a_new_address_sends_from_the_listening_socket() {
        let map = PortMap::new();
        assert_eq!(map.which(addr(1000)), Which::Listening);
        assert_eq!(map.missed("peer"), 0);
    }

    #[test]
    fn an_arrival_names_the_answer_socket() {
        let mut map = PortMap::new();
        map.arrive(addr(1000), Which::Spare);
        assert_eq!(map.which(addr(1000)), Which::Spare);
        map.arrive(addr(1000), Which::Listening);
        assert_eq!(map.which(addr(1000)), Which::Listening);
    }

    #[test]
    fn an_arrival_on_the_listening_socket_makes_no_entry() {
        let mut map = PortMap::new();
        map.arrive(addr(1000), Which::Listening);
        assert!(map.routes.is_empty());
        map.dial_missed("peer", &[addr(1000)]);
        assert_eq!(map.routes.len(), 1);
    }

    #[test]
    fn the_second_and_fourth_unanswered_dial_flip() {
        let mut map = PortMap::new();
        let remotes = [addr(1000)];
        let first = map.dial_missed("peer", &remotes);
        assert_eq!(
            (first.count, first.flip, first.which),
            (1, false, Which::Listening)
        );
        let second = map.dial_missed("peer", &remotes);
        assert_eq!(
            (second.count, second.flip, second.which),
            (2, true, Which::Spare)
        );
        let third = map.dial_missed("peer", &remotes);
        assert_eq!(
            (third.count, third.flip, third.which),
            (3, false, Which::Spare)
        );
        let fourth = map.dial_missed("peer", &remotes);
        assert_eq!(
            (fourth.count, fourth.flip, fourth.which),
            (4, true, Which::Listening)
        );
        assert_eq!(map.which(addr(1000)), Which::Listening);
    }

    #[test]
    fn an_answer_ends_the_run_of_unanswered_dials() {
        let mut map = PortMap::new();
        let remote = addr(1000);
        let remotes = [remote];
        map.dial_missed("peer", &remotes);
        assert_eq!(map.dial_answered("peer"), 1);
        assert_eq!(map.dial_answered("peer"), 0);
        let next = map.dial_missed("peer", &remotes);
        assert_eq!(
            (next.count, next.flip, next.which),
            (1, false, Which::Listening)
        );
        // A refusal ends the run as an answer does.
        map.dial_missed("peer", &remotes);
        assert_eq!(map.dial_answered("peer"), 2);
        assert_eq!(map.missed("peer"), 0);
    }

    #[test]
    fn a_datagram_that_arrives_does_not_end_the_run() {
        let mut map = PortMap::new();
        let remote = addr(1000);
        let remotes = [remote];
        let first = map.dial_missed("peer", &remotes);
        assert_eq!((first.count, first.flip), (1, false));
        // The peer's own dials keep arriving while ours are lost.
        map.arrive(remote, Which::Listening);
        assert_eq!(map.missed("peer"), 1);
        let second = map.dial_missed("peer", &remotes);
        assert_eq!(
            (second.count, second.flip, second.which),
            (2, true, Which::Spare)
        );
        assert_eq!(map.which(remote), Which::Spare);
        // An arrival from the other port pins the answer socket.
        map.arrive(remote, Which::Listening);
        assert_eq!(map.which(remote), Which::Listening);
        assert_eq!(map.missed("peer"), 2);
    }

    #[test]
    fn a_flip_moves_no_other_peer_or_address() {
        let mut map = PortMap::new();
        let moved = addr(1000);
        let other_peer = addr(2000);
        let same_peer_other_port = addr(1001);
        map.arrive(other_peer, Which::Listening);
        map.arrive(same_peer_other_port, Which::Spare);
        map.dial_missed("a", &[moved]);
        let miss = map.dial_missed("a", &[moved]);
        assert!(miss.flip);
        assert_eq!(map.which(moved), Which::Spare);
        // An address of the same peer that was not dialed stays where it was.
        assert_eq!(map.which(same_peer_other_port), Which::Spare);
        assert_eq!(map.which(other_peer), Which::Listening);
        assert_eq!(map.which(addr(3000)), Which::Listening);
        assert_eq!(map.missed("a"), 2);
        assert_eq!(map.missed("b"), 0);
    }

    #[test]
    fn every_address_dialed_for_the_peer_moves_together() {
        let mut map = PortMap::new();
        let first = addr(1000);
        let second = addr(1001);
        for _ in 0..2 {
            map.dial_missed("a", &[first, second]);
        }
        assert_eq!(map.which(first), Which::Spare);
        assert_eq!(map.which(second), Which::Spare);
        map.dial_missed("a", &[first, second]);
        map.dial_missed("a", &[first, second]);
        assert_eq!(map.which(first), Which::Listening);
        assert_eq!(map.which(second), Which::Listening);
    }

    #[test]
    fn the_oldest_address_goes_when_the_map_is_full() {
        let mut map = PortMap::new();
        for port in 0..REMOTES_MAX as u16 {
            map.arrive(addr(port), Which::Spare);
        }
        assert_eq!(map.routes.len(), REMOTES_MAX);
        // Touch the oldest so the next one in line goes instead.
        map.arrive(addr(0), Which::Spare);
        map.arrive(addr(REMOTES_MAX as u16), Which::Spare);
        assert_eq!(map.routes.len(), REMOTES_MAX);
        assert_eq!(map.which(addr(0)), Which::Spare);
        assert_eq!(map.which(addr(1)), Which::Listening);
        assert_eq!(map.which(addr(REMOTES_MAX as u16)), Which::Spare);
    }

    #[test]
    fn the_oldest_peer_goes_when_the_peers_are_full() {
        let mut map = PortMap::new();
        for index in 0..=REMOTES_MAX {
            let peer = format!("peer-{index}");
            map.dial_missed(&peer, &[addr(1000)]);
        }
        assert_eq!(map.peers.len(), REMOTES_MAX);
        assert_eq!(map.missed("peer-0"), 0);
        assert_eq!(map.missed(&format!("peer-{REMOTES_MAX}")), 1);
    }

    #[test]
    fn the_peer_dialed_at_an_address_is_remembered_for_logs() {
        let mut map = PortMap::new();
        assert_eq!(map.peer_at(addr(1000)), None);
        map.dial_missed("peer-a", &[addr(1000)]);
        assert_eq!(map.peer_at(addr(1000)), Some("peer-a"));
        map.dial_missed("peer-b", &[addr(1000)]);
        assert_eq!(map.peer_at(addr(1000)), Some("peer-b"));
    }
}
