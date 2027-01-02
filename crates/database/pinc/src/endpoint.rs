//! The endpoint task: one pinc endpoint on one edge thread.
//!
//! [`spawn_endpoint`] binds a nuclei UDP socket and builds the endpoint on a
//! thread of the edge ([`edge::Edge::spawn_pinned`]). Everything pinc hands
//! out (`Endpoint`, `Connection`, streams) is `!Send` and stays there: the
//! command loop, the accept loop, one task per connection and per stream,
//! all spawned local to that thread. Nothing enters `edge::compat`.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt;
use nuclei::task::JoinSet;
use pinc::{Connection, Hosted, NodeAddr, NodeId};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use tracing::{debug, warn};

use p2p::access::ReplicatorRegistry;
use p2p::error::{Error, Result};
use p2p::rt::{mpsc, oneshot};
use p2p::sync::DispatchSender;
use p2p::transport::{MessageId, PeerAddr, PeerConnectionInfo, PeerId, TransportEvent};

use super::addr::{advertised, node_id, node_to_peer_id, socket_addrs};
use super::admission::Allowlist;
use super::admission_probe::{confirm_serving, AdmissionCheck};
use super::carrier_stream::CarrierStream;
use super::command::{Command, Reply};
use super::config::PincEndpointConfig;
use super::directory::PeerDirectory;
use super::disconnect_gate::{DisconnectGate, PincAdmission};
use super::fetch_stats::FetchStats;
use super::hub_ticket::hubs;
use super::identity::pinc_identity;
use super::inbound_budget::InboundBudget;
use super::local_link::bridge::LinkBridge;
use super::local_link::io::RoutedIo;
use super::local_link::LinkAddr;
use super::node_carrier;
use super::reply_table::ReplyTable;
use super::seen_addr::AddrSource;
use super::services::ALPN_MUX;
use super::stream_protocols::{StreamProtocols, MAX_STREAMS_PER_CONNECTION};
use super::token::PincResponseToken;
use super::topics::{OutboundTopicBudget, PublishCounters};
use super::transport::PincTransport;
use super::udp_ports::UdpPorts;
use super::wire::pinc_error;
use super::{Error as PincError, Result as PincResult};

pub(super) use super::services::MAX_TOPIC_MESSAGE;

/// The endpoint's sizes: `connections` sessions, [`MAX_STREAMS_PER_CONNECTION`]
/// streams per connection, `topics` tracked topics, and [`MAX_TOPIC_MESSAGE`].
pub(super) fn limits(connections: usize, topics: usize) -> pinc::Limits {
    pinc::Limits {
        connections,
        streams: MAX_STREAMS_PER_CONNECTION,
        topics,
        topic_message: MAX_TOPIC_MESSAGE,
        ..pinc::Limits::default()
    }
}

/// Events each dispatch class may queue before its senders wait.
const EVENT_LANE_CAPACITY: usize = 64;
/// Commands the facade may queue before its callers wait.
const COMMAND_CAPACITY: usize = 256;
/// Replies owed at once; a request past this is refused busy.
const MAX_PENDING_REPLIES: usize = 4096;
/// Callers waiting for a peer to connect.
const MAX_CONNECT_WAITERS: usize = 1024;
/// How long a reply stream is held for the engine's answer.
pub(super) const REPLY_DEADLINE: Duration = Duration::from_secs(60);
/// How often owed replies past their deadline are reset.
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The close code of a `DisconnectPeers`: the peer reads the hang-up as
/// deliberate and keeps this node quiet (#3510). Distinct from pinc's DENIED
/// (3) and BUSY (0x42), and from 0, which every other close and a drop carry.
pub(super) const CLOSE_DISCONNECTED: u64 = 8;

/// Whether a dial ending in `error` heard nothing from the peer: it timed out
/// or no address could be reached, so the flow itself may be dead. A refusal,
/// or a connection the peer closed, is the peer answering.
pub(super) fn dial_ended_without_answer(error: &pinc::Error) -> bool {
    matches!(
        error.kind(),
        pinc::ErrorKind::TimedOut | pinc::ErrorKind::Unreachable
    )
}

/// Whether `connection` ended because its peer ran `DisconnectPeers`.
pub(super) fn hung_up_on<H>(connection: &Connection<H>) -> bool
where
    H: Hosted,
{
    matches!(
        connection.close_reason().map(|error| error.kind()),
        Some(pinc::ErrorKind::Closed {
            code: CLOSE_DISCONNECTED,
            by_peer: true,
        })
    )
}

pub type EventSender = DispatchSender<TransportEvent<PincResponseToken>>;
pub type EventReceiver = p2p::sync::DispatchReceiver<TransportEvent<PincResponseToken>>;

/// The endpoint's discovery: records seen on this node's connections.
pub(super) type Discovery = pinc::Records<PeerDirectory>;
pub(super) type Ep<H> = pinc::Endpoint<H, Discovery>;

/// Spawn the endpoint on a thread of `edge` and return its facade, the
/// transport events, the replicator registry the coordinator shares, and the
/// task, which ends after `shutdown` or once the edge closes.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "the returned edge task retains its edge-owned join and cancellation contract"
    )
)]
pub async fn spawn_endpoint(
    config: PincEndpointConfig,
    edge: edge::Edge,
) -> PincResult<(
    PincTransport,
    EventReceiver,
    Arc<ReplicatorRegistry>,
    edge::Task<()>,
)> {
    let (event_tx, event_rx) =
        p2p::sync::dispatch_queue::<TransportEvent<PincResponseToken>>(EVENT_LANE_CAPACITY);
    spawn_endpoint_with_events(config, edge, event_tx, event_rx).await
}

