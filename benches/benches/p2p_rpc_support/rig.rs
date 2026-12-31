//! The server, the callers' nodes and the hub, each on a runtime of its own.

use std::net::{Ipv6Addr, SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use defra_node::{Node, PincConfig};
use identity::RawIdentity;

use super::setup::{
    fill, node, owner_did, path_to, pinc, relay_client, relay_node, require_dual_stack_loopback,
    runtime, same_answers, start_hub, token, CALLS_PER_PEER,
};
use super::{phase, Caller, Operation, Path, Phase, Queries};

pub struct Rig {
    pub caller_edge: edge::Edge,
    pub roads: Vec<(Path, Caller)>,
    pub queries: Queries,
    server_id: String,
    server: Node,
    direct: Node,
    relayed: Node,
    /// When the relayed node started: it works for `RELAY_LIFE` from then.
    relayed_at: Instant,
    wakes: usize,
    _relay_dir: tempfile::TempDir,
    hub_v4: String,
    owner: RawIdentity,
    _hub: edge::Task<()>,
    runtimes: [edge::EdgeRuntime; 3],
    _dirs: [tempfile::TempDir; 2],
}

/// How long a relayed node's calls can be counted on, from its start. pinc
/// drops a member's direct path to its hub after about 31 s without a packet
/// on it, and a call through the hub fails a few seconds after that.
const RELAY_LIFE: Duration = Duration::from_secs(28);

impl Rig {
    /// Starts everything and checks that the three roads answer alike, that
    /// a create leaves unsigned blocks on each, and that the direct caller
    /// has a direct path and the relayed one a relay.
    pub fn start() -> Rig {
        require_dual_stack_loopback();
        let runtimes = [
            runtime("bench-server", 4),
            runtime("bench-caller", 4),
            runtime("bench-hub", 2),
        ];
        let (server_edge, caller_edge) = (runtimes[0].edge().clone(), runtimes[1].edge().clone());
        let (hub_id, port, hub) = start_hub(&runtimes[2]);
        let hub_at = |host: &str| format!("{hub_id}@{host}:{port}");
        let owner = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
        let did = owner_did(&owner);
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let relay_dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let http_address = listener.local_addr().unwrap();
        let loopback6 = SocketAddr::from((Ipv6Addr::LOCALHOST, 0));
        let hub_v4 = hub_at("127.0.0.1");

        let setup = async {
            let server = node(
                &server_edge,
                dirs[0].path(),
                pinc(loopback6, Some(hub_at("[::1]")), CALLS_PER_PEER),
                Some((&did, listener)),
            )
            .await;
            let queries = fill(&server, &did).await;
            let direct = node(
                &caller_edge,
                dirs[1].path(),
                pinc(loopback6, None, 32),
                None,
            )
            .await;
            let relayed = relay_node(&caller_edge, relay_dir.path(), &hub_v4).await;
            let relayed_at = Instant::now();
            let owner_scope = server.with_identity(identity::Did::new(did.clone()).unwrap());
            let server_address = owner_scope
                .peer_info()
                .await
                .expect("the owner reads the server's addresses")
                .into_iter()
                .next()
                .expect("the server lists an address");
            let server_id = server_address.split('@').next().unwrap().to_owned();
            let client = net::http::Client::builder(caller_edge.clone())
                .no_proxy()
                .timeout(Duration::from_secs(120))
                .build()
                .unwrap();
            let peer_token = Some(token(&owner, &server_id));
            let roads = vec![
                (
                    Path::Http,
                    Caller::Http {
                        client,
                        url: format!("http://{http_address}/api/v0/graphql"),
                        auth: format!("Bearer {}", token(&owner, &http_address.to_string())),
                    },
                ),
                (
                    Path::Direct,
                    Caller::Peer(direct.peer_client(&server_address, peer_token).unwrap()),
                ),
                (
                    Path::Relay,
                    Caller::Peer(relay_client(&relayed, &server_id, &owner)),
                ),
            ];
            same_answers(&roads, &queries).await;
            let (direct_path, relay_path) = (
                path_to(&direct, &server_id).await,
                path_to(&relayed, &server_id).await,
            );
            println!("paths before: direct={direct_path} relay={relay_path}");
            assert_eq!(direct_path, "direct", "the direct caller's path");
            assert_eq!(relay_path, "relay", "the relayed caller's path");
            (
                server, direct, relayed, relayed_at, server_id, roads, queries,
            )
        };
        let (server, direct, relayed, relayed_at, server_id, roads, queries) =
            caller_edge.block_on(setup).expect("the setup runs");
        Rig {
            caller_edge,
            roads,
            queries,
            server_id,
            server,
            direct,
            relayed,
            relayed_at,
            wakes: 0,
            _relay_dir: relay_dir,
            hub_v4,
            owner,
            _hub: hub,
            runtimes,
            _dirs: dirs,
        }
    }

    /// What each caller node reports as the path to the server now.
    pub fn paths(&self) -> (String, String) {
        self.caller_edge
            .block_on(async {
                (
                    path_to(&self.direct, &self.server_id).await,
                    path_to(&self.relayed, &self.server_id).await,
                )
            })
            .expect("the paths are read")
    }

    pub fn stop(self) {
        let Rig {
            caller_edge,
            relayed,
            direct,
            server,
            runtimes,
            ..
        } = self;
        caller_edge
            .block_on(async {
                relayed.shutdown().await.unwrap();
                direct.shutdown().await.unwrap();
                server.shutdown().await.unwrap();
            })
            .expect("the nodes stop");
        for runtime in runtimes {
            runtime.shutdown().unwrap();
        }
    }

    /// When the relayed node's calls stop being counted on.
    pub fn relay_deadline(&self) -> Instant {
        self.relayed_at + RELAY_LIFE
    }

    /// One create through HTTP, so the server writes to its hub. The hub
    /// passes packets on to a member over UDP only while it hears the member,
    /// and pinc stops pinging a member's path to its hub 120 s after the
    /// member last wrote to it; the server writes nothing to its hub while it
    /// answers queries, so a relayed call after minutes of them finds it out
    /// of reach. A create publishes a topic of the new document to the hub.
    pub fn wake_server(&mut self) {
        self.wakes += 1;
        let query = self
            .queries
            .text(Operation::Create, &format!("wake-{}", self.wakes));
        let call = self.road(Path::Http).call(query);
        let woken = self.caller_edge.block_on(call).expect("the wake runs");
        woken.expect("the server's wake-up create");
    }

    /// The path the node of `path` reports to the server now: direct for the
    /// direct road, relay for the relayed one.
    pub fn path_of(&self, path: Path) -> Option<String> {
        let node = match path {
            Path::Http => return None,
            Path::Direct => &self.direct,
            Path::Relay => &self.relayed,
        };
        let seen = path_to(node, &self.server_id);
        Some(self.caller_edge.block_on(seen).expect("the path is read"))
    }

    /// Replaces the relayed caller with a new node, whose first call dials
    /// the server and must succeed over a relay path: 64 callers dialing at
    /// once would each hold a slot of the node's connection table, so one
    /// call goes first. A relayed node's calls stop working about 30 s after
    /// it starts (pinc drops its direct path to the hub after 31 s of quiet),
    /// so each relay cell runs on a node started just before it.
    pub fn fresh_relay(&mut self) {
        let dir = tempfile::tempdir().unwrap();
        let edge = self.caller_edge.clone();
        let started = Instant::now();
        let relayed = edge
            .block_on(relay_node(&edge, dir.path(), &self.hub_v4))
            .expect("the relayed caller starts");
        let road = Caller::Peer(relay_client(&relayed, &self.server_id, &self.owner));
        let first = self.queries.text(Operation::Small, "");
        let dialed = edge
            .block_on(road.call(first))
            .expect("the first dial runs");
        dialed.expect("the relayed caller's first dial");
        let relay_path = edge
            .block_on(path_to(&relayed, &self.server_id))
            .expect("the path is read");
        assert_eq!(relay_path, "relay", "the fresh relayed caller's path");
        let ended = std::mem::replace(&mut self.relayed, relayed);
        edge.block_on(async { ended.shutdown().await.unwrap() })
            .expect("the ended caller stops");
        self._relay_dir = dir;
        self.relayed_at = started;
        let slot = self.roads.iter_mut().find(|(path, _)| *path == Path::Relay);
        slot.expect("a relay road").1 = road;
    }

    /// Creates documents through HTTP, unmeasured, until the server holds
    /// more of them than `PincConfig::max_topics`: a topic each, so it then
    /// tracks as many as it ever will. Returns how many it made, and stops
    /// the run if it made fewer than it set out to or any failed.
    pub fn fill_topics(&self) -> usize {
        let callers = 16;
        let calls = PincConfig::default().max_topics + 64;
        let (edge, queries) = (&self.caller_edge, &self.queries);
        let plan = Phase {
            operation: Operation::Create,
            callers,
            calls,
            tag: "fill",
            deadline: Instant::now() + Duration::from_secs(900),
        };
        let sample = edge
            .block_on(phase(edge, self.road(Path::Http), queries, &plan))
            .expect("the server fills");
        assert_eq!(sample.problem(), None, "the server's fill");
        sample.latencies.len()
    }

    pub fn road(&self, path: Path) -> &Caller {
        &self.roads.iter().find(|(each, _)| *each == path).unwrap().1
    }
}
