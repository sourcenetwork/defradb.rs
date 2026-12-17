//! The embedder's side of local links: the [`LinkHost`] it implements, and
//! the [`LocalLinks`] handle it reports to.
//!
//! The host owns the radio: it scans, advertises, opens and accepts
//! channels, and moves bytes. The node owns the policy: which discovered
//! devices get a link, the framing, the identity proof, the limits. Every
//! call in either direction returns at once: the host's calls are made on
//! the endpoint thread, which never waits on the host, and the handle's
//! calls only queue an event for that thread.
//!
//! The host names each link with a handle of its own, reported once the
//! link's channel can take bytes, and the node names the link by it from
//! then on: the node may send on it before the report returns, never
//! before it is made (`proofs/tla/ProximityLinkHost.tla`). Discoveries,
//! losses and failed opens are never refused: the node keeps each device's
//! latest report (`proofs/tla/ProximityLinkReports.tla`).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use p2p::error::Error;
use rapidhash::fast::RandomState;
use regolith::sync::{ArrayQueue, HopscotchMap, SegQueue};
use tracing::debug;

/// A link, named by the host when it reports it open. A handle names one
/// link for the life of the node: the host never reuses one (a counter
/// will do).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LinkId(pub u64);

/// A nearby device, named by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceToken(pub u64);

/// The node's request that the host open a link to a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LinkRequest(pub u64);

/// What the node did with bytes the host received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    /// The node took them.
    Taken,
    /// The node has no room: the host keeps them and stops reading the link
    /// until [`LinkHost::resume`] names it.
    Full,
    /// The node has no such link (it closed, or the node stopped).
    Unknown,
}

/// The embedder's radio, as the node drives it. Every method is called on
/// the node's endpoint thread and must return at once.
pub trait LinkHost: Send + Sync + 'static {
    /// Open a link to `device`; answer later with [`LocalLinks::opened`]
    /// naming `request`, or [`LocalLinks::open_failed`].
    fn open(&self, request: LinkRequest, device: DeviceToken);

    /// Queue `bytes` on `link`. False when the host did not, because the
    /// link's queue is full or the link is gone: the bytes are dropped, as a
    /// full UDP buffer drops a datagram.
    fn send(&self, link: LinkId, bytes: &[u8]) -> bool;

    /// Close `link`; the host reports it with [`LocalLinks::closed`] as it
    /// does for any link that ends.
    fn close(&self, link: LinkId);

    /// The node has room again for what `link` receives.
    fn resume(&self, link: LinkId);
}

/// The node's end of the queues a [`LocalLinks`] handle reports into. The
/// first endpoint started with it takes it.
#[derive(Clone)]
pub struct LinkPort {
    port: Arc<ArrayQueue<(HostQueues, Arc<Shared>)>>,
}

impl LinkPort {
    pub(crate) fn take(&self) -> Option<(HostQueues, Arc<Shared>)> {
        self.port.pop()
    }
}

/// How a node uses local links.
#[derive(Clone)]
pub struct LinkConfig {
    pub host: Arc<dyn LinkHost>,
    pub port: LinkPort,
    /// The most links open or opening at once, 1 to [`Self::MAX_LINKS`].
    pub max_links: usize,
}

impl LinkConfig {
    pub const DEFAULT_MAX_LINKS: usize = 4;
    pub const MAX_LINKS: usize = 16;

    pub fn new(host: Arc<dyn LinkHost>, port: LinkPort) -> Self {
        Self {
            host,
            port,
            max_links: Self::DEFAULT_MAX_LINKS,
        }
    }

    pub fn validate(&self) -> crate::Result<()> {
        if !(1..=Self::MAX_LINKS).contains(&self.max_links) {
            return Err(Error::InvalidConfig(format!(
                "max_links must be 1 to {}, got {}",
                Self::MAX_LINKS,
                self.max_links
            ))
            .into());
        }
        Ok(())
    }
}

impl std::fmt::Debug for LinkConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkConfig")
            .field("max_links", &self.max_links)
            .finish_non_exhaustive()
    }
}