pub(super) async fn spawn_endpoint_with_events(
    config: PincEndpointConfig,
    edge: edge::Edge,
    event_tx: EventSender,
    event_rx: EventReceiver,
) -> PincResult<(
    PincTransport,
    EventReceiver,
    Arc<ReplicatorRegistry>,
    edge::Task<()>,
)> {
    PincEndpointConfig::check_max_topics(config.max_topics)?;
    let (command_tx, command_rx) = mpsc::channel::<Command>(COMMAND_CAPACITY);
    let (running, stopped) = oneshot::channel::<()>();
    let (ready_tx, ready_rx) = oneshot::channel::<PincResult<SocketAddr>>();
    let replicators = Arc::new(ReplicatorRegistry::new());
    let publishes = Arc::new(PublishCounters::default());
    let fetch_stats = Arc::new(FetchStats::default());
    let seeds = config.seeds.clone();
    let task_edge = edge.clone();
    let commands = command_tx.clone();
    let counters = Arc::clone(&publishes);
    let stats = Arc::clone(&fetch_stats);
    let task = edge
        .spawn_pinned(move || {
            run(
                config, task_edge, command_rx, commands, event_tx, running, ready_tx, counters,
                stats,
            )
        })
        .within(Duration::MAX);
    match ready_rx.await {
        Ok(Ok(local)) => debug!(%local, "pinc endpoint bound"),
        Ok(Err(error)) => return Err(error),
        Err(_) => {
            return Err(Error::Transport(
                "the pinc endpoint stopped before it was bound".to_owned(),
            )
            .into())
        }
    }
    let transport = PincTransport::new(
        (command_tx, stopped.shared()),
        &seeds,
        Arc::clone(&replicators),
        publishes,
        fetch_stats,
    )?;
    Ok((transport, event_rx, replicators, task))
}

/// The host's I/O for pinc: one nuclei UDP socket and nuclei's clock.
#[cfg(any(test, feature = "hub"))]
pub(super) struct NucleiIo {
    pub(super) socket: Rc<nuclei::Handle<std::net::UdpSocket>>,
}

#[cfg(any(test, feature = "hub"))]
impl pinc::Io for NucleiIo {
    async fn recv(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr, usize)> {
        let (n, from) = self.socket.recv_from(buf).await?;
        Ok((n, from, n))
    }

    async fn send(&self, buf: &[u8], to: SocketAddr, segment: usize) -> std::io::Result<usize> {
        // One datagram per call: pinc is built with no segmentation offload,
        // so a transmit is one datagram of `segment` bytes.
        let mut sent = 0;
        for datagram in buf.chunks(segment.max(1)) {
            self.socket.send_to(datagram, to).await?;
            sent += 1;
        }
        Ok(sent)
    }

    async fn sleep(&self, at: Instant) {
        nuclei::time::sleep_until_precise(at).await;
    }
}

/// Read one carrier's next bytes into `buf`, which pinc hands back.
async fn read_carrier(
    stream: &CarrierStream,
    mut buf: Vec<u8>,
) -> (std::io::Result<usize>, Vec<u8>) {
    let read = stream.read(&mut buf).await;
    (read, buf)
}

/// Write one carrier's `buf` from `from`, which pinc hands back.
async fn write_carrier(
    stream: &CarrierStream,
    buf: Vec<u8>,
    from: usize,
) -> (std::io::Result<usize>, Vec<u8>) {
    let slice = buf.get(from..).unwrap_or_default();
    let wrote = stream.write(slice).await;
    (wrote, buf)
}

/// End one carrier's stream.
async fn close_carrier(stream: CarrierStream) {
    stream.shutdown().await;
}

