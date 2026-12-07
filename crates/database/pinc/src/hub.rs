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
//! direct path. Members reach it over UDP, through the hub's own endpoint;
//! it serves no TCP or WebSocket carriers, so a member whose UDP is blocked
//! is not reached.
//!
//! A hub is closed unless [`HubConfig::members`] opens it: it admits only
//! the peers it lists ([`super::hub_members`]).

use std::net::SocketAddr;
use std::rc::Rc;
use std::time::Duration;

use pinc::Hosted;
use tracing::{debug, info, warn};

use p2p::rt::oneshot;

use super::addr::{advertised, parse_node_addr};
use super::config::PincAllowlistConfig;
use super::endpoint::NucleiIo;
use super::hub_members::{HubMembers, HubRefusals};
use super::identity::pinc_identity;
use super::services::ALPN_MUX;
use super::{Error, Result};

/// pinc's bound on the relays an endpoint names.
const MAX_HUBS: usize = 4;

/// The largest payload one topic message carries: pinc's default, and
/// gossipsub's too. A publish over it fails with `GossipTooLarge`, and the
/// KMS splits a key batch whose reply would be larger
/// ([`PincTransport::max_raw_publish`](super::PincTransport)).
pub(super) const MAX_TOPIC_MESSAGE: usize = 64 * 1024;

/// The endpoint's sizes: `connections` sessions, room for a topic per
/// document (pinc's ceiling), and [`MAX_TOPIC_MESSAGE`].
pub(super) fn limits(connections: usize) -> pinc::Limits {
    pinc::Limits {
        connections,
        topics: 4096,
        topic_message: MAX_TOPIC_MESSAGE,
        ..pinc::Limits::default()
    }
}

/// Whether a node may name `count` hubs; the error is the message the
/// endpoint's start would fail with, so a config check can say it first.
pub fn check_hub_count(count: usize) -> Result<()> {
    match count > MAX_HUBS {
        true => Err(Error::TooManyHubs {
            max: MAX_HUBS,
            count,
        }),
        false => Ok(()),
    }
}

/// The hubs `tickets` name, each `<peer id>@<udp address>`.
pub(super) fn hubs(tickets: &[String]) -> Result<Vec<pinc::Relay>> {
    check_hub_count(tickets.len())?;
    tickets
        .iter()
        .map(|ticket| {
            let addr = parse_node_addr(ticket)?;
            let udp = addr.direct.first().copied().ok_or_else(|| {
                p2p::Error::InvalidConfig(format!("pinc hub {ticket} has no UDP address"))
            })?;
            Ok(pinc::Relay::new(addr.node).with_udp(udp))
        })
        .collect()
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
    pub relay: bool,
    /// The peers the hub admits: the listed peer ids, or every peer with
    /// [`PincAllowlistConfig::AcceptAll`] (an open hub). Closed with no
    /// member by default, so the hub admits no one until it lists some.
    pub members: PincAllowlistConfig,
    /// Where the hub counts the peers it refuses; a clone kept by the
    /// caller reads the counts while the hub runs.
    pub refusals: HubRefusals,
}

impl HubConfig {
    pub fn new(seed: zeroize::Zeroizing<[u8; 32]>, bind: SocketAddr) -> Self {
        Self {
            seed,
            bind,
            public_addrs: Vec::new(),
            relay: false,
            members: PincAllowlistConfig::Explicit(Default::default()),
            refusals: HubRefusals::default(),
        }
    }
}

impl std::fmt::Debug for HubConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubConfig")
            .field("bind", &self.bind)
            .field("public_addrs", &self.public_addrs)
            .field("relay", &self.relay)
            .field("members", &self.members)
            .finish_non_exhaustive()
    }
}

/// Run a hub on a thread of `edge` as `config` says. Returns its ticket for
/// [`PincEndpointConfig::hubs`](super::PincEndpointConfig) and the task,
/// which runs until the edge closes. A hub bound to a wildcard on a host
/// with no address but loopback, and named no public address, fails: its
/// ticket would name no address another host can reach. A member that is
/// not a peer id fails it too; a closed hub listing no member starts, and
/// warns that it admits no one.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "the returned edge task retains its edge-owned join and cancellation contract"
    )
)]
pub async fn spawn_hub(config: HubConfig, edge: edge::Edge) -> Result<(String, edge::Task<()>)> {
    let (ready_tx, ready_rx) = oneshot::channel::<Result<String>>();
    let closing = edge.clone();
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
            if config.relay {
                // Members reach the hub over UDP; it accepts no stream
                // carriers and has no peer relays to open one to.
                let carriers = pinc::relay::CarrierFns::new(
                    async || -> pinc::Result<((), pinc::CarrierKind)> {
                        std::future::pending().await
                    },
                    async |_: &pinc::relay::Peer, _: pinc::CarrierKind| -> pinc::Result<()> {
                        Err(pinc::Error::new(
                            pinc::ErrorKind::Unreachable,
                            "this hub opens no carriers",
                        ))
                    },
                    async |_: &(), buf: Vec<u8>| -> (pinc::Result<usize>, Vec<u8>) { (Ok(0), buf) },
                    async |_: &(), buf: Vec<u8>, _: usize| -> (pinc::Result<usize>, Vec<u8>) {
                        (Ok(0), buf)
                    },
                    async |_: ()| {},
                );
                let relay = pinc::relay::Relay::builder().access(members);
                let built = base.relay_role(relay, carriers).build_io(io);
                serve_hub(built, direct, ready_tx, closing).await;
            } else {
                serve_hub(base.build_io(io), direct, ready_tx, closing).await;
            }
        })
        .within(Duration::MAX);
    let ticket = ready_rx.await.map_err(|_| {
        p2p::Error::Transport("the pinc hub stopped before it was bound".to_owned())
    })??;
    Ok((ticket, task))
}

/// Announce the hub's ticket and run it until the edge closes.
async fn serve_hub<H, D>(
    built: pinc::Result<pinc::Endpoint<H, D>>,
    direct: Vec<SocketAddr>,
    ready: oneshot::Sender<Result<String>>,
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
    let relaying = ep.relay_stats().is_some();
    let _ = ready.send(Ok(addr.ticket()));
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