/// Bytes received on links that the endpoint has not taken yet, at most.
pub(super) const INBOUND_BUDGET: usize = 512 * 1024;
/// The paused links are resumed once the bytes waiting are at most this, so a
/// node still full does not wake its hosts only to refuse them again.
pub(super) const RESUME_AT: usize = INBOUND_BUDGET / 2;
/// Link ids handed out and not yet reported closed, at most: what bounds
/// the closes waiting in their queue.
pub(super) const MAX_OUTSTANDING: usize = 64;
/// How a link came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Opening {
    /// The node asked for it with this request.
    Asked(LinkRequest),
    /// This device opened it.
    Accepted(DeviceToken),
}

/// A link the host reported open, for the endpoint thread. Their queue holds
/// at most [`MAX_OUTSTANDING`] reports the endpoint has not taken yet. The
/// endpoint takes closes ahead of these, so the queue can still hold reports
/// of links already closed and retired; until it takes them, a burst of opens
/// and closes can refuse a new link for a moment with none outstanding.
#[derive(Debug)]
pub(super) struct Opened {
    pub opening: Opening,
    pub link: LinkId,
}

/// The latest the host reported of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sighting {
    /// In range, advertising this node.
    Near(pinc::NodeId),
    /// Out of range.
    Gone,
}

/// Bytes a link received.
#[derive(Debug)]
pub(super) struct Inbound {
    pub link: LinkId,
    pub bytes: Vec<u8>,
}

/// The queues from the handle to the endpoint thread.
pub(crate) struct HostQueues {
    pub(super) opened: p2p::rt::mpsc::Receiver<Opened>,
    pub(super) closes: p2p::rt::mpsc::Receiver<LinkId>,
    pub(super) inbound: p2p::rt::mpsc::UnboundedReceiver<Inbound>,
    /// One wake at a time, after a link was paused: the endpoint may be
    /// waiting on these queues with nothing else to come
    /// (`proofs/tla/ProximityLinkPause.tla`).
    pub(super) wakes: p2p::rt::mpsc::Receiver<()>,
}

pub(crate) struct Shared {
    outstanding: AtomicUsize,
    inbound_bytes: AtomicUsize,
    /// The links whose bytes were refused for want of room. A host stops
    /// reading a link once refused, so each live link is here at most once.
    paused: SegQueue<LinkId>,
    /// Requests to release: their open failed, or the node refused the link
    /// in [`LocalLinks::opened`]. A host that fails only the requests it
    /// was given keeps this to one per request the table has open, so
    /// within its `max_links`; one that reports failures for requests it
    /// never had grows it until the endpoint next looks.
    released: SegQueue<LinkRequest>,
    /// Each device's latest report not yet taken by the endpoint. A report
    /// replaces the one before, so a device is here at most once, and the
    /// endpoint empties it at every look: it holds one entry per device
    /// reported since the last look, or since the host started reporting
    /// when the node has not started yet. `sighted` and `losses` are bound
    /// the same way. The link table keeps one entry per device until the
    /// host reports it lost, which is why [`LocalLinks::lost`] is owed for
    /// every device that goes out of range. Each report carries its stamp.
    sightings: HopscotchMap<u64, (Sighting, u64), RandomState>,
    /// The devices with a report in `sightings`, each queued when its slot
    /// was empty: one entry per slot filled.
    sighted: SegQueue<DeviceToken>,
    /// The devices lost since the endpoint last took their report, with
    /// the loss's stamp: a loss counts even once a newer report replaced
    /// it, since it is what lets the node open to a device it shut again.
    losses: HopscotchMap<u64, u64, RandomState>,
    /// The next report's stamp: a report made later has a larger one.
    stamps: AtomicU64,
    /// The endpoint's own: per device, the stamp of a loss it applied
    /// before that loss's `Gone`, or anything newer, came through. One
    /// entry per device with a loss on its way, cleared when it arrives.
    floors: HopscotchMap<u64, u64, RandomState>,
    /// A wake is on its way to the endpoint and it has not looked at
    /// `paused`, `released` or `sighted` since: an entry pushed now is seen
    /// without another.
    wake_pending: AtomicBool,
    /// The links the host reported open and not yet closed, with how
    /// each came to be.
    live: HopscotchMap<u64, Opening, RandomState>,
}

impl Shared {
    /// `bytes` left the inbound queue.
    pub(super) fn taken(&self, bytes: usize) {
        self.inbound_bytes.fetch_sub(bytes, Ordering::AcqRel);
    }

    /// The requests to release since the last look.
    pub(super) fn released(&self) -> Vec<LinkRequest> {
        std::iter::from_fn(|| self.released.pop()).collect()
    }

