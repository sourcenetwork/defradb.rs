//! A radio in memory, for tests: every node on it is in range of every
//! other, and a link is a pair of byte queues between two of them.
//!
//! Each node's host keeps a link's byte stream in order. When the node
//! refuses bytes for want of room, the host holds them, and whatever comes
//! after them, until the node names the link in [`LinkHost::resume`].

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, OnceCell, SegQueue};

use super::host::{
    DeviceToken, HostSend, LinkConfig, LinkHost, LinkId, LinkRequest, LocalLinks, Received,
};

/// The link ids a node's links are looked up among: more than a test opens.
const MAX_LINK_IDS: u64 = 1024;

/// One end of a link: the node's index on the radio and the link's id there.
type End = (usize, LinkId);

fn key((side, link): End) -> u64 {
    ((side as u64) << 48) | link.0
}

/// The most nodes one radio holds.
pub const RADIO_NODES: usize = 16;

/// The radio every [`MemoryHost`] shares.
pub struct MemoryRadio {
    nodes: Vec<OnceCell<LocalLinks>>,
    joined: AtomicUsize,
    /// Each open link's other end.
    peers: HopscotchMap<u64, End, RandomState>,
    /// Bytes held for an end whose node had no room, oldest first.
    held: HopscotchMap<u64, Arc<SegQueue<Vec<u8>>>, RandomState>,
    /// Bytes an end sent before its link was paired: each end is told of the
    /// link before the radio knows both its ids, and may say hello at once.
    /// Whoever sees the link paired with bytes waiting here hands them on,
    /// in order: `open` right after pairing, or the end's own next send.
    outbox: HopscotchMap<u64, Arc<SegQueue<Vec<u8>>>, RandomState>,
    /// Ends whose closing is being reported, or was: a closed end's sends
    /// are `Gone`.
    closing: HopscotchMap<u64, (), RandomState>,
    /// Per node, the countdown to the one send its host refuses as `Full`:
    /// 0 for none, else that send's number from now.
    refusals: Vec<AtomicUsize>,
    /// How many links each node asked for to each place, `seer * RADIO_NODES + seen`.
    asked: Vec<AtomicUsize>,
}

/// One node's host on a [`MemoryRadio`]; the node is device `side` there.
pub struct MemoryHost {
    radio: Arc<MemoryRadio>,
    side: usize,
}

