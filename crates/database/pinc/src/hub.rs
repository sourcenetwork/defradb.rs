//! Hubs: what pinc topic broadcast runs through.
//!
//! A node names its hubs (pinc's relays) when its endpoint is built;
//! subscriptions and publishes go to them, and they push each message to the
//! topic's members. [`spawn_hub`] runs one with no node on top, for a test
//! process or an operator.
//!
//! A hub carries topics only, unless [`HubConfig::relay`] gives it pinc's
//! relay role. Then it also keeps each member's signed record, answers a
//! member's lookup of a peer by id, tells members the address it sees them
//! at, and forwards a session's packets between two members that cannot
//! reach each other directly (behind NATs) until hole punching finds a
//! direct path. Members reach it over UDP, through the hub's own endpoint,
//! and over the stream carriers its listeners take ([`hub_carrier`]): with
//! [`HubConfig::ws`] a WebSocket one, with [`HubConfig::tcp`] a plain TCP
//! one.
//!
//! A hub is closed unless [`HubConfig::members`] opens it: it admits only
//! the peers it lists ([`super::hub_members`]).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use pinc::Hosted;
use tracing::{debug, info, warn};

use p2p::rt::oneshot;

use super::addr::advertised;
use super::config::PincAllowlistConfig;
use super::endpoint::NucleiIo;
use super::hub_carrier::{accept_until, HubCarriers, Serves};
use super::hub_members::{HubMembers, HubRefusals};
use super::identity::pinc_identity;
use super::services::ALPN_MUX;
use super::stream_protocols::MAX_STREAMS_PER_PEER;
use super::{Error, Result};

/// The largest payload one topic message carries: pinc's default, and
/// gossipsub's too. A publish over it fails with `GossipTooLarge`, and the
/// KMS splits a key batch whose reply would be larger
/// ([`PincTransport::max_raw_publish`](super::PincTransport)).
pub(super) const MAX_TOPIC_MESSAGE: usize = 64 * 1024;

/// The most stream carriers the relay holds at once. The closure form of the
/// host's carriers ([`pinc::relay::CarrierFns`]) costs a poll per operation
/// in flight at every wake, so it suits a host with few carriers: this is
/// pinc's own table divided by four, and a hub past it closes a carrier
/// after its handshake while the carriers that are up keep working.
const MAX_CARRIERS: usize = 256;

/// The endpoint's sizes: `connections` sessions, [`MAX_STREAMS_PER_PEER`]
/// streams per peer, room for a topic per document (pinc's ceiling), and
/// [`MAX_TOPIC_MESSAGE`].
pub(super) fn limits(connections: usize) -> pinc::Limits {
    pinc::Limits {
        connections,
        streams: MAX_STREAMS_PER_PEER,
        topics: 4096,
        topic_message: MAX_TOPIC_MESSAGE,
        ..pinc::Limits::default()
    }
}

/// How a hub runs.
#[derive(Clone)]
pub struct HubConfig {
    /// The stored Ed25519 seed the hub's hybrid pinc identity is derived from.
    pub seed: zeroize::Zeroizing<[u8; 32]>,
    /// The UDP address to bind. A wildcard IP lists every interface's
    /// address in the ticket, as a node does.
    pub bind: SocketAddr,
    /// Addresses members reach the hub at that are on none of its
    /// interfaces, listed first in its ticket.
    pub public_addrs: Vec<SocketAddr>,
    /// Run pinc's relay role beside the hub: members behind NATs reach each
    /// other through it. Off by default: the hub then carries topics only.
    /// [`HubConfig::ws`] and [`HubConfig::tcp`] turn it on, since carriers
    /// exist only there.
    pub relay: bool,
    /// The WebSocket carrier addresses to bind, each its own listener. A hub
    /// that names one runs the relay role too.
    pub ws: Vec<SocketAddr>,
    /// The plain TCP carrier addresses to bind, each its own listener. A hub
    /// that names one runs the relay role too.
    pub tcp: Vec<SocketAddr>,
    /// The TLS certificate and key that put every [`HubConfig::ws`] listener
    /// behind `wss://`, as PEM files.
    pub ws_tls: Option<(PathBuf, PathBuf)>,
    /// The peers the hub admits: the listed peer ids, or every peer with
    /// [`PincAllowlistConfig::AcceptAll`] (an open hub). Closed with no
    /// member by default, so the hub admits no one until it lists some.
    pub members: PincAllowlistConfig,
    /// Where the hub counts the peers it refuses; a clone kept by the
    /// caller reads the counts while the hub runs.
    pub refusals: HubRefusals,
    /// Where the hub counts the stream carriers its relay took; a clone kept
    /// by the caller reads the count while the hub runs, and `None` keeps no
    /// count at all.
    pub carriers_opened: Option<Arc<AtomicU64>>,
}