    /// Each device's latest report since the last look, with a loss before
    /// it when the device was lost since. A slot is emptied in one step with
    /// the value taken out, so a report written after the look is queued
    /// again, never wiped unseen. The slot is emptied before the loss mark,
    /// so a mark is never left behind for a report already taken.
    ///
    /// A loss marks its device before it writes the slot, so the endpoint
    /// can find the mark of a loss whose `Gone` is not written yet beside a
    /// sighting made before that loss, or take such a sighting on a later
    /// look. The stamps tell: a sighting older than a loss the endpoint
    /// applied is dropped, and the loss's stamp is kept as the device's
    /// floor until its `Gone`, or a newer report, comes through. A sighting
    /// newer than the loss comes out after it. A host reports each device
    /// from one thread at a time, so its reports reach the slot in stamp
    /// order (`proofs/tla/ProximityLinkReports.tla`).
    pub(super) fn sightings(&self) -> Vec<(DeviceToken, Sighting)> {
        let mut sightings = Vec::new();
        while let Some(device) = self.sighted.pop() {
            let latest = self.sightings.remove(&device.0);
            let mark = self.losses.remove(&device.0);
            let floor = self.floors.remove(&device.0).unwrap_or(0);
            let low = floor.max(mark.unwrap_or(0));
            let gone = matches!(latest, Some((Sighting::Gone, _)));
            if mark.is_some() || gone {
                sightings.push((device, Sighting::Gone));
            }
            if let Some((Sighting::Near(node), at)) = latest {
                if at > low {
                    sightings.push((device, Sighting::Near(node)));
                }
            }
            let caught_up = latest.is_some_and(|(_, at)| at >= low);
            if low > 0 && !caught_up {
                let _ = self.floors.insert(device.0, low);
            }
        }
        sightings
    }

    /// A wake arrived: the endpoint looks at `paused`, `released` and
    /// `sighted` after this, so an entry pushed from now on needs a wake of
    /// its own.
    ///
    /// A read-modify-write, like the host's swap in [`LocalLinks::wake`]: a
    /// plain store followed by the endpoint's reads of the queues lets those
    /// reads run ahead of the store, so the endpoint could find a queue empty
    /// while the host still reads the flag as set and sends no wake. With
    /// both sides swapping, either the host's swap comes first and this one
    /// reads its value, so the look sees the push, or this one comes first
    /// and the host reads it clear, so it sends a wake.
    pub(super) fn woken(&self) {
        self.wake_pending.swap(false, Ordering::AcqRel);
    }

    /// Whether the host still has `link` open: false once it reported the
    /// link closed, and so once that close is queued for the endpoint.
    pub(super) fn is_live(&self, link: LinkId) -> bool {
        self.live.contains_key(&link.0)
    }

    /// The paused links, unpaused, once the bytes waiting are down to
    /// [`RESUME_AT`]: the host may read them again. None before then.
    pub(super) fn unpause(&self) -> Vec<LinkId> {
        if self.inbound_bytes.load(Ordering::Acquire) > RESUME_AT {
            return Vec::new();
        }
        std::iter::from_fn(|| self.paused.pop()).collect()
    }

    /// A close was handled: the id is retired.
    pub(super) fn retired(&self) {
        self.outstanding.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What the embedder reports to the node. Cheap to clone, and callable from
/// any thread.
#[derive(Clone)]
pub struct LocalLinks {
    shared: Arc<Shared>,
    opened: p2p::rt::mpsc::Sender<Opened>,
    closes: p2p::rt::mpsc::Sender<LinkId>,
    inbound: p2p::rt::mpsc::UnboundedSender<Inbound>,
    wakes: p2p::rt::mpsc::Sender<()>,
}

impl std::fmt::Debug for LocalLinks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalLinks").finish_non_exhaustive()
    }
}

impl LocalLinks {
    /// A handle for the embedder's radio, and the port the node's
    /// [`LinkConfig`] takes. Events reported before the node starts wait for
    /// it: each device's latest report and failed opens, which are never
    /// refused, and up to 64 opened links, past which they are refused.
    pub fn new() -> (Self, LinkPort) {
        let (links, queues, shared) = Self::queues();
        let port = Arc::new(ArrayQueue::new(1));
        let _ = port.push((queues, shared));
        (links, LinkPort { port })
    }