#[allow(clippy::too_many_arguments)]
async fn run(
    config: PincEndpointConfig,
    edge: edge::Edge,
    command_rx: mpsc::Receiver<Command>,
    commands: mpsc::Sender<Command>,
    events: EventSender,
    running: oneshot::Sender<()>,
    ready: oneshot::Sender<PincResult<SocketAddr>>,
    publishes: Arc<PublishCounters>,
    fetch_stats: Arc<FetchStats>,
) {
    let built = async {
        let stream_protocols = StreamProtocols::new(config.stream_protocols.clone())?;
        let socket = nuclei::Handle::<std::net::UdpSocket>::bind(config.bind)
            .await
            .map_err(|source| PincError::Bind {
                socket: "pinc socket",
                address: config.bind,
                source,
            })?;
        let local = socket.local_addr().map_err(PincError::LocalAddress)?;
        let ports = UdpPorts::new(Rc::new(socket));
        let links = match &config.links {
            Some(links) => {
                links.validate()?;
                let (queues, shared) = links.port.take().ok_or_else(|| {
                    Error::InvalidConfig("a local links port serves one endpoint".to_string())
                })?;
                let (bridge, io) = LinkBridge::new(
                    Arc::clone(&links.host),
                    links.max_links,
                    shared,
                    super::identity::PincIdentity::from_seeds(&config.seeds)?,
                    local.is_ipv6(),
                );
                Some((bridge, io, queues))
            }
            None => None,
        };
        let allowlist = Allowlist::from_config(&config.allowlist)?;
        let gate = DisconnectGate::default();
        let directory = PeerDirectory::default();
        let (rels, wss) = hubs(&config.hubs)?;
        let base = pinc::Pinc::builder()
            .identity(pinc_identity(&config.seeds)?)
            .alpn(ALPN_MUX)
            .local_addr(local)
            .limits(limits(config.max_connections, config.max_topics))
            .relays(rels.clone())
            .discovery(pinc::Records::new(directory.clone()))
            .acp(PincAdmission {
                allowlist: allowlist.clone(),
                gate: gate.clone(),
            });
        // A hub named by a carrier ticket (tcp://, ws:// or wss://) is
        // reached over a carrier these closures open. Installing them always
        // costs nothing for a hub that names UDP alone: pinc asks for an open
        // only for a relay that has a carrier address.
        let tls = node_carrier::HubTls::build(config.hub_ca.as_deref(), wss).await?;
        let open = async move |relay: &pinc::Relay, kind: pinc::CarrierKind| {
            node_carrier::dial_carrier(relay, kind, tls.as_ref()).await
        };
        let ep = base
            .carriers(open, read_carrier, write_carrier, close_carrier)
            .build_io(RoutedIo {
                ports: ports.clone(),
                links: links.as_ref().map(|(_, io, _)| Rc::clone(io)),
            })
            .map_err(|source| PincError::protocol("pinc endpoint", source))?;
        Ok::<_, PincError>((
            ep,
            ports,
            allowlist,
            gate,
            directory,
            !config.hubs.is_empty(),
            stream_protocols,
            links.map(|(bridge, _, queues)| (bridge, queues)),
        ))
    }
    .await;
    let (ep, ports, allowlist, gate, directory, has_hubs, stream_protocols, links) = match built {
        Ok(built) => built,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let advertised = advertised(ep.local_addr(), &config.public_addrs);
    if advertised.is_empty() {
        warn!(
            bind = %config.bind,
            "the pinc endpoint binds every interface but the host has no address another host can reach: \
             peers can dial it only through a hub"
        );
    }
    let node = Rc::new(Node {
        ep,
        edge,
        events,
        commands,
        ports,
        allowlist,
        gate,
        directory,
        identity: config.node_identity.clone(),
        peers: RefCell::new(RapidHashMap::new()),
        replies: ReplyTable::new(MAX_PENDING_REPLIES),
        budget: Arc::new(InboundBudget::default()),
        tasks: RefCell::new(JoinSet::new()),
        waiters: RefCell::new(Vec::new()),
        syncs: RefCell::new(RapidHashMap::new()),
        raw_topics: RefCell::new(RapidHashSet::new()),
        subscribed: RefCell::new(RapidHashSet::new()),
        fanout: RefCell::new(RapidHashMap::new()),
        max_fanout: super::topics::fanout_limit(config.max_topics),
        has_hubs,
        joining: RefCell::new(RapidHashMap::new()),
        confirmed: RefCell::new(RapidHashSet::new()),
        next_query: Cell::new(1),
        next_connection: Cell::new(1),
        next_message: Cell::new(1),
        stream_protocols,
        advertised,
        max_tasks: config.max_tasks,
        block_sync_timeout: config.block_sync_timeout,
        request_write_timeout: config.request_write_timeout,
        publishes,
        fetch_stats,
        outbound_topics: OutboundTopicBudget::new(config.outbound_topic_bytes),
        direct_send_retry_base: config.direct_send_retry_base,
    });
    if let Some((bridge, queues)) = links {
        let linker = Rc::clone(&node);
        node.spawn(async move { linker.run_links(bridge, queues).await });
    }
    let _ = ready.send(Ok(node.ep.local_addr()));
    let reply = node.serve(command_rx, running).await;
    if let Some(reply) = reply {
        let _ = reply.send(Ok(()));
    }
}

/// One live connection to a peer.
pub(super) struct Link<H>
where
    H: Hosted,
{
    pub(super) serial: u64,
    pub(super) connection: Connection<H>,
    pub(super) source: AddrSource,
    pub(super) since: Instant,
}

/// The endpoint and everything it owns, on its one thread.
pub(super) struct Node<H>
where
    H: Hosted + 'static,
{
    pub(super) ep: Ep<H>,
    pub(super) edge: edge::Edge,
    /// The UDP sockets, the listening one and the spare a dead flow moves to.
    pub(super) ports: Rc<UdpPorts>,
    pub(super) events: EventSender,
    pub(super) commands: mpsc::Sender<Command>,
    /// The embedder's protocols, served on streams beside Defra's own.
    pub(super) stream_protocols: StreamProtocols,
    pub(super) allowlist: Allowlist,
    /// The peers `DisconnectPeers` keeps away, on this side and the other's.
    pub(super) gate: DisconnectGate,
    pub(super) directory: PeerDirectory,
    pub(super) identity: Option<Arc<identity::RawIdentity>>,
    pub(super) peers: RefCell<RapidHashMap<NodeId, Vec<Link<H>>>>,
    pub(super) replies: ReplyTable<pinc::SendStream<H>>,
    pub(super) budget: Arc<InboundBudget>,
    tasks: RefCell<JoinSet<()>>,
    waiters: RefCell<Vec<(NodeId, Reply<()>)>>,
    pub(super) syncs: RefCell<RapidHashMap<u64, nuclei::task::AbortHandle>>,
    /// Topics whose messages are handed on as raw bytes, never decoded.
    pub(super) raw_topics: RefCell<RapidHashSet<String>>,
    /// The topics the engine subscribed to: the only ones whose messages it
    /// gets.
    pub(super) subscribed: RefCell<RapidHashSet<String>>,
    /// The topics this node published to, each held joined until the instant
    /// it names, so the engine hears who joins and leaves them, as gossipsub
    /// tells a peer's subscriptions on every topic.
    pub(super) fanout: RefCell<RapidHashMap<String, Instant>>,
    /// The most unsubscribed topics held in `fanout` at once, scaled to the
    /// endpoint's configured `max_topics`.
    pub(super) max_fanout: usize,
    /// Whether the endpoint names a hub: only a hub confirms a join.
    pub(super) has_hubs: bool,
    /// The subscribes waiting for a hub to confirm their topic's join.
    pub(super) joining: RefCell<RapidHashMap<String, Vec<oneshot::Sender<()>>>>,
    /// The joined topics a hub confirmed since this node last joined them.
    pub(super) confirmed: RefCell<RapidHashSet<String>>,
    pub(super) next_query: Cell<u64>,
    next_connection: Cell<u64>,
    /// The id of the next message this node names itself: a waiting publish
    /// answered before it is sent, or a topic message received.
    next_message: Cell<u64>,
    /// The addresses peers are told: [`advertised`].
    advertised: Vec<SocketAddr>,
    /// The most tasks at once ([`PincEndpointConfig::max_tasks`]).
    max_tasks: usize,
    /// How long a CAR fetch waits for its blocks.
    pub(super) block_sync_timeout: Duration,
    /// How long writing a request may take once its stream is open.
    pub(super) request_write_timeout: Duration,
    /// The publishes that failed where no caller hears it.
    pub(super) publishes: Arc<PublishCounters>,
    /// How each peer answered this node's CAR fetches.
    pub(super) fetch_stats: Arc<FetchStats>,
    /// Room for direct topic payloads retained by hubless publishes.
    pub(super) outbound_topics: OutboundTopicBudget,
    /// The base pause before a direct topic send retries a busy refusal.
    pub(super) direct_send_retry_base: Duration,
}

/// Reap finished endpoint tasks and check whether room remains for another.
fn has_task_room(tasks: &RefCell<JoinSet<()>>, max_tasks: usize) -> bool {
    let mut tasks = tasks.borrow_mut();
    while let Some(done) = tasks.try_join_next() {
        if let Err(error) = done {
            debug!(%error, "a pinc endpoint task ended without finishing");
        }
    }
    if tasks.len() >= max_tasks {
        warn!(
            tasks = tasks.len(),
            "pinc endpoint has no room for another task"
        );
        return false;
    }
    true
}

/// Spawn one type-erased local task into the endpoint's `JoinSet`.
fn spawn_local_boxed(
    tasks: &RefCell<JoinSet<()>>,
    future: futures::future::LocalBoxFuture<'static, ()>,
) -> nuclei::task::AbortHandle {
    // This runs on the edge thread the endpoint is pinned to
    // (Edge::spawn_pinned); its tasks are !Send and stay on it.
    #[allow(clippy::disallowed_methods)]
    tasks.borrow_mut().spawn_local(future)
}

impl<H> Node<H>
where
    H: Hosted + 'static,
{
    /// An id for a message pinc gives none to yet: a counter, unique on this
    /// node, rather than a random UUID per message.
    pub(super) fn next_message_id(&self) -> MessageId {
        let n = self.next_message.get();
        self.next_message.set(n.wrapping_add(1));
        MessageId::new(format!("{n:x}"))
    }

    /// Run `future` on this thread, owned by the endpoint: it is cancelled
    /// when the endpoint stops. `None` when too many tasks run already.
    ///
    /// Type-erases the future so lifecycle, connection and control tasks share
    /// a single `nuclei::task::JoinSet` task vtable. Hot per-request spawns
    /// use [`Self::spawn_inline`] to avoid the extra box allocation.
    pub(super) fn spawn<F>(&self, future: F) -> Option<nuclei::task::AbortHandle>
    where
        F: Future<Output = ()> + 'static,
    {
        if !has_task_room(&self.tasks, self.max_tasks) {
            return None;
        }
        Some(spawn_local_boxed(&self.tasks, Box::pin(future)))
    }

    /// Run a hot-path `future` directly inside `JoinSet`'s task allocation
    /// with no extra box, reusing [`has_task_room`] for reaping and admission.
    pub(super) fn spawn_inline<F>(&self, future: F) -> Option<nuclei::task::AbortHandle>
    where
        F: Future<Output = ()> + 'static,
    {
        if !has_task_room(&self.tasks, self.max_tasks) {
            return None;
        }
        // This runs on the edge thread the endpoint is pinned to
        // (Edge::spawn_pinned); its tasks are !Send and stay on it.
        #[allow(clippy::disallowed_methods)]
        Some(self.tasks.borrow_mut().spawn_local(future))
    }

    async fn serve(
        self: Rc<Self>,
        mut command_rx: mpsc::Receiver<Command>,
        running: oneshot::Sender<()>,
    ) -> Option<Reply<()>> {
        let runner = Rc::clone(&self);
        self.spawn(async move {
            if let Err(error) = runner.ep.run().await {
                warn!(%error, "pinc endpoint failed");
            }
        });
        let acceptor = Rc::clone(&self);
        self.spawn(async move { acceptor.accept_loop().await });
        let sweeper = Rc::clone(&self);
        self.spawn(async move { sweeper.sweep_loop().await });
        let topics = Rc::clone(&self);
        self.spawn(async move { topics.topic_events().await });

        let local = node_to_peer_id(&self.ep.id());
        let listening = PeerAddr::new(self.listen_addr().ticket());
        if self
            .events
            .send(TransportEvent::Listening(listening))
            .await
            .is_err()
        {
            warn!("Event channel closed, cannot emit Listening event");
        }
        debug!(peer_id = %local, "pinc endpoint serving");

        let closing = self.edge.closing().fuse();
        futures::pin_mut!(closing);
        let mut shutdown_reply = None;
        loop {
            if running.is_closed() {
                break;
            }
            futures::select! {
                command = command_rx.recv().fuse() => {
                    let Some(command) = command else { break };
                    if let Command::Shutdown { reply } = command {
                        shutdown_reply = Some(reply);
                        break;
                    }
                    Rc::clone(&self).handle(command).await;
                }
                () = closing => break,
            }
        }
        drop(command_rx);
        drop(running);
        for (_, sync) in self.syncs.borrow_mut().drain() {
            sync.abort();
        }
        // The sessions close before the tasks end. A task dropped first drops
        // the pinc send halves it holds, and pinc finishes a dropped send half
        // cleanly: a stream cut short by the shutdown would read as a whole
        // one if its end reached the peer ahead of the goodbye.
        self.ep.close().await;
        // Every task holds the node; they end next, so the socket closes with
        // the node when this returns, before the caller hears the shutdown.
        let mut tasks = std::mem::replace(&mut *self.tasks.borrow_mut(), JoinSet::new());
        tasks.shutdown().await;
        debug!(peer_id = %local, "pinc endpoint stopped");
        shutdown_reply
    }

    /// This node's address as it tells peers: its id, the addresses it
    /// advertises and its hubs.
    fn listen_addr(&self) -> NodeAddr {
        let mut addr = self.ep.addr();
        addr.direct.clone_from(&self.advertised);
        addr
    }

    async fn accept_loop(self: Rc<Self>) {
        while let Some(incoming) = self.ep.accept().await {
            let connection = incoming.into_connection();
            // pinc asked the allowlist, the revocation bar and the disconnect
            // gate before the session came up; nothing refused reaches here.
            // A peer this node kept quiet dialed it: it lifted its own
            // disconnect, so this node may dial it again.
            if self.gate.clear_quiet(&connection.remote()) {
                self.ep.admission_changed(&connection.remote());
            }
            self.connected(connection, AddrSource::Seen).await;
        }
    }

    async fn sweep_loop(self: Rc<Self>) {
        loop {
            p2p::rt::time::sleep(SWEEP_INTERVAL).await;
            self.expire_fanout(Instant::now()).await;
            for mut stream in self.replies.sweep(Instant::now()) {
                stream.reset(super::serve::RESET_STALLED).await;
            }
        }
    }

    /// Track `connection`, serve the streams the peer opens on it, give the
    /// peer this node's record, and announce the peer if it is new.
    pub(super) async fn connected(self: &Rc<Self>, connection: Connection<H>, source: AddrSource) {
        let peer = connection.remote();
        let serial = self.next_connection.get();
        self.next_connection.set(serial + 1);
        // The serve task is placed before the link is tracked, so a refusal
        // leaves nothing to undo and announces no disconnect for a peer that
        // was never announced. It does not run before the link is pushed: no
        // await separates the two on this one-thread executor.
        let server = Rc::clone(self);
        let conn = connection.clone();
        if self
            .spawn(async move { server.serve_connection(conn, serial).await })
            .is_none()
        {
            connection.close(0).await;
            return;
        }
        let is_new = {
            let mut peers = self.peers.borrow_mut();
            let links = peers.entry(peer).or_default();
            links.push(Link {
                serial,
                connection: connection.clone(),
                source,
                since: Instant::now(),
            });
            links.len() == 1
        };
        // A seen address waits for the record the peer sends, which tells its
        // listening port from its spare one.
        let stats = if source == AddrSource::Chosen {
            connection.stats().await.ok()
        } else {
            None
        };
        if let Some((_, remote)) = stats.and_then(|stats| stats.route) {
            self.ep.add_address(peer, remote);
            self.ports
                .remember(&node_to_peer_id(&peer).to_string(), remote);
        }
        let announcer = Rc::clone(self);
        let conn = connection.clone();
        self.spawn(async move { announcer.send_record(&conn).await });
        if is_new {
            // Served on both sides from here on, whichever side dialed.
            p2p::model_trace!(Reconnect {
                peer: node_to_peer_id(&peer).to_string(),
                mode: p2p::model_trace::ConnMode::Full,
            });
            let sharer = Rc::clone(self);
            let conn = connection.clone();
            self.spawn(async move { sharer.share_peers(&conn).await });
            self.wake_waiters(&peer);
            if self
                .events
                .send(TransportEvent::PeerConnected(node_to_peer_id(&peer)))
                .await
                .is_err()
            {
                warn!("Event channel closed, cannot emit PeerConnected");
            }
        }
    }

    /// Forget connection `serial` of `peer`; announce the peer gone when it
    /// was its last.
    pub(super) async fn disconnected(&self, peer: &NodeId, serial: u64) {
        drop(self.replies.purge(serial));
        let gone = {
            let mut peers = self.peers.borrow_mut();
            let Some(links) = peers.get_mut(peer) else {
                return;
            };
            let before = links.len();
            links.retain(|link| link.serial != serial);
            if before == links.len() {
                return;
            }
            let gone = links.is_empty();
            if gone {
                peers.remove(peer);
            }
            gone
        };
        if gone {
            p2p::model_trace!(Disconnect {
                peer: node_to_peer_id(peer).to_string(),
            });
        }
        if gone
            && self
                .events
                .send(TransportEvent::PeerDisconnected(node_to_peer_id(peer)))
                .await
                .is_err()
        {
            debug!("Event channel closed, cannot emit PeerDisconnected");
        }
    }

    /// Whether `peer` has a link newer than connection `serial`: it came
    /// back after that connection, so the connection's end is history.
    pub(super) fn has_newer_link(&self, peer: &NodeId, serial: u64) -> bool {
        self.peers
            .borrow()
            .get(peer)
            .is_some_and(|links| links.iter().any(|link| link.serial > serial))
    }

    /// A live connection to `peer`, if one is held.
    pub(super) fn link(&self, peer: &NodeId) -> Option<Connection<H>> {
        self.peers.borrow().get(peer).and_then(|links| {
            links
                .iter()
                .rev()
                .find(|link| link.connection.close_reason().is_none())
                .map(|link| link.connection.clone())
        })
    }

    /// A connection to `peer`: one held, or a new dial to `direct`, else to
    /// what the address book and the records know.
    pub(super) async fn connection(
        self: &Rc<Self>,
        peer: &NodeId,
        direct: Vec<SocketAddr>,
    ) -> Result<Connection<H>> {
        self.connection_checked(peer, direct, AddrSource::Chosen, AdmissionCheck::Answered)
            .await
    }

    /// Like [`Self::connection`], for addresses another node saw `peer` at: they
    /// serve this dial and are not kept.
    pub(super) async fn connection_at_seen(
        self: &Rc<Self>,
        peer: &NodeId,
        seen: Vec<SocketAddr>,
    ) -> Result<Connection<H>> {
        self.connection_checked(peer, seen, AddrSource::Seen, AdmissionCheck::Answered)
            .await
    }

    async fn connection_checked(
        self: &Rc<Self>,
        peer: &NodeId,
        direct: Vec<SocketAddr>,
        source: AddrSource,
        check: AdmissionCheck,
    ) -> Result<Connection<H>> {
        if !self.gate.may_dial(peer) {
            return Err(Error::Transport(format!(
                "peer {} was explicitly disconnected",
                node_to_peer_id(peer)
            )));
        }
        let peer_text = node_to_peer_id(peer).to_string();
        if let Some(connection) = self.link(peer) {
            if matches!(check, AdmissionCheck::Serving) {
                // A failed probe never closes a held link: the peer's refusal
                // already ended it, and any other failure says nothing
                // against a link already carrying traffic.
                confirm_serving(&connection, node_to_peer_id(&self.ep.id()).as_str()).await?;
            }
            return Ok(connection);
        }
        if source == AddrSource::Chosen {
            for addr in &direct {
                self.ep.add_address(*peer, *addr);
                self.ports.remember(&peer_text, *addr);
            }
        }
        let dialed = direct.clone();
        let mut to = NodeAddr::new(*peer);
        to.direct = direct;
        // A dial is handed over before the peer answers when its access was
        // allowed lately. Waiting here keeps every application stream off a
        // resumed connection until the peer answers, so DefraDB emits no 0-RTT
        // application data; pinc does not expose its early_data switch yet
        // (sourcenetwork/pinc#792).
        let dial = async {
            let connection = self.ep.connect(to, ALPN_MUX).await?;
            connection.answered().await?;
            Ok::<_, pinc::Error>(connection)
        };
        let connection = match p2p::rt::time::timeout(CONNECT_TIMEOUT, dial).await {
            Ok(Ok(connection)) => {
                self.dial_answered(&peer_text);
                connection
            }
            Ok(Err(error)) => {
                // A refusal is the peer answering: the flow works both ways.
                if dial_ended_without_answer(&error) {
                    self.dial_missed(&peer_text, &dialed).await;
                } else {
                    self.dial_answered(&peer_text);
                }
                return Err(match check {
                    AdmissionCheck::Serving => super::admission_probe::dial_error(error),
                    AdmissionCheck::Answered => pinc_error("dial", error),
                });
            }
            Err(_) => {
                self.dial_missed(&peer_text, &dialed).await;
                return Err(Error::ConnectionTimeout(peer_text));
            }
        };
        if matches!(check, AdmissionCheck::Serving) {
            if let Err(error) =
                confirm_serving(&connection, node_to_peer_id(&self.ep.id()).as_str()).await
            {
                connection.close(0).await;
                return Err(error);
            }
        }
        self.connected(connection.clone(), source).await;
        Ok(connection)
    }

    /// One dial to `peer`, tried at `dialed`, ended without any answer: count
    /// it, and after a run of them move the peer's addresses to the other
    /// local port before the next dial.
    pub(super) async fn dial_missed(&self, peer: &str, dialed: &[SocketAddr]) {
        let mut remotes = self.ports.remotes_of(peer);
        for addr in dialed {
            if !remotes.contains(addr) {
                remotes.push(*addr);
            }
        }
        self.ports.dial_missed(peer, &remotes).await;
    }

    /// `peer` answered, or refused: the run of unanswered dials ends.
    pub(super) fn dial_answered(&self, peer: &str) {
        self.ports.dial_answered(peer);
    }

    fn wake_waiters(&self, peer: &NodeId) {
        let mut waiters = self.waiters.borrow_mut();
        let mut kept = Vec::with_capacity(waiters.len());
        for (waiting_for, reply) in waiters.drain(..) {
            if waiting_for == *peer {
                let _ = reply.send(Ok(()));
            } else if !reply.is_closed() {
                kept.push((waiting_for, reply));
            }
        }
        *waiters = kept;
    }

    async fn handle(self: Rc<Self>, command: Command) {
        match command {
            Command::OpenStream {
                peer_id,
                addrs,
                protocol,
                request,
                reply,
            } => {
                let opener = Rc::clone(&self);
                self.run_or_busy(reply, async move {
                    opener
                        .open_protocol_stream(&peer_id, addrs, protocol, request)
                        .await
                });
            }
            Command::Dial {
                peer_id,
                addrs,
                explicit,
                reply,
            } => {
                let dialer = Rc::clone(&self);
                self.run_or_busy(reply, async move {
                    let peer = node_id(&peer_id)?;
                    if explicit {
                        if dialer.gate.lift(&peer) {
                            // The gate's answer changed: pinc drops the
                            // answer it cached for the peer.
                            dialer.ep.admission_changed(&peer);
                        }
                    } else if !dialer.gate.may_dial(&peer) {
                        return Err(Error::Transport(format!(
                            "peer {peer_id} was explicitly disconnected"
                        )));
                    }
                    let check = if explicit {
                        AdmissionCheck::Serving
                    } else {
                        AdmissionCheck::Answered
                    };
                    dialer
                        .connection_checked(&peer, socket_addrs(&addrs), AddrSource::Chosen, check)
                        .await?;
                    Ok(())
                });
            }
            Command::Disconnect { peer_id, reply } => {
                let result = match node_id(&peer_id) {
                    Ok(peer) => {
                        self.hang_up(&peer).await;
                        Ok(())
                    }
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            Command::DisconnectGate { reply } => {
                let _ = reply.send(Ok(self.gate.snapshot()));
            }
            Command::AllowPeer {
                peer_id,
                authority,
                reply,
            } => {
                let _ = reply.send(self.allow(&peer_id, authority));
            }
            Command::DenyPeer { peer_id, reply } => {
                let result = match node_id(&peer_id) {
                    Ok(peer) => self.deny(&peer).await,
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            Command::IsPeerRevoked { peer_id, reply } => {
                let _ = reply.send(node_id(&peer_id).map(|peer| self.ep.is_revoked(&peer)));
            }
            Command::ConnectedPeers { reply } => {
                let peers = self.peers.borrow().keys().map(node_to_peer_id).collect();
                let _ = reply.send(Ok(peers));
            }
            Command::PublishReaches { reply } => {
                let _ = reply.send(Ok(self.publish_reaches()));
            }
            #[cfg(test)]
            Command::Record { peer_id, reply } => {
                let record = match node_id(&peer_id) {
                    Ok(peer) => Ok(self.directory.get(&peer)),
                    Err(error) => Err(error),
                };
                let _ = reply.send(record);
            }
            #[cfg(test)]
            Command::ForceSpare {
                peer_id,
                addr,
                reply,
            } => {
                let result = match node_id(&peer_id) {
                    Ok(peer) => {
                        self.ports
                            .move_to_spare(&node_to_peer_id(&peer).to_string(), addr)
                            .await;
                        Ok(())
                    }
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            #[cfg(test)]
            Command::Remotes { peer_id, reply } => {
                let result = match node_id(&peer_id) {
                    Ok(peer) => Ok(self.ports.remotes_of(&node_to_peer_id(&peer).to_string())),
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            Command::WaitConnected { peer_id, reply } => match node_id(&peer_id) {
                Ok(peer) if self.link(&peer).is_some() => {
                    let _ = reply.send(Ok(()));
                }
                Ok(peer) => {
                    let mut waiters = self.waiters.borrow_mut();
                    waiters.retain(|(_, waiting)| !waiting.is_closed());
                    if waiters.len() >= MAX_CONNECT_WAITERS {
                        drop(waiters);
                        let _ = reply.send(Err(Error::Transport(
                            "too many callers are waiting for a pinc peer".to_owned(),
                        )));
                    } else {
                        waiters.push((peer, reply));
                    }
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            },
            Command::PeerConnection { peer_id, reply } => {
                let result = match node_id(&peer_id) {
                    Ok(peer) => Ok(self.connection_info(&peer).await),
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            Command::InboundBudget { reply } => {
                let _ = reply.send(Ok(self.budget.snapshot().to_vec()));
            }
            Command::ListenAddresses { reply } => {
                let addrs = self
                    .advertised
                    .iter()
                    .map(|socket| PeerAddr::new(socket.to_string()))
                    .collect();
                let _ = reply.send(Ok(addrs));
            }
            Command::PeerAddresses { reply } => {
                let mut addrs = Vec::new();
                for (peer, links) in self.peers.borrow().iter() {
                    if let Some(link) = links.first() {
                        addrs.push(format!(
                            "{}{}",
                            pinc::node_to_string(peer),
                            if link.connection.is_dialer() {
                                " (dialed)"
                            } else {
                                ""
                            }
                        ));
                    }
                }
                let _ = reply.send(Ok(addrs));
            }
            Command::NetworkChange { reply } => {
                self.ep.network_change().await;
                let _ = reply.send(Ok(()));
            }
            Command::Request {
                peer_id,
                tag,
                body,
                outbound,
                reply,
            } => {
                let requester = Rc::clone(&self);
                let spawned = self.spawn_inline(async move {
                    requester
                        .request(peer_id, tag, body.into(), outbound, reply)
                        .await;
                });
                if spawned.is_none() {
                    // The reply sender went with the refused future; the caller
                    // sees the channel close.
                    debug!("pinc request refused: no room for its task");
                }
            }
            Command::Reply { id, body, reply } => {
                let Some(stream) = self.replies.take(id) else {
                    let _ = reply.send(Err(Error::ResponseSend(
                        "the request's stream is gone: its connection ended or its deadline passed"
                            .to_owned(),
                    )));
                    return;
                };
                self.spawn_inline(async move {
                    let _ = reply.send(super::serve::write_reply(stream, body).await);
                });
            }
            Command::DropReply { id } => {
                if let Some(mut stream) = self.replies.take(id) {
                    self.spawn(async move { stream.reset(super::serve::RESET_DROPPED).await });
                }
            }
            Command::SyncBlocks {
                request,
                providers,
                reply,
            } => {
                let query_id = p2p::QueryId(self.next_query.get());
                self.next_query.set(query_id.0 + 1);
                let syncer = Rc::clone(&self);
                let handle = self.spawn(async move {
                    syncer.block_sync(query_id, request, providers).await;
                });
                match handle {
                    Some(handle) => {
                        let mut syncs = self.syncs.borrow_mut();
                        syncs.retain(|_, sync| !sync.is_finished());
                        syncs.insert(query_id.0, handle);
                        let _ = reply.send(Ok(query_id));
                    }
                    None => {
                        let _ = reply.send(Err(Error::Transport(
                            "no room for another pinc block sync".to_owned(),
                        )));
                    }
                }
            }
            Command::CancelSync { query_id, reply } => {
                let cancelled = self
                    .syncs
                    .borrow_mut()
                    .remove(&query_id.0)
                    .inspect(|sync| sync.abort());
                let _ = reply.send(Ok(cancelled.is_some()));
            }
            Command::Subscribe { topic, raw, reply } => self.subscribe(topic, raw, reply).await,
            Command::Unsubscribe { topic, reply } => self.unsubscribe(&topic, reply).await,
            Command::RegisterRawTopic { topic, reply } => {
                self.register_raw_topic(topic);
                let _ = reply.send(Ok(()));
            }
            Command::Publish {
                topic,
                payload,
                wait,
                reply,
            } => self.publish(topic, payload, wait, reply).await,
            Command::TopicPeers { topic, reply } => {
                let _ = reply.send(Ok(self.topic_peers(&topic)));
            }
            Command::Shutdown { reply } => {
                let _ = reply.send(Ok(()));
            }
        }
    }

    /// Run `work` as a task and answer `reply` with its result, or answer
    /// busy when there is no room for the task.
    fn run_or_busy<T, E, F>(&self, reply: oneshot::Sender<PincResult<T, E>>, work: F)
    where
        T: 'static,
        E: From<Error> + 'static,
        F: Future<Output = PincResult<T, E>> + 'static,
    {
        let reply = Rc::new(Cell::new(Some(reply)));
        let answer = Rc::clone(&reply);
        let spawned = self.spawn(async move {
            let result = work.await;
            if let Some(reply) = answer.take() {
                let _ = reply.send(result);
            }
        });
        if spawned.is_none() {
            if let Some(reply) = reply.take() {
                let _ = reply.send(Err(Error::Transport(
                    "the pinc endpoint is busy".to_owned(),
                )
                .into()));
            }
        }
    }

    fn allow(&self, peer_id: &PeerId, authority: super::AdmissionAuthority) -> Result<()> {
        let peer = node_id(peer_id)?;
        if !authority.may_admit() {
            return Err(Error::Transport(format!(
                "cannot admit peer {peer_id}: caller is not authorized to admit peers"
            )));
        }
        if self.ep.is_revoked(&peer) && !authority.may_revoke() {
            return Err(Error::Transport(format!(
                "cannot admit peer {peer_id}: the peer is revoked, and lifting a revocation \
                 needs the same authority that can revoke one"
            )));
        }
        // One thread runs both, so nothing lands between these two.
        self.allowlist.allow(peer);
        self.ep.unrevoke(&peer);
        // The allowlist's answer changed: pinc drops the deny it cached.
        self.ep.admission_changed(&peer);
        Ok(())
    }

    async fn deny(&self, peer: &NodeId) -> Result<()> {
        // The bar first, so a dial racing this is refused; then every session
        // ends within the call.
        self.ep
            .revoke(peer)
            .await
            .map_err(|error| pinc_error("revoke", error))?;
        self.allowlist.remove(peer);
        self.close_links(peer).await;
        Ok(())
    }

    /// Hang up on `peer` on purpose: block it, and close its links with
    /// [`CLOSE_DISCONNECTED`] so the peer keeps this node quiet in turn.
    /// Idempotent, and blocks the peer with no link up too.
    async fn hang_up(&self, peer: &NodeId) {
        if let Some(evicted) = self.gate.block(*peer) {
            self.ep.admission_changed(&evicted);
        }
        let links: Vec<Connection<H>> = self
            .peers
            .borrow()
            .get(peer)
            .map(|links| links.iter().map(|link| link.connection.clone()).collect())
            .unwrap_or_default();
        for connection in links {
            connection.close(CLOSE_DISCONNECTED).await;
        }
        self.close_links(peer).await;
        // The gate's answer changed: pinc drops the answer it cached, so a
        // dial decided before the hang-up and landing after it is refused.
        self.ep.admission_changed(peer);
    }

    async fn close_links(&self, peer: &NodeId) {
        self.ep.close_peer(peer).await;
        let serials: Vec<u64> = self
            .peers
            .borrow()
            .get(peer)
            .map(|links| links.iter().map(|link| link.serial).collect())
            .unwrap_or_default();
        for serial in serials {
            self.disconnected(peer, serial).await;
        }
    }

    async fn connection_info(&self, peer: &NodeId) -> Option<PeerConnectionInfo> {
        let (connection, open, since) = {
            let peers = self.peers.borrow();
            let links = peers.get(peer)?;
            let link = links.first()?;
            (link.connection.clone(), links.len(), link.since)
        };
        let stats = connection.stats().await.ok();
        let (path, remote_address) = route_path(stats.and_then(|stats| stats.route));
        Some(PeerConnectionInfo {
            path,
            remote_address,
            open_connections: u32::try_from(open).unwrap_or(u32::MAX),
            rtt_micros: stats
                .map(|stats| stats.rtt)
                .filter(|rtt| !rtt.is_zero())
                .map(|rtt| u64::try_from(rtt.as_micros()).unwrap_or(u64::MAX)),
            bytes_sent: stats.map(|stats| stats.bytes_sent),
            bytes_received: stats.map(|stats| stats.bytes_received),
            dialed_by_us: stats.map(|stats| stats.dialed_by_us),
            connected_for_secs: Some(since.elapsed().as_secs()),
        })
    }
}

/// How a connection's active path reaches the peer, and the peer's address
/// on it. A path through a relay carries pinc's synthetic address for the
/// (relay, peer) pair, which locates nothing, so it reports no address.
fn route_path(route: Option<(SocketAddr, SocketAddr)>) -> (&'static str, Option<String>) {
    match route {
        // A local link's address is a relay address of this host's own, so
        // it is told apart first.
        Some((_, remote)) if LinkAddr::is_link(&remote) => ("link", None),
        Some((_, remote)) if pinc_core::is_relay_addr(&remote) => ("relay", None),
        Some((_, remote)) => ("direct", Some(remote.to_string())),
        None => ("direct", None),
    }
}

#[cfg(test)]
mod route_path_tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.cli.hub.relay")]
    fn a_path_through_a_relay_reports_relay_and_no_address() {
        let local = SocketAddr::from(([127, 0, 0, 1], 4000));
        for v6 in [false, true] {
            let relayed = pinc_core::relay_addr(v6, 1, 7);
            assert_eq!(route_path(Some((local, relayed))), ("relay", None));
        }
        let direct = SocketAddr::from(([127, 0, 0, 1], 4001));
        assert_eq!(
            route_path(Some((local, direct))),
            ("direct", Some("127.0.0.1:4001".to_owned()))
        );
    }

    #[test]
    fn a_refusal_is_an_answer_and_a_timeout_is_not() {
        let refused = pinc::Error::new(
            pinc::ErrorKind::Refused,
            "the access check refused the peer",
        );
        assert!(!dial_ended_without_answer(&refused));
        let timed_out =
            pinc::Error::new(pinc::ErrorKind::TimedOut, "the peer did not answer in time");
        assert!(dial_ended_without_answer(&timed_out));
        let unreachable = pinc::Error::new(pinc::ErrorKind::Unreachable, "the handshake failed");
        assert!(dial_ended_without_answer(&unreachable));
        let closed = pinc::Error::new(
            pinc::ErrorKind::Closed {
                code: 0,
                by_peer: true,
            },
            "the peer closed during the handshake",
        );
        assert!(!dial_ended_without_answer(&closed));
    }

    #[test]
    fn a_path_over_a_local_link_reports_link_and_no_address() {
        let local = SocketAddr::from(([127, 0, 0, 1], 4000));
        for v6 in [false, true] {
            let link = LinkAddr {
                slot: 3,
                generation: 1,
            }
            .to_socket(v6);
            assert_eq!(route_path(Some((local, link))), ("link", None));
        }
    }
}