impl HubConfig {
    pub fn new(seed: zeroize::Zeroizing<[u8; 32]>, bind: SocketAddr) -> Self {
        Self {
            seed,
            bind,
            public_addrs: Vec::new(),
            relay: false,
            ws: Vec::new(),
            tcp: Vec::new(),
            ws_tls: None,
            members: PincAllowlistConfig::Explicit(Default::default()),
            refusals: HubRefusals::default(),
            carriers_opened: None,
        }
    }

    /// Whether the hub runs pinc's relay role, which carriers need.
    fn relaying(&self) -> bool {
        self.relay || !self.ws.is_empty() || !self.tcp.is_empty()
    }
}

impl std::fmt::Debug for HubConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubConfig")
            .field("bind", &self.bind)
            .field("public_addrs", &self.public_addrs)
            .field("relay", &self.relay)
            .field("ws", &self.ws)
            .field("tcp", &self.tcp)
            .field("ws_tls", &self.ws_tls)
            .field("members", &self.members)
            .finish_non_exhaustive()
    }
}

/// The listeners a hub runs, and the ticket lines it prints.
struct Listeners {
    ws: Vec<SocketAddr>,
    tcp: Vec<SocketAddr>,
    tls: Option<net::tls::TlsAcceptor>,
}

/// A bound listener, what it serves, and the TLS acceptor that fronts a
/// WebSocket listener when it speaks `wss://`.
type Bound = (
    nuclei::net::TcpListener,
    Serves,
    Option<net::tls::TlsAcceptor>,
);

/// Bind every listener `config` names, with its TLS acceptor when it asked
/// for one, before the hub announces itself: an address it cannot bind fails
/// the start rather than a member's later dial. TLS fronts the WebSocket
/// listeners only; a TCP listener is plain by definition.
async fn bind_listeners(config: &HubConfig, edge: &edge::Edge) -> Result<(Listeners, Vec<Bound>)> {
    let tls = match &config.ws_tls {
        Some((cert, key)) => Some(
            net::tls::server_config_from_pem(cert, key, edge)
                .await
                .map_err(|error| Error::Tls(error.to_string()))
                .map(net::tls::TlsAcceptor::from)?,
        ),
        None => None,
    };
    let mut bound = Vec::with_capacity(config.ws.len() + config.tcp.len());
    let mut ws = Vec::with_capacity(config.ws.len());
    for bind in &config.ws {
        let (local, listener) = bind_one(
            "pinc hub websocket listener",
            *bind,
            Serves::WebSocket,
            tls.clone(),
        )
        .await?;
        ws.push(local);
        bound.push(listener);
    }
    let mut tcp = Vec::with_capacity(config.tcp.len());
    for bind in &config.tcp {
        let (local, listener) = bind_one("pinc hub tcp listener", *bind, Serves::Tcp, None).await?;
        tcp.push(local);
        bound.push(listener);
    }
    Ok((Listeners { ws, tcp, tls }, bound))
}

