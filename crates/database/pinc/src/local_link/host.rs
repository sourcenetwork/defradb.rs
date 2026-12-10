//! The embedder's side of local links: the [`LinkHost`] it implements, and
//! the [`LocalLinks`] handle it reports to.
//!
//! The host owns the radio: it scans, advertises, opens and accepts
//! channels, and moves bytes. The node owns the policy: which discovered
//! devices get a link, the framing, the identity proof, the limits. Every
//! call in either direction returns at once: the host's calls are made on
//! the endpoint thread, which never waits on the host, and the handle's
//! calls only queue an event for that thread.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use p2p::error::Error;
use rapidhash::fast::RandomState;
use regolith::sync::{ArrayQueue, HopscotchMap, SegQueue};

/// A link, named by the node when the host reports it open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LinkId(pub u64);

/// A nearby device, named by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceToken(pub u64);

/// The node's request that the host open a link to a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LinkRequest(pub u64);

/// What became of bytes the node gave the host to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostSend {
    /// The host queued them.
    Queued,
    /// The host's queue for the link is full: the bytes are dropped, as a
    /// full UDP buffer drops a datagram.
    Full,
    /// The link is gone.
    Gone,
}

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

    /// Queue `bytes` on `link`.
    fn send(&self, link: LinkId, bytes: &[u8]) -> HostSend;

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
/// Discoveries, losses and failed opens waiting for the endpoint, at most.
const CONTROL_CAPACITY: usize = 256;

/// An event of the host for the endpoint thread.
#[derive(Debug)]
pub(super) enum HostEvent {
    Discovered {
        device: DeviceToken,
        hint: pinc::NodeId,
    },
    Lost(DeviceToken),
    Opened {
        request: Option<LinkRequest>,
        device: DeviceToken,
        link: LinkId,
    },
    OpenFailed(LinkRequest),
}

/// Bytes a link received.
#[derive(Debug)]
pub(super) struct Inbound {
    pub link: LinkId,
    pub bytes: Vec<u8>,
}

/// The queues from the handle to the endpoint thread.
pub(crate) struct HostQueues {
    pub(super) events: p2p::rt::mpsc::Receiver<HostEvent>,
    pub(super) closes: p2p::rt::mpsc::Receiver<LinkId>,
    pub(super) inbound: p2p::rt::mpsc::UnboundedReceiver<Inbound>,
    /// One wake at a time, after a link was paused: the endpoint may be
    /// waiting on these queues with nothing else to come
    /// (`proofs/tla/ProximityLinkPause.tla`).
    pub(super) wakes: p2p::rt::mpsc::Receiver<()>,
}

pub(crate) struct Shared {
    next_link: AtomicU64,
    outstanding: AtomicUsize,
    inbound_bytes: AtomicUsize,
    /// The links whose bytes were refused for want of room. A host stops
    /// reading a link once refused, so each live link is here at most once.
    paused: SegQueue<LinkId>,
    /// Requests whose link the node refused in [`LocalLinks::opened`]: the
    /// host reports nothing more about them, so the node releases them
    /// itself. At most one per request the table has open, so bounded by
    /// its `max_links`.
    refused: SegQueue<LinkRequest>,
    /// A wake is on its way to the endpoint and it has not looked at
    /// `paused` or `refused` since: an entry pushed now is seen without
    /// another.
    wake_pending: AtomicBool,
    /// The links the host reported open and not yet closed.
    live: HopscotchMap<u64, (), RandomState>,
}

impl Shared {
    /// `bytes` left the inbound queue.
    pub(super) fn taken(&self, bytes: usize) {
        self.inbound_bytes.fetch_sub(bytes, Ordering::AcqRel);
    }

    /// The requests refused since the last look, to release.
    pub(super) fn refused(&self) -> Vec<LinkRequest> {
        std::iter::from_fn(|| self.refused.pop()).collect()
    }

