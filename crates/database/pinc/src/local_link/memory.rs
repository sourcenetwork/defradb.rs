//! A radio in memory, for tests: every node on it is in range of every
//! other, and a link is a pair of byte queues between two of them.
//!
//! Each node's host keeps a link's byte stream in order. When the node
//! refuses bytes for want of room, the host holds them, and whatever comes
//! after them, until the node names the link in [`LinkHost::resume`]. Each
//! host names its own links, from a counter.

use std::sync::atomic::{fence, AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, OnceCell, SegQueue};

use super::host::{DeviceToken, LinkConfig, LinkHost, LinkId, LinkRequest, LocalLinks, Received};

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
    /// Each open end's inbox, from the moment the channel is up until it
    /// closes: never replaced while the link is open, so a sender never
    /// pushes into an inbox nobody drains.
    inboxes: HopscotchMap<u64, Arc<Inbox>, RandomState>,
    /// Ends whose closing is being reported, or was: a closed end's sends
    /// are refused.
    closing: HopscotchMap<u64, (), RandomState>,
    /// Per node, the last link handle its host gave out.
    handles: Vec<AtomicU64>,
    /// Per node, the countdown to the one send its host refuses, as a full
    /// radio queue does: 0 for none, else that send's number from now.
    refusals: Vec<AtomicUsize>,
    /// Per node, whether the next link its host opens is cut the moment
    /// both ends have reported it, before the node takes it.
    cut_opens: Vec<AtomicBool>,
    /// Per node, whether the next link its host is asked for cannot be
    /// opened, as a device out of reach.
    fail_opens: Vec<AtomicBool>,
    /// How many links each node asked for to each place, `seer * RADIO_NODES + seen`.
    asked: Vec<AtomicUsize>,
}

/// What reaches one end of a link, oldest first, handed to the end's node by
/// one drainer at a time so the bytes keep their order: what arrives before
/// the node knows the link, as a channel's buffer holds what arrives before
/// its radio reads it, and what the node had no room for.
#[derive(Default)]
struct Inbox {
    queue: SegQueue<Vec<u8>>,
    /// The bytes the node last refused, first in line once it resumes. Only
    /// the drainer touches it, so it holds at most one entry.
    front: SegQueue<Vec<u8>>,
    /// How many times the end was let go: once when its node is told of the
    /// link, then at each [`LinkHost::resume`].
    released: AtomicU64,
    /// `released` as the drainer last read it before the node refused bytes:
    /// the inbox is held while nothing has let it go since.
    held_at: AtomicU64,
    /// Some thread is handing bytes to the node.
    draining: AtomicBool,
    /// The node answered that it has no such link: nothing sent here
    /// reaches it any more.
    gone: AtomicBool,
}

impl Inbox {
    fn open(&self) -> bool {
        self.released.load(Ordering::Acquire) > self.held_at.load(Ordering::Acquire)
    }

    fn gone(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }

    /// Hand the node what waits, unless another thread is already doing it.
    /// Both sides of the drain flag are swaps: a sender that finds it set
    /// either comes before the drainer's release, which then reads its push,
    /// or after it, and drains itself.
    fn pump(&self, node: &LocalLinks, link: LinkId) {
        loop {
            if self.draining.swap(true, Ordering::AcqRel) {
                return;
            }
            self.drain(node, link);
            self.draining.swap(false, Ordering::AcqRel);
            if !self.open() || (self.front.is_empty() && self.queue.is_empty()) {
                return;
            }
        }
    }

    fn drain(&self, node: &LocalLinks, link: LinkId) {
        while self.open() {
            let seen = self.released.load(Ordering::Acquire);
            let Some(bytes) = self.front.pop().or_else(|| self.queue.pop()) else {
                return;
            };
            match node.received(link, &bytes) {
                Received::Taken => {}
                Received::Full => {
                    self.front.push(bytes);
                    self.held_at.store(seen, Ordering::Release);
                }
                Received::Unknown => {
                    self.gone.store(true, Ordering::Release);
                    while self.queue.pop().is_some() {}
                    return;
                }
            }
        }
    }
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
            inboxes: HopscotchMap::with_hasher(RandomState::default()),
            closing: HopscotchMap::with_hasher(RandomState::default()),
            handles: (0..RADIO_NODES).map(|_| AtomicU64::new(0)).collect(),
            refusals: (0..RADIO_NODES).map(|_| AtomicUsize::new(0)).collect(),
            cut_opens: (0..RADIO_NODES).map(|_| AtomicBool::new(false)).collect(),
            fail_opens: (0..RADIO_NODES).map(|_| AtomicBool::new(false)).collect(),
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
    pub fn sees(&self, seer: usize, seen: usize, peer_id: &str) {
        if let Some(links) = self.node(seer) {
            links.discovered(DeviceToken(seen as u64), peer_id);
        }
    }