    fn queues() -> (Self, HostQueues, Arc<Shared>) {
        let (opened_tx, opened_rx) = p2p::rt::mpsc::channel(MAX_OUTSTANDING);
        let (closes_tx, closes_rx) = p2p::rt::mpsc::channel(MAX_OUTSTANDING);
        let (inbound_tx, inbound_rx) = p2p::rt::mpsc::unbounded_channel();
        let (wakes_tx, wakes_rx) = p2p::rt::mpsc::channel(1);
        let shared = Arc::new(Shared {
            outstanding: AtomicUsize::new(0),
            inbound_bytes: AtomicUsize::new(0),
            paused: SegQueue::new(),
            released: SegQueue::new(),
            sightings: HopscotchMap::with_hasher(RandomState::default()),
            sighted: SegQueue::new(),
            losses: HopscotchMap::with_hasher(RandomState::default()),
            stamps: AtomicU64::new(1),
            floors: HopscotchMap::with_hasher(RandomState::default()),
            wake_pending: AtomicBool::new(false),
            live: HopscotchMap::with_hasher(RandomState::default()),
        });
        (
            Self {
                shared: Arc::clone(&shared),
                opened: opened_tx,
                closes: closes_tx,
                inbound: inbound_tx,
                wakes: wakes_tx,
            },
            HostQueues {
                opened: opened_rx,
                closes: closes_rx,
                inbound: inbound_rx,
                wakes: wakes_rx,
            },
            shared,
        )
    }

    /// A device is in range and advertises the node `peer_id`. The host
    /// reports each sighting; one the node cannot read as a peer ID is
    /// ignored. The host reports each device ([`Self::discovered`] and
    /// [`Self::lost`]) one call at a time, in the order it learned them:
    /// different devices may be reported from different threads at once,
    /// one device's reports may not overlap.
    pub fn discovered(&self, device: DeviceToken, peer_id: &str) {
        match pinc::node_from_str(&peer_id.trim().to_ascii_lowercase()) {
            Ok(node) => self.report(device, Sighting::Near(node)),
            Err(_) => debug!(
                device = device.0,
                "a nearby device advertises no peer ID; ignoring it"
            ),
        }
    }

    /// A device is out of range. Owed for every device reported
    /// discovered once it goes out of range: the node keeps each device it
    /// was told of until then. Never at once with another report of the
    /// same device, as for [`Self::discovered`].
    pub fn lost(&self, device: DeviceToken) {
        if !self.listened() {
            return;
        }
        let stamp = self.stamp();
        let _ = self.shared.losses.insert(device.0, stamp);
        self.write(device, Sighting::Gone, stamp);
    }

    /// Keep `sighting` as `device`'s latest report.
    fn report(&self, device: DeviceToken, sighting: Sighting) {
        if self.listened() {
            self.write(device, sighting, self.stamp());
        }
    }

    /// A device whose slot was empty is queued; one whose slot was full is
    /// queued already, or in the endpoint's hands, and the newer report
    /// rides that (`proofs/tla/ProximityLinkReports.tla`).
    fn write(&self, device: DeviceToken, sighting: Sighting, stamp: u64) {
        if self
            .shared
            .sightings
            .insert(device.0, (sighting, stamp))
            .is_none()
        {
            self.shared.sighted.push(device);
            self.wake();
        }
    }

    fn stamp(&self) -> u64 {
        self.shared.stamps.fetch_add(1, Ordering::AcqRel)
    }

    /// Whether the node's end of the queues is still there to take reports:
    /// held by a [`LinkPort`] waiting for the node, or by the running node.
    /// Once both are gone a report would only pile up.
    fn listened(&self) -> bool {
        !self.wakes.is_closed()
    }

    /// Release `request`, so it no longer counts against `max_links`.
    fn release(&self, request: LinkRequest) {
        if !self.listened() {
            return;
        }
        self.shared.released.push(request);
        self.wake();
    }

    /// Wake the endpoint to look at `paused`, `released` and `sighted`,
    /// unless a wake it has not seen yet already will. The flag keeps one
    /// wake in its queue at most.
    fn wake(&self) {
        if !self.shared.wake_pending.swap(true, Ordering::AcqRel) {
            let _ = self.wakes.try_send(());
        }
    }