    /// A wake arrived: the endpoint looks at `paused` and `refused` after
    /// this, so an entry pushed from now on needs a wake of its own.
    pub(super) fn woken(&self) {
        self.wake_pending.store(false, Ordering::Release);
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
    events: p2p::rt::mpsc::Sender<HostEvent>,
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
    /// it, within their bounds.
    pub fn new() -> (Self, LinkPort) {
        let (links, queues, shared) = Self::queues();
        let port = Arc::new(ArrayQueue::new(1));
        let _ = port.push((queues, shared));
        (links, LinkPort { port })
    }

    fn queues() -> (Self, HostQueues, Arc<Shared>) {
        let (events_tx, events_rx) = p2p::rt::mpsc::channel(CONTROL_CAPACITY);
        let (closes_tx, closes_rx) = p2p::rt::mpsc::channel(MAX_OUTSTANDING);
        let (inbound_tx, inbound_rx) = p2p::rt::mpsc::unbounded_channel();
        let (wakes_tx, wakes_rx) = p2p::rt::mpsc::channel(1);
        let shared = Arc::new(Shared {
            next_link: AtomicU64::new(1),
            outstanding: AtomicUsize::new(0),
            inbound_bytes: AtomicUsize::new(0),
            paused: SegQueue::new(),
            refused: SegQueue::new(),
            wake_pending: AtomicBool::new(false),
            live: HopscotchMap::with_hasher(RandomState::default()),
        });
        (
            Self {
                shared: Arc::clone(&shared),
                events: events_tx,
                closes: closes_tx,
                inbound: inbound_tx,
                wakes: wakes_tx,
            },
            HostQueues {
                events: events_rx,
                closes: closes_rx,
                inbound: inbound_rx,
                wakes: wakes_rx,
            },
            shared,
        )
    }

    /// A device is in range and advertises the node `hint`, a peer ID. False
    /// when the node cannot take the report now (the host reports again on
    /// its next sighting), or when `hint` is not a peer ID.
    pub fn discovered(&self, device: DeviceToken, hint: &str) -> bool {
        let Ok(hint) = pinc::node_from_str(&hint.trim().to_ascii_lowercase()) else {
            return false;
        };
        self.events
            .try_send(HostEvent::Discovered { device, hint })
            .is_ok()
    }

    /// A device is out of range. False when the node cannot take the report
    /// now.
    pub fn lost(&self, device: DeviceToken) -> bool {
        self.events.try_send(HostEvent::Lost(device)).is_ok()
    }

    /// The node refused the link `request` asked for: release the request,
    /// or it stays counted against `max_links`.
    fn refuse(&self, request: Option<LinkRequest>) {
        if let Some(request) = request {
            self.shared.refused.push(request);
            self.wake();
        }
    }

    /// Wake the endpoint to look at `paused` and `refused`, unless a wake it
    /// has not seen yet already will. The flag keeps one wake in its queue
    /// at most.
    fn wake(&self) {
        if !self.shared.wake_pending.swap(true, Ordering::AcqRel) {
            let _ = self.wakes.try_send(());
        }
    }

    /// A channel to `device` is up: the one the node asked for with
    /// `request`, or, with `None`, one the device opened. The link's id, or
    /// `None` when the node takes no more links now; the host then closes
    /// the channel and reports nothing more about it, and the node releases
    /// `request` itself. [`LinkHost::send`] can
    /// name the link before this returns: the host queues those bytes too,
    /// since the first is the link's hello, sent once.
    pub fn opened(&self, request: Option<LinkRequest>, device: DeviceToken) -> Option<LinkId> {
        let previous = self.shared.outstanding.fetch_add(1, Ordering::AcqRel);
        if previous >= MAX_OUTSTANDING {
            self.shared.outstanding.fetch_sub(1, Ordering::AcqRel);
            self.refuse(request);
            return None;
        }
        let link = LinkId(self.shared.next_link.fetch_add(1, Ordering::Relaxed));
        // Live before the node hears of it, so bytes the far end sends the
        // moment it learns of the link are taken.
        let _ = self.shared.live.insert(link.0, ());
        if self
            .events
            .try_send(HostEvent::Opened {
                request,
                device,
                link,
            })
            .is_err()
        {
            let _ = self.shared.live.remove(&link.0);
            self.shared.outstanding.fetch_sub(1, Ordering::AcqRel);
            self.refuse(request);
            return None;
        }
        Some(link)
    }

    /// The channel the node asked for with `request` could not be opened.
    pub fn open_failed(&self, request: LinkRequest) -> bool {
        self.events.try_send(HostEvent::OpenFailed(request)).is_ok()
    }

    /// `link` received `bytes`.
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
    /// is reported closed exactly once.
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

    fn opened(links: &LocalLinks) -> LinkId {
        links
            .opened(None, DeviceToken(1))
            .expect("room for one more link")
    }

    #[test]
    fn a_refused_link_wakes_the_endpoint_once_until_it_looks_again() {
        let (links, mut queues, shared) = LocalLinks::queues();
        let (a, b, c) = (opened(&links), opened(&links), opened(&links));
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
        for _ in 0..MAX_OUTSTANDING {
            opened(&links);
        }
        assert_eq!(links.opened(Some(LinkRequest(7)), DeviceToken(2)), None);
        assert!(queues.wakes.try_recv().is_ok(), "the endpoint is woken");
        assert_eq!(shared.refused(), vec![LinkRequest(7)]);
        assert!(shared.refused().is_empty(), "a request is released once");
    }

    #[test]
    fn paused_links_resume_once_the_bytes_waiting_are_down_to_half() {
        let (links, _queues, shared) = LocalLinks::queues();
        let a = opened(&links);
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