    /// Node `seer` no longer sees node `seen`.
    pub fn loses(&self, seer: usize, seen: usize) {
        if let Some(links) = self.node(seer) {
            links.lost(DeviceToken(seen as u64));
        }
    }

    /// A new link handle of node `side`'s host; none for a node the radio
    /// does not hold.
    fn handle(&self, side: usize) -> Option<LinkId> {
        self.handles
            .get(side)
            .map(|last| LinkId(last.fetch_add(1, Ordering::AcqRel) + 1))
    }

    /// The next link node `side`'s host opens is cut as soon as both ends
    /// have reported it, before any byte crosses it: the node hears of the
    /// link and of its close at once.
    pub fn cut_next_open(&self, side: usize) {
        if let Some(cut) = self.cut_opens.get(side) {
            cut.store(true, Ordering::Release);
        }
    }

    fn cut_now(&self, side: usize) -> bool {
        self.cut_opens
            .get(side)
            .is_some_and(|cut| cut.swap(false, Ordering::AcqRel))
    }

    /// The next link node `side`'s host is asked for cannot be opened: the
    /// host reports the open failed, as for a device out of reach.
    pub fn fail_next_open(&self, side: usize) {
        if let Some(fail) = self.fail_opens.get(side) {
            fail.store(true, Ordering::Release);
        }
    }

    fn fail_now(&self, side: usize) -> bool {
        self.fail_opens
            .get(side)
            .is_some_and(|fail| fail.swap(false, Ordering::AcqRel))
    }

    /// Node `a`'s host reports a new channel from node `b` under the handle
    /// of the link `a` has open to `b`, as a radio that reuses its names
    /// would. Whether the node took it; `None` with no such link.
    pub fn report_again(&self, a: usize, b: usize) -> Option<bool> {
        let link = self.links_between(a, b).first().copied()?;
        let links = self.node(a)?;
        Some(links.accepted(DeviceToken(b as u64), link))
    }

    /// Node `side`'s host refuses its `nth` send from now (1 for the next),
    /// as a radio with a full queue does, and takes the others.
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