    /// The channel the node asked for with `request` is up, and the host
    /// names it `link`. Report it once the channel can take bytes: the node
    /// may send on it before this returns. False when the node does not
    /// take it (it has no room, or `link` already names an open link): the
    /// host closes the channel and reports nothing more about it, and the
    /// request is released. A second report of the same request and link,
    /// while the first stands, is refused without releasing the request:
    /// the first report still holds it.
    pub fn opened(&self, request: LinkRequest, link: LinkId) -> bool {
        let opening = Opening::Asked(request);
        let taken = self.admit(opening, link);
        if !taken && self.shared.live.get(&link.0) != Some(opening) {
            self.release(request);
        }
        taken
    }

    /// A device opened a channel to this node, and the host names it
    /// `link`. Report it once the channel can take bytes, as for
    /// [`Self::opened`]. False when the node does not take it: the host
    /// closes the channel and reports nothing more about it.
    pub fn accepted(&self, device: DeviceToken, link: LinkId) -> bool {
        self.admit(Opening::Accepted(device), link)
    }

    fn admit(&self, opening: Opening, link: LinkId) -> bool {
        let previous = self.shared.outstanding.fetch_add(1, Ordering::AcqRel);
        if previous >= MAX_OUTSTANDING {
            self.shared.outstanding.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        // Live before the node hears of it, so the endpoint, which takes
        // `Opened` ahead of bytes, never sees a link it has to look up here
        // missing. A handle already live is the host's mistake, and the
        // open link it names goes on.
        if self.shared.live.insert_if_absent(link.0, opening).is_some() {
            self.shared.outstanding.fetch_sub(1, Ordering::AcqRel);
            debug!(
                link = link.0,
                "the host reported a link under a handle already open; refusing it"
            );
            return false;
        }
        if self.opened.try_send(Opened { opening, link }).is_err() {
            // A close reported meanwhile took the entry and queued a close,
            // and the endpoint retires the link when it takes that close.
            if self.shared.live.remove(&link.0).is_some() {
                self.shared.outstanding.fetch_sub(1, Ordering::AcqRel);
            }
            return false;
        }
        true
    }

    /// The channel the node asked for with `request` could not be opened.
    pub fn open_failed(&self, request: LinkRequest) {
        self.release(request);
    }

    /// `link` received `bytes`. Report them only once the report that
    /// opened `link` ([`Self::opened`] or [`Self::accepted`]) returned true:
    /// the far end may send the moment its own node takes the link, so the
    /// host holds what arrives before then and reports it after, in order.
    /// Reported earlier, the bytes may be refused as [`Received::Unknown`]
    /// or reach the node ahead of the link and be dropped, and nothing sends
    /// them again.
    pub fn received(&self, link: LinkId, bytes: &[u8]) -> Received {
        if self.shared.live.get(&link.0).is_none() {
            return Received::Unknown;
        }
        let held = self
            .shared
            .inbound_bytes
            .fetch_add(bytes.len(), Ordering::AcqRel);
        if held + bytes.len() > INBOUND_BUDGET && held > 0 {
            self.shared
                .inbound_bytes
                .fetch_sub(bytes.len(), Ordering::AcqRel);
            self.shared.paused.push(link);
            // The endpoint may have taken every byte and looked at `paused`
            // between the check above and the push, and now wait with
            // nothing queued.
            self.wake();
            return Received::Full;
        }
        if self
            .inbound
            .send(Inbound {
                link,
                bytes: bytes.to_vec(),
            })
            .is_err()
        {
            self.shared
                .inbound_bytes
                .fetch_sub(bytes.len(), Ordering::AcqRel);
            return Received::Unknown;
        }
        Received::Taken
    }

    /// `link` closed, whoever closed it. Every link the host reported open
    /// is reported closed exactly once, and only once the report that
    /// opened it returned true: a channel that closes while that report is
    /// still running is held until it returns, then reported (or, when it
    /// returned false, not at all). From then on a close is taken at once,
    /// even before the node has looked at the link.
    pub fn closed(&self, link: LinkId) {
        if self.shared.live.remove(&link.0).is_none() {
            return;
        }
        // At most MAX_OUTSTANDING ids are handed out and not yet retired, and
        // each sends one close, so this queue of that size has room.
        if self.closes.try_send(link).is_err() {
            self.shared.retired();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepted(links: &LocalLinks, link: u64) -> LinkId {
        let link = LinkId(link);
        assert!(
            links.accepted(DeviceToken(1), link),
            "room for one more link"
        );
        link
    }

    #[test]
    fn a_refused_link_wakes_the_endpoint_once_until_it_looks_again() {
        let (links, mut queues, shared) = LocalLinks::queues();
        let (a, b, c) = (
            accepted(&links, 1),
            accepted(&links, 2),
            accepted(&links, 3),
        );
        assert_eq!(links.received(a, &vec![0; INBOUND_BUDGET]), Received::Taken);

        assert_eq!(links.received(a, &[0]), Received::Full);
        assert!(
            queues.wakes.try_recv().is_ok(),
            "a paused link wakes the endpoint"
        );

        // The endpoint has not looked yet: the wake it has still covers b.
        assert_eq!(links.received(b, &[0]), Received::Full);
        assert!(queues.wakes.try_recv().is_err());

        // Once it has looked, a link paused after needs a wake of its own.
        shared.woken();
        assert_eq!(links.received(c, &[0]), Received::Full);
        assert!(queues.wakes.try_recv().is_ok());
    }

    #[test]
    fn a_link_the_node_refuses_releases_its_request() {
        let (links, mut queues, shared) = LocalLinks::queues();
        for link in 0..MAX_OUTSTANDING as u64 {
            accepted(&links, link);
        }
        assert!(!links.opened(LinkRequest(7), LinkId(1000)));
        assert!(queues.wakes.try_recv().is_ok(), "the endpoint is woken");
        assert_eq!(shared.released(), vec![LinkRequest(7)]);
        assert!(shared.released().is_empty(), "a request is released once");
    }

    #[test]
    #[mantra_macros::req_test("defra.proximity.host.handles")]
    fn a_handle_already_open_is_refused_and_the_open_link_goes_on() {
        let (links, mut queues, shared) = LocalLinks::queues();
        let link = accepted(&links, 5);
        assert!(!links.opened(LinkRequest(7), link));
        assert!(!links.accepted(DeviceToken(2), link));
        assert_eq!(shared.released(), vec![LinkRequest(7)]);
        assert!(matches!(
            queues.opened.try_recv(),
            Ok(Opened {
                opening: Opening::Accepted(DeviceToken(1)),
                link: LinkId(5)
            })
        ));
        assert!(
            queues.opened.try_recv().is_err(),
            "only the first is reported"
        );
        assert_eq!(links.received(link, b"still open"), Received::Taken);
    }

    #[test]
    #[mantra_macros::req_test("defra.proximity.host.handles")]
    fn a_second_report_of_the_same_open_keeps_its_request() {
        let (links, mut queues, shared) = LocalLinks::queues();
        assert!(links.opened(LinkRequest(7), LinkId(5)));
        assert!(!links.opened(LinkRequest(7), LinkId(5)));
        assert!(
            shared.released().is_empty(),
            "the first report still holds the request"
        );
        assert!(matches!(
            queues.opened.try_recv(),
            Ok(Opened {
                opening: Opening::Asked(LinkRequest(7)),
                link: LinkId(5)
            })
        ));
    }

    #[test]
    fn a_failed_open_is_released_however_full_the_node_is() {
        let (links, _queues, shared) = LocalLinks::queues();
        for request in 0..1000 {
            links.open_failed(LinkRequest(request));
        }
        assert_eq!(shared.released().len(), 1000);
    }

    #[test]
    fn the_endpoint_sees_each_devices_latest_report_once() {
        let (links, mut queues, shared) = LocalLinks::queues();
        let near = pinc::node_to_string(&pinc::NodeId {
            alg: pinc_crypto::IdentityAlg::Ed25519,
            bytes: [7; 32],
        });
        links.discovered(DeviceToken(1), &near);
        links.lost(DeviceToken(1));
        links.discovered(DeviceToken(2), "not a peer id");
        assert!(queues.wakes.try_recv().is_ok(), "the endpoint is woken");
        assert_eq!(shared.sightings(), vec![(DeviceToken(1), Sighting::Gone)]);
        assert!(shared.sightings().is_empty(), "a report is taken once");

        links.discovered(DeviceToken(1), &near);
        assert!(matches!(
            shared.sightings().as_slice(),
            [(DeviceToken(1), Sighting::Near(_))]
        ));
    }

    #[test]
    #[mantra_macros::req_test("defra.proximity.host.reports")]
    fn a_loss_replaced_by_a_newer_sighting_still_reaches_the_endpoint() {
        let (links, _queues, shared) = LocalLinks::queues();
        let near = pinc::node_to_string(&pinc::NodeId {
            alg: pinc_crypto::IdentityAlg::Ed25519,
            bytes: [7; 32],
        });
        links.discovered(DeviceToken(1), &near);
        links.lost(DeviceToken(1));
        links.discovered(DeviceToken(1), &near);
        assert!(matches!(
            shared.sightings().as_slice(),
            [
                (DeviceToken(1), Sighting::Gone),
                (DeviceToken(1), Sighting::Near(_))
            ]
        ));
    }

    #[test]
    #[mantra_macros::req_test("defra.proximity.host.reports")]
    fn a_sighting_made_before_a_loss_is_never_taken_after_it() {
        let (links, _queues, shared) = LocalLinks::queues();
        let near = pinc::node_to_string(&pinc::NodeId {
            alg: pinc_crypto::IdentityAlg::Ed25519,
            bytes: [7; 32],
        });
        links.discovered(DeviceToken(1), &near);
        // `lost` has set its mark and not yet written its `Gone`.
        let stamp = links.stamp();
        let _ = shared.losses.insert(1, stamp);
        assert_eq!(shared.sightings(), vec![(DeviceToken(1), Sighting::Gone)]);
        links.write(DeviceToken(1), Sighting::Gone, stamp);
        assert_eq!(shared.sightings(), vec![(DeviceToken(1), Sighting::Gone)]);
    }

    #[test]
    #[mantra_macros::req_test("defra.proximity.host.reports")]
    fn a_sighting_older_than_a_loss_taken_a_look_earlier_is_dropped() {
        let (links, _queues, shared) = LocalLinks::queues();
        let near = pinc::node_to_string(&pinc::NodeId {
            alg: pinc_crypto::IdentityAlg::Ed25519,
            bytes: [7; 32],
        });
        links.discovered(DeviceToken(1), &near);
        assert_eq!(shared.sightings().len(), 1);
        // Seen again, then `lost` sets its mark and has not yet written its
        // `Gone`. The endpoint finds the mark alone: the newer sighting is
        // held back to reach it on a later look.
        links.discovered(DeviceToken(1), &near);
        let stamp = links.stamp();
        let _ = shared.losses.insert(1, stamp);
        let older = shared.sightings.remove(&1).unwrap();
        shared.sighted.push(DeviceToken(1));
        assert_eq!(shared.sightings(), vec![(DeviceToken(1), Sighting::Gone)]);
        // The sighting from before the loss arrives on a later look.
        links.write(DeviceToken(1), older.0, older.1);
        assert!(shared.sightings().is_empty(), "older than the loss taken");
        links.write(DeviceToken(1), Sighting::Gone, stamp);
        assert_eq!(shared.sightings(), vec![(DeviceToken(1), Sighting::Gone)]);
        assert!(shared.floors.is_empty(), "the loss came through");
        links.discovered(DeviceToken(1), &near);
        assert!(matches!(
            shared.sightings().as_slice(),
            [(DeviceToken(1), Sighting::Near(_))]
        ));
    }

    #[test]
    fn reports_are_not_kept_once_nothing_can_take_them() {
        let (links, port) = LocalLinks::new();
        let near = pinc::node_to_string(&pinc::NodeId {
            alg: pinc_crypto::IdentityAlg::Ed25519,
            bytes: [7; 32],
        });
        links.discovered(DeviceToken(1), &near);
        assert_eq!(links.shared.sightings().len(), 1, "a waiting port keeps it");
        drop(port);
        links.discovered(DeviceToken(2), &near);
        links.lost(DeviceToken(3));
        links.open_failed(LinkRequest(1));
        assert!(links.shared.sightings().is_empty());
        assert!(links.shared.losses.is_empty());
        assert!(links.shared.released().is_empty());
    }

    #[test]
    fn paused_links_resume_once_the_bytes_waiting_are_down_to_half() {
        let (links, _queues, shared) = LocalLinks::queues();
        let a = accepted(&links, 1);
        assert_eq!(links.received(a, &vec![0; INBOUND_BUDGET]), Received::Taken);
        assert_eq!(links.received(a, &[0]), Received::Full);

        shared.taken(INBOUND_BUDGET - RESUME_AT - 1);
        assert!(
            shared.unpause().is_empty(),
            "still more than RESUME_AT waits"
        );

        shared.taken(1);
        assert_eq!(shared.unpause(), vec![a]);
        assert!(shared.unpause().is_empty(), "a link is resumed once");
    }
}