impl MemoryRadio {
    /// An empty radio.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            nodes: (0..RADIO_NODES).map(|_| OnceCell::new()).collect(),
            joined: AtomicUsize::new(0),
            peers: HopscotchMap::with_hasher(RandomState::default()),
            held: HopscotchMap::with_hasher(RandomState::default()),
            outbox: HopscotchMap::with_hasher(RandomState::default()),
            closing: HopscotchMap::with_hasher(RandomState::default()),
            refusals: (0..RADIO_NODES).map(|_| AtomicUsize::new(0)).collect(),
            asked: (0..RADIO_NODES * RADIO_NODES)
                .map(|_| AtomicUsize::new(0))
                .collect(),
        })
    }

    /// A new node on the radio: its place, which is the [`DeviceToken`] the
    /// others see it as, and the link configuration to start it with.
    /// `None` once the radio holds [`RADIO_NODES`].
    pub fn join(self: &Arc<Self>) -> Option<(usize, LinkConfig)> {
        let side = self.joined.fetch_add(1, Ordering::AcqRel);
        let cell = self.nodes.get(side)?;
        let (links, port) = LocalLinks::new();
        let _ = cell.set(links);
        let host = Arc::new(MemoryHost {
            radio: Arc::clone(self),
            side,
        });
        Some((side, LinkConfig::new(host, port)))
    }

    fn node(&self, side: usize) -> Option<&LocalLinks> {
        self.nodes.get(side).and_then(OnceCell::get)
    }

    /// Node `seer` sees node `seen`, which advertises `peer_id`.
    pub fn sees(&self, seer: usize, seen: usize, peer_id: &str) -> bool {
        self.node(seer)
            .is_some_and(|links| links.discovered(DeviceToken(seen as u64), peer_id))
    }

    /// Node `seer` no longer sees node `seen`.
    pub fn loses(&self, seer: usize, seen: usize) -> bool {
        self.node(seer)
            .is_some_and(|links| links.lost(DeviceToken(seen as u64)))
    }

    /// Node `side`'s host refuses its `nth` send from now (1 for the next)
    /// as `Full`, as a radio with a full queue does, and takes the others.
    pub fn refuse_nth_send(&self, side: usize, nth: usize) {
        if let Some(refusals) = self.refusals.get(side) {
            refusals.store(nth, Ordering::Release);
        }
    }

    fn refused(&self, side: usize) -> bool {
        self.refusals.get(side).is_some_and(|refusals| {
            refusals
                .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                    left.checked_sub(1)
                })
                .is_ok_and(|left| left == 1)
        })
    }

    /// How many links node `seer` has asked its host for to node `seen`.
    pub fn asked(&self, seer: usize, seen: usize) -> usize {
        self.asked
            .get(seer * RADIO_NODES + seen)
            .map_or(0, |count| count.load(Ordering::Acquire))
    }

    /// The links open between nodes `a` and `b`, as `a`'s ids.
    pub fn links_between(&self, a: usize, b: usize) -> Vec<LinkId> {
        (1..=MAX_LINK_IDS)
            .map(LinkId)
            .filter(|&link| {
                self.peers
                    .get(&key((a, link)))
                    .is_some_and(|(side, _)| side == b)
            })
            .collect()
    }

    /// Cut every link between nodes `a` and `b`, as a radio out of range
    /// does: both ends are reported closed.
    pub fn cut(&self, a: usize, b: usize) {
        for link in self.links_between(a, b) {
            self.close((a, link));
        }
    }

    fn close(&self, end: End) {
        if self.closing.insert(key(end), ()).is_some() {
            return;
        }
        let other = self.peers.remove(&key(end));
        let _ = self.held.remove(&key(end));
        let _ = self.outbox.remove(&key(end));
        if let Some(node) = self.node(end.0) {
            node.closed(end.1);
        }
        if let Some(other) = other {
            let _ = self.closing.insert(key(other), ());
            let _ = self.peers.remove(&key(other));
            let _ = self.held.remove(&key(other));
            let _ = self.outbox.remove(&key(other));
            if let Some(node) = self.node(other.0) {
                node.closed(other.1);
            }
        }
    }

    /// Give `bytes` to `to`'s node, after anything held for it.
    fn deliver(&self, to: End, bytes: &[u8]) -> HostSend {
        let Some(node) = self.node(to.0) else {
            return HostSend::Gone;
        };
        if let Some(held) = self.held.get(&key(to)) {
            held.push(bytes.to_vec());
            return HostSend::Queued;
        }
        match node.received(to.1, bytes) {
            Received::Taken => HostSend::Queued,
            Received::Full => {
                let held = Arc::new(SegQueue::new());
                held.push(bytes.to_vec());
                let _ = self.held.insert(key(to), held);
                HostSend::Queued
            }
            Received::Unknown => HostSend::Gone,
        }
    }

    /// Hand on what `end` sent before its link was paired, if it is now.
    fn drain(&self, end: End) {
        let Some(to) = self.peers.get(&key(end)) else {
            return;
        };
        if let Some(outbox) = self.outbox.remove(&key(end)) {
            while let Some(early) = outbox.pop() {
                let _ = self.deliver(to, &early);
            }
        }
    }

    /// `end`'s node has room again: hand it what was held, in order.
    fn flush(&self, end: End) {
        let Some(held) = self.held.remove(&key(end)) else {
            return;
        };
        let Some(node) = self.node(end.0) else {
            return;
        };
        while let Some(bytes) = held.pop() {
            match node.received(end.1, &bytes) {
                Received::Taken => {}
                Received::Full => {
                    let rest = Arc::new(SegQueue::new());
                    rest.push(bytes);
                    while let Some(bytes) = held.pop() {
                        rest.push(bytes);
                    }
                    let _ = self.held.insert(key(end), rest);
                    return;
                }
                Received::Unknown => return,
            }
        }
    }
}