/// Bind one carrier listener on `bind`, serving `serves` and under TLS `tls`
/// when it speaks `wss://`, and answer the address it took.
async fn bind_one(
    socket: &'static str,
    bind: SocketAddr,
    serves: Serves,
    tls: Option<net::tls::TlsAcceptor>,
) -> Result<(SocketAddr, Bound)> {
    let listener = nuclei::net::TcpListener::bind(bind)
        .await
        .map_err(|source| Error::Bind {
            socket,
            address: bind,
            source,
        })?;
    let local = listener
        .get_ref()
        .local_addr()
        .map_err(Error::LocalAddress)?;
    Ok((local, (listener, serves, tls)))
}

/// The hub's carrier ticket lines, one `id@ws://host:port` (or `wss://`) per
/// advertised address of each WebSocket listener and one `id@tcp://host:port`
/// per advertised address of each TCP listener, after the UDP ticket.
///
/// `public` is what the operator named with `--public-addr`, not the UDP
/// ticket's own addresses: a listener that binds loopback must not be
/// advertised on an interface its socket cannot answer on.
fn carrier_ticket_lines(
    node: &pinc::NodeId,
    listeners: &Listeners,
    public: &[SocketAddr],
) -> Vec<String> {
    let scheme = match listeners.tls {
        Some(_) => "wss",
        None => "ws",
    };
    let id = pinc::node_to_string(node);
    let mut lines = Vec::with_capacity(listeners.ws.len() + listeners.tcp.len());
    let addr_of = |local: SocketAddr| {
        // A public address names the host, not the port: each listener keeps
        // its own port, or a node would dial the hub's UDP one.
        let named = public
            .iter()
            .map(|addr| SocketAddr::new(addr.ip(), local.port()))
            .collect::<Vec<_>>();
        advertised(local, &named)
    };
    for (scheme, local) in listeners
        .ws
        .iter()
        .map(|local| (scheme, *local))
        .chain(listeners.tcp.iter().map(|local| ("tcp", *local)))
    {
        lines.extend(
            addr_of(local)
                .into_iter()
                .map(|addr| format!("{id}@{scheme}://{addr}")),
        );
    }
    lines
}

/// Run a hub on a thread of `edge` as `config` says. Returns its ticket for
/// [`PincEndpointConfig::hubs`](super::PincEndpointConfig), its carrier
/// ticket lines after it, and the task, which runs until the edge closes.
///
/// A hub bound to a wildcard on a host with no address but loopback, and
/// named no public address, fails: its ticket would name no address another
/// host can reach. A member that is not a peer id fails it too; a closed hub
/// listing no member starts, and warns that it admits no one.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "the returned edge task retains its edge-owned join and cancellation contract"
    )
)]
pub async fn spawn_hub(
    config: HubConfig,
    edge: edge::Edge,
) -> Result<(String, Vec<String>, edge::Task<()>)> {
    let (ready_tx, ready_rx) = oneshot::channel::<Result<(String, Vec<String>)>>();
    let closing = edge.clone();
    let on = edge.clone();
    let task = edge
        .spawn_pinned(move || async move {
            let members = match HubMembers::from_config(&config.members, config.refusals.clone()) {
                Ok(members) => members,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.into()));
                    return;
                }
            };
            if matches!(&config.members, PincAllowlistConfig::Explicit(ids) if ids.is_empty()) {
                warn!(
                    "the pinc hub lists no member and is not open: it admits no peer; \
                     name members with --member, or run it with --open"
                );
            }
            let bind = config.bind;
            let socket = match nuclei::Handle::<std::net::UdpSocket>::bind(bind).await {
                Ok(socket) => socket,
                Err(error) => {
                    let _ = ready_tx.send(Err(Error::Bind {
                        socket: "pinc hub socket",
                        address: bind,
                        source: error,
                    }));
                    return;
                }
            };
            let local = socket.local_addr().unwrap_or(bind);
            let direct = advertised(local, &config.public_addrs);
            if direct.is_empty() {
                let _ = ready_tx.send(Err(p2p::Error::InvalidConfig(format!(
                    "pinc hub bound to {local} has no address another host can reach: \
                     name one with --public-addr, or bind a specific address"
                ))
                .into()));
                return;
            }
            let (listeners, bound) = match bind_listeners(&config, &on).await {
                Ok(bound) => bound,
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            let io = NucleiIo {
                socket: Rc::new(socket),
            };
            let base = match pinc_identity(&config.seed) {
                Ok(identity) => pinc::Pinc::builder()
                    .identity(identity)
                    .alpn(ALPN_MUX)
                    .local_addr(local)
                    .limits(limits(pinc::Limits::default().connections))
                    .acp(members.clone())
                    .hub(),
                Err(error) => {
                    let _ = ready_tx.send(Err(error.into()));
                    return;
                }
            };
            if config.relaying() {
                let opened = config
                    .carriers_opened
                    .clone()
                    .unwrap_or_else(|| Arc::new(AtomicU64::new(0)));
                let (carriers, accepted) = HubCarriers::new(opened);
                for (listener, serves, tls) in bound {
                    let accepted = accepted.clone();
                    let closing = closing.clone();
                    #[allow(clippy::disallowed_methods)]
                    nuclei::spawn_local(accept_until(listener, serves, tls, accepted, closing))
                        .detach();
                }
                drop(accepted);
                let relay = pinc::relay::Relay::builder()
                    .access(members)
                    .limits(relay_limits());
                let built = base.relay_role(relay, carriers.carrier_fns()).build_io(io);
                serve_hub(
                    built,
                    direct,
                    config.public_addrs.clone(),
                    listeners,
                    config.relaying(),
                    ready_tx,
                    closing,
                )
                .await;
            } else {
                serve_hub(
                    base.build_io(io),
                    direct,
                    config.public_addrs.clone(),
                    listeners,
                    config.relaying(),
                    ready_tx,
                    closing,
                )
                .await;
            }
        })
        .within(Duration::MAX);
    let (ticket, carriers) = ready_rx.await.map_err(|_| {
        p2p::Error::Transport("the pinc hub stopped before it was bound".to_owned())
    })??;
    Ok((ticket, carriers, task))
}