    /// The links open between nodes `a` and `b`, as `a`'s ids: among every
    /// handle `a`'s host gave out, so none is missed however many it gave.
    pub fn links_between(&self, a: usize, b: usize) -> Vec<LinkId> {
        let given = self
            .handles
            .get(a)
            .map_or(0, |last| last.load(Ordering::Acquire));
        (1..=given)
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

    /// Report `end` closed, and the other end with it. Each end is marked
    /// closing before its node is told, and [`MemoryHost::open`] looks at the
    /// mark after reporting a link open: one of the two always sees the
    /// other, so a close that comes before the open is reported again.
    fn close(&self, end: End) {
        if self.closing.insert(key(end), ()).is_some() {
            return;
        }
        let other = self.peers.remove(&key(end));
        let _ = self.inboxes.remove(&key(end));
        fence(Ordering::SeqCst);
        if let Some(node) = self.node(end.0) {
            node.closed(end.1);
        }
        if let Some(other) = other {
            let _ = self.closing.insert(key(other), ());
            let _ = self.peers.remove(&key(other));
            let _ = self.inboxes.remove(&key(other));
            fence(Ordering::SeqCst);
            if let Some(node) = self.node(other.0) {
                node.closed(other.1);
            }
        }
    }

    /// Whether `end` was closed, after its node was told it is open: then
    /// the node may have missed the close, and is told again (a second
    /// report of a close is ignored).
    fn closed_since(&self, end: End, node: &LocalLinks) -> bool {
        fence(Ordering::SeqCst);
        let closed = self.closing.contains_key(&key(end));
        if closed {
            node.closed(end.1);
        }
        closed
    }

    /// Give `bytes` to `to`'s node, after anything waiting for it. Whether
    /// the link was still open to take them: true too for bytes held until
    /// the node knows the link or resumes it, false once the node answered
    /// it has no such link.
    fn deliver(&self, to: End, bytes: &[u8]) -> bool {
        let Some(inbox) = self.inboxes.get(&key(to)) else {
            return false;
        };
        if inbox.gone() {
            return false;
        }
        inbox.queue.push(bytes.to_vec());
        if let Some(node) = self.node(to.0) {
            inbox.pump(node, to.1);
        }
        !inbox.gone()
    }

    /// Let `end`'s node have what waits for it: once it knows the link, and
    /// again whenever it resumes the link.
    fn release(&self, end: End) {
        let Some(inbox) = self.inboxes.get(&key(end)) else {
            return;
        };
        inbox.released.fetch_add(1, Ordering::AcqRel);
        if let Some(node) = self.node(end.0) {
            inbox.pump(node, end.1);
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
        let Some(mine) = radio.node(self.side) else {
            return;
        };
        if radio.fail_now(self.side) {
            mine.open_failed(request);
            return;
        }
        let Some(theirs) = radio.node(other) else {
            mine.open_failed(request);
            return;
        };
        let (Some(near), Some(far)) = (radio.handle(self.side), radio.handle(other)) else {
            mine.open_failed(request);
            return;
        };
        let (near, far) = ((self.side, near), (other, far));
        // The channel is up before either node hears of it, and each end
        // holds what reaches it until its node knows the link: a node may
        // say hello the moment it is told.
        for end in [near, far] {
            let _ = radio.inboxes.insert(key(end), Arc::new(Inbox::default()));
        }
        let _ = radio.peers.insert(key(near), far);
        let _ = radio.peers.insert(key(far), near);
        if !theirs.accepted(DeviceToken(self.side as u64), far.1) {
            for end in [near, far] {
                let _ = radio.peers.remove(&key(end));
                let _ = radio.inboxes.remove(&key(end));
            }
            mine.open_failed(request);
            return;
        }
        if radio.closed_since(far, theirs) {
            mine.open_failed(request);
            return;
        }
        radio.release(far);
        if !mine.opened(request, near.1) {
            radio.close(far);
            return;
        }
        if radio.closed_since(near, mine) {
            return;
        }
        if radio.cut_now(self.side) {
            radio.close(near);
            return;
        }
        radio.release(near);
    }

    fn send(&self, link: LinkId, bytes: &[u8]) -> bool {
        let radio = &self.radio;
        let end = key((self.side, link));
        if radio.closing.contains_key(&end) || radio.refused(self.side) {
            return false;
        }
        radio
            .peers
            .get(&end)
            .is_some_and(|to| radio.deliver(to, bytes))
    }

    fn close(&self, link: LinkId) {
        self.radio.close((self.side, link));
    }

    fn resume(&self, link: LinkId) {
        self.radio.release((self.side, link));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_close_reported_before_the_open_is_reported_again_once_the_link_is_open() {
        let radio = MemoryRadio::new();
        let (_, _a) = radio.join().unwrap();
        let (_, _b) = radio.join().unwrap();
        let links = radio.node(0).unwrap();
        let end = (0, LinkId(9));
        radio.close(end);
        assert!(
            links.accepted(DeviceToken(1), end.1),
            "the node never saw the early close"
        );
        assert!(radio.closed_since(end, links));
        assert!(
            matches!(links.received(end.1, b"late"), Received::Unknown),
            "the node was told again, and holds the link no more"
        );
    }

    #[test]
    fn the_far_end_of_a_closed_link_sends_into_nothing() {
        let radio = MemoryRadio::new();
        let (_, a) = radio.join().unwrap();
        let (_, b) = radio.join().unwrap();
        a.host.open(LinkRequest(1), DeviceToken(1));
        let near = radio.links_between(0, 1)[0];
        let far = radio.links_between(1, 0)[0];
        assert!(b.host.send(far, b"before"));
        a.host.close(near);
        assert!(!b.host.send(far, b"after"));
        assert!(!a.host.send(near, b"after"));
    }

    #[test]
    fn a_send_to_a_node_that_no_longer_reads_its_links_fails() {
        let radio = MemoryRadio::new();
        let (_, a) = radio.join().unwrap();
        let (_, b) = radio.join().unwrap();
        a.host.open(LinkRequest(1), DeviceToken(1));
        let near = radio.links_between(0, 1)[0];
        drop(b);
        assert!(!a.host.send(near, b"lost"));
        assert!(!a.host.send(near, b"lost again"));
    }

    #[test]
    fn a_link_is_found_however_many_handles_were_given_before() {
        let radio = MemoryRadio::new();
        let (_, a) = radio.join().unwrap();
        let (_, _b) = radio.join().unwrap();
        for last in &radio.handles {
            last.store(5000, Ordering::Release);
        }
        a.host.open(LinkRequest(1), DeviceToken(1));
        assert_eq!(radio.links_between(0, 1), vec![LinkId(5001)]);
        assert_eq!(radio.report_again(0, 1), Some(false));
    }

    #[test]
    fn only_the_send_asked_for_is_refused() {
        let radio = MemoryRadio::new();
        let (_, a) = radio.join().unwrap();
        let (_, _b) = radio.join().unwrap();
        a.host.open(LinkRequest(1), DeviceToken(1));
        let link = radio.links_between(0, 1)[0];
        radio.refuse_nth_send(0, 2);
        assert!(a.host.send(link, b"one"));
        assert!(!a.host.send(link, b"two"));
        assert!(a.host.send(link, b"three"));
    }

    #[test]
    fn each_host_names_its_links_and_never_reuses_a_name() {
        let radio = MemoryRadio::new();
        let (_, a) = radio.join().unwrap();
        let (_, _b) = radio.join().unwrap();
        a.host.open(LinkRequest(1), DeviceToken(1));
        let first = radio.links_between(0, 1);
        radio.cut(0, 1);
        a.host.open(LinkRequest(2), DeviceToken(1));
        let second = radio.links_between(0, 1);
        assert_eq!((first.len(), second.len()), (1, 1));
        assert_ne!(first, second, "a closed link's handle is not given again");
    }
}