impl LinkHost for MemoryHost {
    fn open(&self, request: LinkRequest, device: DeviceToken) {
        let radio = &self.radio;
        let other = device.0 as usize;
        if let Some(count) = radio.asked.get(self.side * RADIO_NODES + other) {
            count.fetch_add(1, Ordering::AcqRel);
        }
        let (Some(mine), Some(theirs)) = (radio.node(self.side), radio.node(other)) else {
            if let Some(mine) = radio.node(self.side) {
                mine.open_failed(request);
            }
            return;
        };
        let Some(their_link) = theirs.opened(None, DeviceToken(self.side as u64)) else {
            mine.open_failed(request);
            return;
        };
        let Some(my_link) = mine.opened(Some(request), device) else {
            theirs.closed(their_link);
            return;
        };
        let _ = radio
            .peers
            .insert(key((self.side, my_link)), (other, their_link));
        let _ = radio
            .peers
            .insert(key((other, their_link)), (self.side, my_link));
        // A hello either end sent before the pairing waits in its outbox,
        // and an acceptor sends nothing more until the opener proves, which
        // needs that hello: hand both on now. The opener's first: it sends
        // its proof only once the acceptor's hello reaches it, so its hello
        // is on its way before anything it sends next.
        radio.drain((self.side, my_link));
        radio.drain((other, their_link));
    }

    fn send(&self, link: LinkId, bytes: &[u8]) -> HostSend {
        let radio = &self.radio;
        let end = key((self.side, link));
        if radio.closing.contains_key(&end) {
            return HostSend::Gone;
        }
        if radio.refused(self.side) {
            return HostSend::Full;
        }
        if radio.peers.get(&end).is_none() {
            let outbox = radio.outbox.get_or_insert(end, Arc::new(SegQueue::new()));
            outbox.push(bytes.to_vec());
            // `open` may have paired the link and taken this queue between
            // the look above and the push: look again, and hand on what the
            // queue still holds, so the bytes are not stranded.
            if let Some(to) = radio.peers.get(&end) {
                let _ = radio.outbox.remove(&end);
                while let Some(early) = outbox.pop() {
                    let _ = radio.deliver(to, &early);
                }
            }
            return HostSend::Queued;
        }
        radio.drain((self.side, link));
        match radio.peers.get(&end) {
            Some(to) => radio.deliver(to, bytes),
            None => HostSend::Gone,
        }
    }

    fn close(&self, link: LinkId) {
        self.radio.close((self.side, link));
    }

    fn resume(&self, link: LinkId) {
        self.radio.flush((self.side, link));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_far_end_of_a_closed_link_sends_into_nothing() {
        let radio = MemoryRadio::new();
        let (_, a) = radio.join().unwrap();
        let (_, b) = radio.join().unwrap();
        a.host.open(LinkRequest(1), DeviceToken(1));
        let near = radio.links_between(0, 1)[0];
        let far = radio.links_between(1, 0)[0];
        assert_eq!(b.host.send(far, b"before"), HostSend::Queued);
        a.host.close(near);
        assert_eq!(b.host.send(far, b"after"), HostSend::Gone);
        assert_eq!(a.host.send(near, b"after"), HostSend::Gone);
    }

    #[test]
    fn only_the_send_asked_for_is_refused() {
        let radio = MemoryRadio::new();
        let (_, a) = radio.join().unwrap();
        let (_, _b) = radio.join().unwrap();
        a.host.open(LinkRequest(1), DeviceToken(1));
        let link = radio.links_between(0, 1)[0];
        radio.refuse_nth_send(0, 2);
        assert_eq!(a.host.send(link, b"one"), HostSend::Queued);
        assert_eq!(a.host.send(link, b"two"), HostSend::Full);
        assert_eq!(a.host.send(link, b"three"), HostSend::Queued);
    }
}