/// The relay role's limits: pinc's, with the carrier table this host's
/// closures suit. Stated here rather than left at pinc's defaults, so a
/// carrier a hub closes and why is the hub's own choice.
fn relay_limits() -> pinc::relay::Limits {
    let defaults = pinc::relay::Limits::default();
    pinc::relay::Limits {
        carriers: MAX_CARRIERS,
        handshaking: defaults.handshaking,
        write_backlog: defaults.write_backlog,
        idle_ns: defaults.idle_ns,
        ..defaults
    }
}

/// Announce the hub's ticket and run it until the edge closes.
async fn serve_hub<H, D>(
    built: pinc::Result<pinc::Endpoint<H, D>>,
    direct: Vec<SocketAddr>,
    public: Vec<SocketAddr>,
    listeners: Listeners,
    relaying: bool,
    ready: oneshot::Sender<Result<(String, Vec<String>)>>,
    closing: edge::Edge,
) where
    H: Hosted + 'static,
    D: pinc::Discovery + 'static,
{
    let ep = match built {
        Ok(ep) => ep,
        Err(error) => {
            let _ = ready.send(Err(Error::protocol("pinc hub", error)));
            return;
        }
    };
    let mut addr = ep.addr();
    addr.direct = direct;
    let carriers = match relaying {
        true => carrier_ticket_lines(&addr.node, &listeners, &public),
        false => Vec::new(),
    };
    let _ = ready.send(Ok((addr.ticket(), carriers)));
    let runner = ep.clone();
    // The hub's !Send endpoint lives on this pinned edge thread; its run
    // loop, which also drives the relay role, stays on it too.
    #[allow(clippy::disallowed_methods)]
    let run = nuclei::spawn_local(async move {
        if let Err(error) = runner.run().await {
            warn!(%error, "pinc hub failed");
        }
    });
    closing.closing().await;
    if let Some(stats) = ep.relay_stats() {
        info!(?stats, "pinc hub relay stopping");
    }
    ep.close().await;
    drop(run);
    debug!(relaying, "pinc hub stopped");
}
