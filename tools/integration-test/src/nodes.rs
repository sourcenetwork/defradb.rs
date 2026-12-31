//! The nodes a test runs, started, stopped and restarted the way Go's harness
//! does: each through the test's client type, on the core's node builder and
//! its shutdown.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cli::commands::client::http_client::HttpClient;
use defra_node::{HttpConfig, Node, TxnOwnership};
use events::{EventName, MessageData};
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use regolith::sync::Atom;
use tempfile::TempDir;

use crate::actions::shared::KeyType;
use crate::client_type::{go_binary, network_edge, ClientType};
use crate::crash::NodeProcess;
use crate::process::{StartOptions, StartProcess};

mod action_events;

pub use action_events::ActionEvents;

/// How a node is started, kept so a restart starts it the same way.
#[derive(Clone, Default)]
pub struct NodeSpec {
    pub network: bool,
    /// The node's data stays here across a restart; `None` keeps it in
    /// memory, where a restart is a no-op, as in Go's harness.
    pub dir: Option<Arc<TempDir>>,
    /// The node's store backup directory, beside a store on disk
    /// (`defra.backup.store`).
    pub backups: Option<Arc<TempDir>>,
    /// The P2P addresses a restarted node listens on again.
    pub listen: Vec<String>,
    /// A stopped Go node's `listen` ports, held so nothing else binds them
    /// before it starts again.
    pub reserved: Vec<Arc<crate::reserved_port::ReservedPort>>,
    /// Start with node access control enabled, as Go's `Start { EnableNAC }`.
    pub enable_nac: bool,
    /// The client identity seed starting the node, which owns its NAC when
    /// it enables it.
    pub nac_owner: Option<u64>,
    /// The DID `defradb start --node-acp-owner` names: node ACP is on at
    /// start, owned by it.
    pub node_acp_owner: Option<String>,
    /// Development mode; `None` turns it on, as Go's harness starts every
    /// node with `EnableDevelopment`.
    pub development: Option<bool>,
    /// The node's admission limits, if not the defaults.
    pub admission: Option<crate::actions::AdmissionSpec>,
    /// The limits a peer meets on the node's API over P2P, if not the defaults.
    pub rpc_limits: Option<crate::actions::RpcLimitsSpec>,
    /// The node's initial-replay pacing, if not the default.
    pub replay_pacing: Option<crate::actions::ReplayPacing>,
    /// The collection whose reads the node's app read validator refuses; the
    /// node runs its transport so it can install the read hooks.
    pub refused_reads: Option<String>,
    /// The collection the node's host opts into genesis read access.
    pub genesis_read_access: Option<crate::actions::GenesisReadAccessSpec>,
    /// The most blocks of one history a merge takes in one go; `None` keeps the default.
    pub max_merge_depth: Option<usize>,
    /// The model URL the node embeds with when an `@embedding` gives none.
    pub embedding_url: Option<String>,
    /// The credential sent only to the node's trusted embedding endpoint.
    pub embedding_api_key: Option<String>,
    pub accept_truncate: Option<bool>,
    pub expected_truncate_filters: Vec<serde_json::Value>,
    /// The node was configured through the Rust CLI's loader, from a
    /// Go-written `config.yaml` or `defradb start` flags, so it is a Rust
    /// node under every client.
    pub go_config: bool,
    /// The store sizing the CLI's loader resolved for a node it configured.
    pub store_tuning: storage::StoreTuning,
    pub store_profile: storage::StoreProfile,
    /// The node starts on a directory holding Go DefraDB's Badger store,
    /// which only a Rust node's refusal is checked against.
    pub go_datastore: bool,
    /// Where the node's pinc endpoint binds when `listen` names no address:
    /// the CLI's resolved bind for a node started from a Go config, or
    /// `defra-node`'s default for one that names no bind. Either makes it a
    /// Rust node under every client.
    pub pinc_bind: Option<std::net::SocketAddr>,
    /// The addresses a node started from a Go config lists first, from its
    /// `net.pinc_public_addrs`.
    pub pinc_public_addrs: Vec<std::net::SocketAddr>,
    /// Inbound peer IDs from `net.pinc_allowed_peers`.
    pub pinc_allowed_peers: Vec<String>,
    /// A node configured through the CLI's loader keeps `defradb start`'s
    /// default pinc port, and binds `pinc_bind` on every start as the CLI
    /// does, not the address it had.
    pub cli_default_port: bool,
    /// The node names `RELAY_HUB` in place of `PINC_HUB`: a Rust node
    /// under every client.
    pub relay_hub: bool,
    /// The node's pinc hubs, if overriding the process's shared ones.
    pub pinc_hubs: Vec<String>,
    /// The node names the dual-stack relaying hub at its address on the IPv6
    /// loopback (`true`) or the IPv4 one, made only when the node starts.
    pub dual_stack_relay: Option<bool>,
    /// The most topics the node's pinc endpoint tracks at once; `None` keeps
    /// the default.
    pub pinc_max_topics: Option<usize>,
    /// Whether local document broadcasts also publish on per-document topics;
    /// `None` keeps the default (`true`).
    pub publish_document_topics: Option<bool>,
    /// The certificate the node trusts besides the system's roots for a
    /// `wss://` hub carrier, as a PEM path.
    pub pinc_hub_ca: Option<std::path::PathBuf>,
    /// The node's two pinc seeds for every start, so its peer id is known
    /// before it starts: a Rust node under every client.
    pub peer_key: Option<([u8; 32], [u8; 32])>,
    /// The node names no hub and carries topic messages over direct sessions.
    pub without_hub: bool,
    /// The pinc addresses the node dials at start, its `bootstrap_peers`
    /// (`net.peers`): a Rust node under every client.
    pub bootstrap_peers: Vec<String>,
    /// The most target documents one general join may index, in place of the
    /// default.
    pub max_join_rows: Option<usize>,
    /// The maximum number of active named spreads on a Rust query's fragment path.
    pub max_fragment_nesting: Option<usize>,
    /// The node's own identity, Go's `NodeIdentity(seed)`; the node signs as it.
    pub node_identity: Option<u64>,
    /// The node takes `node_identity` from the process's signing registry,
    /// registered there before it starts, as an FFI host does.
    pub registered_identity: bool,
    /// The node's index in its test, which picks the key Go's harness signs
    /// with when the node has no `node_identity`.
    pub go_index: Option<u64>,
    /// The key type the node signs with, when it signs.
    pub signing: Option<crate::actions::shared::KeyType>,
    /// How long an idle explicit transaction lives and the sweep interval.
    pub txn_ttl: Option<(Duration, Duration)>,
    pub embedder_transactions: bool,
    /// How many times the node re-runs a transaction that lost a race, if
    /// not the default.
    pub max_txn_retries: Option<u32>,
    pub deferred_index_sweep: Option<Duration>,
    /// How often the vector index rebuild and merge sweep runs, if not the
    /// default; zero disables it.
    pub vector_index_sweep: Option<Duration>,
    /// The orphan block sweep schedule, if on.
    pub orphan_sweep: Option<db::block::orphan_gc::OrphanSweepConfig>,
    /// The bytes the node's vector indexes may keep in memory between
    /// searches, if not the default.
    pub vector_memory_budget: Option<u64>,
    /// The node's own searchable-encryption key, as Go's harness gives each
    /// node one under `EnableSearchableEncryption`.
    pub se_key: Option<[u8; 32]>,
    /// The gate the node's index backfills pass before each batch; it lives
    /// across a restart, as Go's package-level hook does.
    pub index_gate: Option<Arc<crate::index_gate::TestIndexGate>>,
    /// The gate for a scenario that lists a running collection action.
    pub(crate) action_gate: Option<Arc<crate::action_gate::TestActionGate>>,
    /// Documents an index backfill may index in one transaction.
    pub backfill_batch_docs: Option<usize>,
    /// The gate explicit commits pass before they begin, for a real-node
    /// scenario that holds a commit past its HTTP bound.
    pub commit_gate: Option<Arc<crate::commit_gate::TestCommitGate>>,
    /// The gate an in-process node's backup exports pass, which holds one
    /// with a `meanwhile` write at its first document check.
    pub export_hold: Arc<crate::export_hold::TestExportHold>,
    /// The HTTP server's bound on answering a commit; `None` leaves it off.
    pub commit_timeout: Option<Duration>,
    /// The HTTP server's cap on a backup import's bytes; `None` leaves it off.
    pub max_backup_size: Option<u64>,
    /// An in-process node serves its HTTP API too, so a test can ask one node
    /// the same thing over P2P and over HTTP.
    pub serve_http: bool,
    /// The node's bound on each step of a request; `None` keeps the default.
    pub query_timeout: Option<Duration>,
    /// Compiled queries on or off; `None` keeps the node default.
    pub compiled_queries: Option<bool>,
    /// Sharing compiled queries with peers on or off; `None` keeps the node default.
    pub compiled_query_sharing: Option<bool>,
    /// The on-disk limit of the compiled queries; `None` keeps the default.
    pub compiled_query_cache_bytes: Option<u64>,
    /// The gate the node's replicator adds and removals pass between their
    /// durable write and their live apply; it lives across a restart.
    pub replicator_gate: Option<Arc<crate::replicator_gate::TestReplicatorGate>>,
    /// The gate every compiled-query round passes before it runs.
    pub compiled_query_gate: Option<Arc<crate::compiled_query_gate::TestCompiledQueryGate>>,
    /// An in-process node serving these stream protocols, in place of the
    /// one `network` starts.
    pub stream: Option<crate::actions::stream::StreamNodeSpec>,
    /// The Vera node the node decides document ACP on, and the directory
    /// its Vera worker keeps its journal and key in across restarts.
    pub vera: Option<crate::shared_vera::NodeVera>,
    /// A Rust node in a process of its own, which a test can kill
    /// (`crate::crash`), under the HTTP and CLI clients.
    pub own_process: bool,
    /// The env the node's store opens its files through, armed by
    /// `ArmCommitFault`; it lives across a restart, disarmed.
    pub fault: Option<Arc<storage::testing::FaultEnv>>,
    /// The embedder's write validator the node asks before each local
    /// mutation; access hooks need a transport, so the node runs pinc.
    pub write_validator: Option<Arc<dyn query::access_hooks::WriteValidator>>,
    /// The node is `defradb start` in a process of its own, of this binary,
    /// whatever the client, with its `start_args` and `process_start`.
    pub process: Option<ProcessBinary>,
    /// What the harness adds to that `defradb start`, and the config it
    /// loads.
    pub process_start: ProcessStart,
    /// A Rust node built without a purge handler.
    pub no_purge_handler: bool,
    /// How many times a Rust node of this spec told its handler of a purge.
    pub purges: Arc<AtomicUsize>,
    /// A process node keeps its keyring on, so its peer key lives there.
    pub keyring: bool,
    /// More `start` flags for a process node.
    pub start_args: Vec<String>,
    /// The embedder's replication filter the node asks about each
    /// replicated document, on arrival and at the merge.
    pub replication_filter: Option<Arc<dyn db::replication_filter::ReplicationFilter>>,
    /// The embedder's merge validator, which holds the replicated merges of
    /// one collection until the scenario releases them; it lives across a
    /// restart. Access hooks need a transport, so the node runs pinc.
    pub merge_hold: Option<Arc<crate::merge_hold::MergeHold>>,
    /// The node's place on the test's radio and its local links. A node
    /// with links names no hub, so nothing tells it another node's UDP
    /// address: what it reaches, it reaches over a link or by a dial the
    /// test makes.
    pub local_links: Option<NodeLinks>,
}

/// A node's place on the test's radio, and the link configuration it
/// starts with.
#[derive(Clone)]
pub struct NodeLinks {
    pub side: usize,
    pub config: defra_node::defra_pinc::LinkConfig,
}

/// Which `defradb` a process node runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProcessBinary {
    /// This workspace's `defradb` (`crate::rust_binary`).
    Rust,
    /// Go's (`DEFRA_GO_BINARY`).
    Go,
}

/// What the harness adds to a process node's `defradb start`. A Rust node
/// takes its settings from its flags and config, so a default is added only
/// where neither names it: an injected flag would win over the file.
#[derive(Clone)]
pub struct ProcessStart {
    /// Which binary the child is: the harness's own flags differ between
    /// them.
    pub binary: ProcessBinary,
    /// The `config.yaml` body the node's rootdir holds, which `defradb
    /// start` loads.
    pub config: Option<String>,
    /// The store to name when neither the flags nor the config name one:
    /// `None` keeps the binary's default.
    pub default_store: Option<String>,
    /// Name the harness's hub: neither the flags nor the config name one.
    pub default_hub: bool,
    /// Bind a pinc port the OS picks: neither the flags nor the config name
    /// one, and the test does not keep `defradb start`'s 9171.
    pub any_port: bool,
    /// Run without P2P, as the harness's config says and no flag overrides.
    pub no_p2p: bool,
    /// The level the node logs at, as a tracing directive.
    pub log_level: &'static str,
    /// Whether the harness's config check refused the config: the binary's
    /// own check then decides, and a node it serves anyway fails the start.
    pub config_refused: bool,
}

impl Default for ProcessStart {
    fn default() -> Self {
        Self {
            binary: ProcessBinary::Rust,
            config: None,
            default_store: None,
            default_hub: false,
            any_port: false,
            no_p2p: false,
            log_level: "info",
            config_refused: false,
        }
    }
}

/// The Rust nodes' purge handler: the test drives the wipe and the restart
/// itself once a purge is accepted ([`crate::actions::Purge`]).
struct TestPurgeHandler(Arc<AtomicUsize>);

impl defra_node::PurgeHandler for TestPurgeHandler {
    fn purge_requested(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// A node served by `defradb start` in a process of its own.
#[derive(Clone)]
pub struct Started {
    /// The process, which a purge restarts in place.
    node: Arc<StartProcess>,
    /// Which `defradb` it runs.
    pub binary: ProcessBinary,
}

impl Started {
    /// How many times the node has said it serves HTTP.
    pub fn ready_count(&self) -> usize {
        self.node.ready_count()
    }

    /// Wait for the node to serve again after `seen` ready lines, and answer
    /// the URL it serves at.
    pub fn wait_restarted(&self, seen: usize) -> crate::Result<String> {
        self.node.wait_restarted(seen)
    }
}

impl NodeSpec {
    /// Whether [`TestNode::try_start`] builds the node in this process,
    /// where the harness's backup directory reaches it. A node in a process
    /// of its own keeps its store and its backups where its own config puts
    /// them, under its rootdir.
    pub fn built_here(&self, client_type: ClientType) -> bool {
        self.stream.is_none()
            && self.process.is_none()
            && !(self.own_process && matches!(client_type, ClientType::RustHttp | ClientType::Cli))
            && (client_type != ClientType::GoHttp || self.needs_rust_node())
    }

    /// Admission limits, a replicator gate, replay pacing, a loaded Go
    /// config, a refused-reads hook, a write validator, a replication
    /// filter, a Badger datastore, a relaying hub, a pinc bind, bootstrap
    /// peers and an inbound allowlist are a Rust node's options: under
    /// go-http such a node is a Rust node reached over HTTP, as rust-http
    /// does.
    pub fn needs_rust_node(&self) -> bool {
        self.admission.is_some()
            || self.rpc_limits.is_some()
            || self.replicator_gate.is_some()
            || self.replay_pacing.is_some()
            || self.go_config
            || self.max_join_rows.is_some()
            || self.max_fragment_nesting.is_some()
            || self.go_datastore
            || self.refused_reads.is_some()
            || self.embedding_url.is_some()
            || self.embedding_api_key.is_some()
            || self.genesis_read_access.is_some()
            || self.accept_truncate.is_some()
            || self.write_validator.is_some()
            || self.replication_filter.is_some()
            || self.merge_hold.is_some()
            || self.compiled_query_gate.is_some()
            || self.relay_hub
            || self.without_hub
            || self.pinc_bind.is_some()
            || self.cli_default_port
            || !self.pinc_allowed_peers.is_empty()
            || !self.bootstrap_peers.is_empty()
            || !self.pinc_hubs.is_empty()
            || self.dual_stack_relay.is_some()
            || self.peer_key.is_some()
            || self.local_links.is_some()
    }

    /// Whether the node runs the Rust binary under go-http: a `process` node
    /// runs the binary it names, whatever its options; any other node runs
    /// Rust when it needs a Rust node's options.
    pub fn runs_rust_under_go_http(&self) -> bool {
        match self.process {
            Some(binary) => binary == ProcessBinary::Rust,
            None => self.needs_rust_node(),
        }
    }
}

/// A running node: the node itself for the in-process client, or the URL the
/// HTTP and CLI clients reach it at, and what must outlive it.
pub struct TestNode {
    pub(crate) stream_context: Option<defra_node::StreamContext>,
    pub node: Option<Arc<Node>>,
    pub url: Option<String>,
    pub spec: NodeSpec,
    /// The Rust node behind any client, for its events and its shutdown.
    embedded: Option<Arc<Node>>,
    /// The process of a Rust node that runs in one of its own.
    process: Option<Arc<NodeProcess>>,
    /// The `defradb start` process serving the node, when it runs in one.
    started: Option<Started>,
    _held: Vec<Arc<dyn Any + Send + Sync>>,
    events: Atom<Option<Arc<Events>>>,
    /// The node's collection action events, once a `ListActions { listen }`
    /// started recording them.
    actions: Atom<Option<Arc<ActionEvents>>>,
}

impl TestNode {
    /// Start the in-process stream node `spec.stream` describes.
    pub fn start_stream(spec: NodeSpec) -> crate::Result<Self> {
        let stream = spec.stream.clone().unwrap_or_default();
        let (node, stream_context) = crate::actions::stream::build(&stream)?;
        let mut serving = Self::new(Some(node.clone()), None, spec, Some(node), Vec::new());
        serving.stream_context = stream_context;
        Ok(serving)
    }

    pub fn start(client_type: ClientType, spec: NodeSpec) -> Self {
        Self::try_start(client_type, spec).unwrap_or_else(|error| panic!("start node: {error}"))
    }

    /// [`TestNode::start`], failing with the node builder's error.
    pub fn try_start(client_type: ClientType, spec: NodeSpec) -> crate::Result<Self> {
        if spec.stream.is_some() {
            return Self::start_stream(spec);
        }
        if spec.own_process && matches!(client_type, ClientType::RustHttp | ClientType::Cli) {
            return Self::start_process(spec);
        }
        if let Some(binary) = spec.process {
            return Self::start_started(binary, spec);
        }
        let listen = match spec.listen.first() {
            Some(address) => address.clone(),
            None => "/ip4/127.0.0.1/tcp/0".to_owned(),
        };
        let client_type = match client_type {
            ClientType::GoHttp if spec.needs_rust_node() => ClientType::RustHttp,
            other => other,
        };
        match client_type {
            ClientType::InProcess if spec.serve_http => {
                let (config, url) = http_server(&spec);
                let node = Arc::new(build(&spec, &listen, Some(config))?);
                Ok(Self::new(
                    Some(node.clone()),
                    Some(url),
                    spec,
                    Some(node),
                    Vec::new(),
                ))
            }
            ClientType::InProcess => {
                let node = Arc::new(build(&spec, &listen, None)?);
                Ok(Self::new(
                    Some(node.clone()),
                    None,
                    spec,
                    Some(node),
                    Vec::new(),
                ))
            }
            ClientType::RustHttp | ClientType::Cli => {
                if client_type == ClientType::Cli {
                    let binary = crate::rust_binary();
                    assert!(
                        binary.is_file(),
                        "DEFRA_CLIENT=cli runs {}: build it with `cargo build -p cli`, or set \
                         DEFRA_RUST_BINARY",
                        binary.display()
                    );
                }
                let (config, url) = http_server(&spec);
                let node = Arc::new(build(&spec, &listen, Some(config))?);
                Ok(Self::new(None, Some(url), spec, Some(node), Vec::new()))
            }
            ClientType::GoHttp => Self::start_started(ProcessBinary::Go, spec),
        }
    }

    /// Start a Rust node in a process of its own, on `spec.dir`.
    fn start_process(spec: NodeSpec) -> crate::Result<Self> {
        let dir = spec.dir.clone().ok_or(crate::Error::CrashDirectory)?;
        let process = Arc::new(NodeProcess::start(dir.path())?);
        let mut node = Self::new(None, Some(process.url().to_owned()), spec, None, Vec::new());
        node.process = Some(process);
        Ok(node)
    }

    /// Start `defradb start` of `binary` in a process of its own: Go's
    /// libp2p node, or this binary's node from the flags and config the
    /// scenario writes, with the harness's defaults only where neither names
    /// them.
    fn start_started(binary: ProcessBinary, spec: NodeSpec) -> crate::Result<Self> {
        let path = match (binary, &spec.action_gate) {
            (ProcessBinary::Go, Some(_)) => crate::client_type::go_action_gate_binary()
                .map_err(|error| crate::Error::operation(error.to_string()))?,
            (ProcessBinary::Go, None) => go_binary().unwrap_or_else(|error| panic!("{error}")),
            (ProcessBinary::Rust, _) => crate::rust_binary(),
        };
        let listen = match spec.listen.first() {
            Some(address) => address.clone(),
            None => "/ip4/127.0.0.1/tcp/0".to_owned(),
        };
        let process = Arc::new(StartProcess::start(&StartOptions {
            binary,
            path,
            p2p: spec.network,
            // Go listens for libp2p there; a Rust node's pinc endpoint binds
            // where its own flags and config say.
            p2p_addr: (binary == ProcessBinary::Go).then_some(listen),
            dir: spec.dir.as_ref().map(|dir| dir.path().to_owned()),
            nac: spec.enable_nac,
            identity: spec
                .nac_owner
                .map(crate::scenario::identity::private_key_hex),
            // The Rust binary makes its own identity in its keyring.
            node_key: go_node_key(&spec).filter(|_| binary == ProcessBinary::Go),
            signing: spec.signing.is_some(),
            se_key: spec.se_key,
            development: spec.development.unwrap_or(false),
            keyring: spec.keyring,
            start_args: spec.start_args.clone(),
            start: spec.process_start.clone(),
            action_gate_dir: spec
                .action_gate
                .as_deref()
                .and_then(crate::action_gate::TestActionGate::go_dir)
                .map(std::path::Path::to_owned),
            hub: (binary == ProcessBinary::Rust && !spec.without_hub).then(|| {
                match spec.relay_hub {
                    true => RELAY_HUB.clone(),
                    false => PINC_HUB.clone(),
                }
            }),
        })?);
        let url = process.url()?;
        let mut started = Self::new(None, Some(url), spec, None, Vec::new());
        started.started = Some(Started {
            node: process,
            binary,
        });
        Ok(started)
    }

    fn new(
        node: Option<Arc<Node>>,
        url: Option<String>,
        spec: NodeSpec,
        embedded: Option<Arc<Node>>,
        held: Vec<Arc<dyn Any + Send + Sync>>,
    ) -> Self {
        Self {
            node,
            url,
            spec,
            embedded,
            process: None,
            started: None,
            _held: held,
            stream_context: None,
            events: Atom::new(None),
            actions: Atom::new(None),
        }
    }

    /// The node runs Go's defradb in another process.
    pub fn is_go(&self) -> bool {
        match &self.started {
            Some(started) => started.binary == ProcessBinary::Go,
            None => self.embedded.is_none() && self.process.is_none(),
        }
    }

    /// The process of a Rust node that runs in one of its own.
    pub fn process(&self) -> Option<&Arc<NodeProcess>> {
        self.process.as_ref()
    }

    /// The `defradb start` process serving the node, and which binary it is.
    pub fn started(&self) -> Option<&Started> {
        self.started.as_ref()
    }

    /// This node, now serving at `url`: a purge restarts its process in
    /// place, so the spec and the process stay.
    pub fn served_at(&self, url: String) -> Self {
        let mut node = Self::new(None, Some(url), self.spec.clone(), None, self._held.clone());
        node.process = self.process.clone();
        node.started = self.started.clone();
        node
    }

    /// The Rust node behind any client; `None` for a Go node.
    pub fn core(&self) -> Option<Arc<Node>> {
        self.embedded.clone()
    }

    /// Stop the node through the core's shutdown; a Go node and a CLI node
    /// are stopped when they are dropped.
    pub async fn stop(&self) {
        if let Some(node) = &self.embedded {
            node.shutdown().await.unwrap();
        }
        if let Some(process) = &self.process {
            process
                .stop()
                .unwrap_or_else(|error| panic!("stop the node: {error}"));
        }
    }

    /// Start recording the node's update, merge, topic, peer disconnection,
    /// peer exchange and replicator replay completion events.
    pub fn watch(&self) -> crate::Result<()> {
        self.watch_harness().map_err(crate::Error::operation)
    }

    pub(crate) fn watch_harness(&self) -> Result<(), String> {
        let node = self
            .embedded
            .as_ref()
            .ok_or("events of a node in another process")?;
        let subscription = node.event_bus().subscribe(&[
            EventName::Update,
            EventName::MergeComplete,
            EventName::TopicPeerEvent,
            EventName::PeerConnection,
            EventName::P2PGossipHeadDropped,
            EventName::P2PBroadcastDropped,
            EventName::SEArtifactReceived,
            EventName::PeersLearned,
            EventName::ReplicatorCompleted,
        ]);
        self.events
            .store(Some(Arc::new(Events::new(subscription.into_receiver()))));
        Ok(())
    }

    /// Start recording the node's collection action events, as Go's
    /// `action.events.start` does; recording again keeps the first record.
    pub fn listen_actions(&self) -> crate::Result<Arc<ActionEvents>> {
        self.listen_actions_harness()
            .map_err(crate::Error::operation)
    }

    pub(crate) fn listen_actions_harness(&self) -> Result<Arc<ActionEvents>, String> {
        if let Some(actions) = self.actions.load_clone() {
            return Ok(actions);
        }
        let node = self
            .embedded
            .as_ref()
            .ok_or("action events of a node in another process")?;
        let subscription = node.event_bus().subscribe(&[EventName::ActionExecution]);
        let actions = Arc::new(ActionEvents::new(subscription.into_receiver()));
        self.actions.store(Some(actions.clone()));
        Ok(actions)
    }

    /// The node's recorded action events, when recording started.
    pub fn action_events(&self) -> Option<Arc<ActionEvents>> {
        self.actions.load_clone()
    }

    pub fn events(&self) -> crate::Result<Arc<Events>> {
        self.events_harness().map_err(crate::Error::operation)
    }

    pub(crate) fn events_harness(&self) -> Result<Arc<Events>, String> {
        self.events
            .load_clone()
            .ok_or_else(|| "no events recorded: WaitForPeersEvents { start } did not run".into())
    }

    /// Wait for the next `ReplicatorCompleted` after `action`, up to
    /// `deadline`, as Go's harness does after adding a replicator.
    pub fn replicator_completed<F, T>(&self, action: F, deadline: Duration) -> crate::Result<T>
    where
        F: ReplicatorCompletedCallback<T>,
    {
        let Some(node) = &self.embedded else {
            return action();
        };
        let completed = node
            .event_bus()
            .subscribe(&[EventName::ReplicatorCompleted])
            .into_receiver();
        let done = action()?;
        drop(workers::block_on_timeout(completed.recv(), deadline));
        Ok(done)
    }

    /// The Rust node behind whichever client the test runs through, for the
    /// test's own view of it; `None` for a Go node.
    pub fn embedded(&self) -> Option<&Arc<Node>> {
        self.embedded.as_ref()
    }

    /// The node's P2P addresses, as Go's `PeerInfo` lists them: the test's
    /// own view of the node, whichever client the test runs through.
    pub fn peer_info(&self) -> crate::Result<Vec<String>> {
        // The node's NAC owner may read it once NAC is on.
        let owner = self.spec.nac_owner;
        match (&self.embedded, &self.url) {
            (Some(node), _) => {
                let scoped = match owner {
                    Some(seed) => node
                        .with_identity(::identity::Did::new(crate::scenario::identity::did(seed))?),
                    None => node.anonymous(),
                };
                workers::block_on(scoped.peer_info())?
                    .map_err(|error| crate::Error::PeerNode(Box::new(error)))
            }
            (None, Some(url)) => {
                let token = owner.map(|seed| {
                    cli::commands::client::generate_auth_token(
                        &crate::scenario::identity::private_key_hex(seed),
                        url,
                    )
                    .expect("a token for a test identity")
                });
                let client = HttpClient::new(url, &network_edge())
                    .map_err(|error| crate::Error::PeerHttp(Box::new(error)))?
                    .with_auth_token(token);
                workers::block_on(network_edge().spawn(async move { client.peer_info().await }))??
                    .map_err(|error| crate::Error::PeerHttp(Box::new(error)))
            }
            (None, None) => Ok(Vec::new()),
        }
    }
}

/// The HTTP server a node of `spec` serves, and the URL it answers at.
fn http_server(spec: &NodeSpec) -> (HttpConfig, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind port");
    let url = format!("http://{}", listener.local_addr().expect("local address"));
    let mut config = HttpConfig::with_listener(listener)
        .expect("http config")
        .with_collection_management(true);
    if let Some((ttl, tick)) = spec.txn_ttl {
        config = config
            .with_transaction_idle_timeout(ttl)
            .with_transaction_cleanup_interval(tick);
    }
    if let Some(bound) = spec.commit_timeout {
        config = config.with_commit_timeout(bound);
    }
    if let Some(cap) = spec.max_backup_size {
        config = config.with_max_backup_size(cap);
    }
    (config, url)
}

fn build(spec: &NodeSpec, listen: &str, http: Option<HttpConfig>) -> crate::Result<Node> {
    // Every Rust node runs in this process. Go's test binary encrypts with its
    // fixed test nonce and test key, so expected `_commits` ciphertexts only
    // match with both, as the FFI's `defra_init` sets them for Go's suite.
    crypto::encryption::nonce::set_deterministic_nonce(true);
    defra_core::encryption::set_deterministic_encryption_key(true);
    let mut builder = Node::builder();
    if let Some(dir) = &spec.dir {
        builder = builder.data_path(dir.path());
    }
    if let Some(backups) = &spec.backups {
        builder = builder.with_backup_dir(backups.path());
    }
    if let Some(fault) = &spec.fault {
        let mut options = storage::RegolithStoreOptions::default();
        options.engine = options.engine.env(fault.clone());
        builder = builder.with_regolith_options(options);
    }
    // A node that takes access hooks needs a transport for them, so a node
    // with a refused read or a write validator runs pinc even when it is not
    // networked.
    let write_validator = spec
        .accept_truncate
        .map(|accept| {
            Arc::new(crate::truncate_validator::TruncateValidator::new(
                accept,
                &spec.expected_truncate_filters,
            )) as Arc<dyn query::access_hooks::WriteValidator>
        })
        .or_else(|| spec.write_validator.clone());
    if spec.network
        || spec.refused_reads.is_some()
        || write_validator.is_some()
        || spec.merge_hold.is_some()
        || spec.orphan_sweep.is_some()
    {
        builder = pinc_transport(builder, spec, listen);
    }
    if let Some(config) = http {
        builder = builder.with_http(config);
    } else {
        if spec.embedder_transactions {
            builder = builder.with_txn_ownership(TxnOwnership::Embedder);
        }
        if let Some((ttl, tick)) = spec.txn_ttl {
            builder = builder.with_transaction_idle_timeout(ttl, tick);
        }
    }
    // `with_access_hooks` replaces the hooks it holds, so a node that both
    // refuses reads and validates writes gets both validators on one value.
    if spec.refused_reads.is_some() || write_validator.is_some() || spec.merge_hold.is_some() {
        let mut hooks = match &spec.merge_hold {
            Some(hold) => {
                defra_node::AccessHooks::new([hold.collection()]).with_merge_validator(hold.clone())
            }
            None => defra_node::AccessHooks::default(),
        };
        if let Some(collection) = &spec.refused_reads {
            let validator = crate::refused_reads::RefusedReads::new(collection.clone());
            hooks = hooks.with_read_validator(Arc::new(validator));
        }
        if let Some(validator) = write_validator {
            hooks = hooks.with_write_validator(validator);
        }
        builder = builder.with_access_hooks(hooks);
    }
    if let Some(links) = &spec.local_links {
        builder = builder.with_local_links(links.config.clone());
    }
    if let Some(access) = &spec.genesis_read_access {
        builder = builder
            .with_document_projector(Arc::new(crate::genesis_read_access::OptIn::new(access)));
    }
    if let Some(retries) = spec.max_txn_retries {
        builder = builder.with_max_txn_retries(retries);
    }
    builder = builder
        .with_store_tuning(spec.store_tuning)
        .with_store_profile(spec.store_profile);
    if let Some(url) = &spec.embedding_url {
        builder = builder.with_embedding_url(url.clone());
    }
    if let Some(key) = &spec.embedding_api_key {
        builder = builder.with_embedding_api_key(key.clone());
    }
    if let Some(retries) = spec.max_txn_retries {
        builder = builder.with_max_txn_retries(retries);
    }
    if let Some(every) = spec.deferred_index_sweep {
        builder = builder.with_deferred_index_sweep(every);
    }
    if let Some(every) = spec.vector_index_sweep {
        builder = builder.with_vector_index_sweep(every);
    }
    if let Some(bytes) = spec.vector_memory_budget {
        builder = builder.with_vector_memory_budget(bytes);
    }
    if let Some(timeout) = spec.query_timeout {
        builder = builder.with_query_timeout(timeout);
    }
    if let Some(enabled) = spec.compiled_queries {
        builder = builder.with_compiled_queries(enabled);
    }
    if let Some(enabled) = spec.compiled_query_sharing {
        builder = builder.with_compiled_query_sharing(enabled);
    }
    if let Some(bytes) = spec.compiled_query_cache_bytes {
        builder = builder.with_compiled_query_cache_bytes(bytes);
    }
    if let Some(gate) = &spec.compiled_query_gate {
        builder = builder.with_compiled_query_gate(gate.clone());
    }
    if spec.max_join_rows.is_some() || spec.max_fragment_nesting.is_some() {
        let mut limits = query::QueryLimits::default();
        if let Some(rows) = spec.max_join_rows {
            limits.max_join_rows = rows;
        }
        if let Some(depth) = spec.max_fragment_nesting {
            limits.max_fragment_nesting = depth;
        }
        builder = builder.with_query_limits(limits);
    }
    if let Some(gate) = &spec.action_gate {
        builder = builder.with_action_start_gate(gate.clone());
    }
    if let Some(filter) = &spec.replication_filter {
        builder = builder.with_replication_filter(filter.clone());
    }
    if let Some(gate) = &spec.index_gate {
        builder = builder.with_index_build_gate(gate.clone());
    }
    if let Some(docs) = spec.backfill_batch_docs {
        builder = builder.with_backfill_batch_docs(docs);
    }
    if let Some(gate) = &spec.commit_gate {
        builder = builder.with_commit_gate(gate.clone());
    }
    builder = builder.with_backup_export_gate(spec.export_hold.clone());
    if spec.registered_identity {
        builder = builder
            .with_node_identity_did(register_node_identity(spec).map_err(crate::Error::operation)?);
    } else if spec.node_identity.is_some() || spec.signing.is_some() {
        builder = builder.with_signing_key(signing_key(spec));
    }
    // Go keeps the identity and the signing apart: a node with an identity
    // signs only when the scenario turns signing on, and its requests act as
    // their callers either way. A node on Vera signs with its identity
    // whatever the scenario says.
    if spec.node_identity.is_some() && spec.signing.is_none() {
        builder = match spec.vera {
            Some(_) => builder.with_requests_as_callers(),
            None => builder.with_identity_only(),
        };
    }
    if let Some((vera, home)) = &spec.vera {
        // The node acts on Vera as its own identity, Go's `NodeIdentity(i)`,
        // as a Go node signs its remote ACP requests with its identity.
        let seed = spec.node_identity.or(spec.go_index).unwrap_or(u64::MAX);
        let key = crate::scenario::identity::node_private_key(seed);
        builder = builder.with_vera(vera.config(&key, home.path())?);
    }
    if let Some(owner) = &spec.node_acp_owner {
        builder = builder.with_node_acp_owner(owner.clone());
    }
    if spec.enable_nac {
        builder = match &spec.nac_owner {
            Some(seed) => builder.with_node_acp_owner(crate::scenario::identity::did(*seed)),
            None => builder.with_node_acp_enabled(),
        };
    }
    builder = builder.with_development(spec.development.unwrap_or(true));
    if !spec.no_purge_handler {
        builder = builder.with_purge_handler(Arc::new(TestPurgeHandler(spec.purges.clone())));
    }
    let node = workers::block_on(builder.build())
        .expect("run builder")
        .map_err(|error| crate::Error::operation(error.to_string()))?;
    if let Some(hold) = &spec.merge_hold {
        hold.watch(node.database());
    }
    if let Some(key) = spec.se_key {
        let system = node.p2p_system().ok_or_else(|| {
            crate::Error::operation("searchable encryption needs a node with P2P".to_owned())
        })?;
        system
            .set_replicator_push_options(defra_node::ReplicatorPushOptions {
                se_encryption_key: Some(defra_node::Zeroizing::new(key.to_vec())),
                se_identity_pubkey: None,
            })
            .map_err(|error| crate::Error::operation(error.to_string()))?;
    }
    Ok(node)
}

/// Run `builder`'s node over pinc, on loopback unless `spec.pinc_bind`
/// says otherwise. A node restarted on its old address binds the port that
/// address names; its key lives in its store, so a restart keeps its peer id.
/// A node the CLI's loader configured with no pinc port arrives here on a
/// port the OS picks unless the test keeps `defradb start`'s default
/// (`cli_default_port`): such a node binds its configured address on every
/// start, as `defradb start` does.
fn pinc_transport(
    builder: defra_node::NodeBuilder,
    spec: &NodeSpec,
    listen: &str,
) -> defra_node::NodeBuilder {
    let configured = spec.pinc_bind;
    let held = listen
        .split_once('@')
        .and_then(|(_, addrs)| addrs.split(',').next())
        .and_then(|addr| addr.parse().ok());
    let bind = match spec.cli_default_port {
        true => configured.or(held),
        false => held.or(configured),
    }
    .unwrap_or_else(|| std::net::SocketAddr::from(([127, 0, 0, 1], 0)));
    let hubs = match (
        spec.without_hub,
        spec.dual_stack_relay,
        spec.pinc_hubs.is_empty(),
        spec.relay_hub,
    ) {
        (true, ..) => Vec::new(),
        (false, Some(ipv6), ..) => vec![dual_stack_relay_hub(ipv6)],
        (false, None, false, _) => spec.pinc_hubs.clone(),
        (false, None, true, true) => vec![RELAY_HUB.clone()],
        (false, None, true, false) => vec![PINC_HUB.clone()],
    };
    let builder = match spec.peer_key {
        Some((ed25519, ml_dsa)) => {
            builder.with_start_peer_key(defra_node::StartPeerKey::from_seed_pair(ed25519, ml_dsa))
        }
        None => builder,
    };
    let mut config = defra_node::PincConfig {
        bind,
        public_addrs: spec.pinc_public_addrs.clone(),
        allowlist: if spec.pinc_allowed_peers.is_empty() {
            defra_pinc::PincAllowlistConfig::AcceptAll
        } else {
            defra_pinc::PincAllowlistConfig::Explicit(
                spec.pinc_allowed_peers.iter().cloned().collect(),
            )
        },
        peer_key: defra_node::PeerKeySource::Store,
        max_connections: 16,
        hubs: match spec.local_links {
            Some(_) => Vec::new(),
            None => hubs,
        },
        hub_ca: spec.pinc_hub_ca.clone(),
        bootstrap_peers: spec.bootstrap_peers.clone(),
        ..Default::default()
    };
    if let Some(max_topics) = spec.pinc_max_topics {
        config.max_topics = max_topics;
    }
    if let Some(publish_document_topics) = spec.publish_document_topics {
        config.sync.publish_document_topics = publish_document_topics;
    }
    if let Some(depth) = spec.max_merge_depth {
        config.max_merge_depth = depth;
    }
    if let Some(sweep) = spec.orphan_sweep {
        config.orphan_sweep = sweep;
    }
    if let Some(limits) = &spec.rpc_limits {
        let rpc = &mut config.rpc_limits;
        let set = |field: &mut usize, value: Option<usize>| {
            if let Some(value) = value {
                *field = value;
            }
        };
        set(&mut rpc.calls_per_peer, limits.calls_per_peer);
        set(&mut rpc.streams_per_peer, limits.streams_per_peer);
        set(&mut rpc.transactions_per_peer, limits.transactions_per_peer);
        set(&mut rpc.signing_per_peer, limits.signing_per_peer);
        set(&mut rpc.backups_per_peer, limits.backups_per_peer);
        set(&mut rpc.max_list_items, limits.max_list_items);
        if let Some(bytes) = limits.chain_spool_bytes {
            rpc.chain_spool_bytes = bytes;
        }
    }
    if let Some(limits) = &spec.admission {
        config.sync.max_pending_dags = limits.max_pending_dags;
        config.sync.rate_limit_burst = limits.rate_limit_burst;
        config.sync.rate_limit_rate = limits.rate_limit_rate;
        if let Some(max) = limits.max_active_car_serves {
            config.sync.max_active_car_serves = max;
        }
        if let Some(bytes) = limits.deferral_peer_bytes {
            config.sync.gossip_deferral_peer_bytes = bytes;
        }
        if let Some(max) = limits.max_doc_sync_request_doc_ids {
            config.sync.max_doc_sync_request_doc_ids = max;
        }
    }
    if let Some(gate) = &spec.replicator_gate {
        config.replicator_change_gate = Some(defra_node::ReplicatorChangeGateHandle(gate.clone()));
    }
    if let Some(pacing) = &spec.replay_pacing {
        config.sync.replay_rate_limit_burst = pacing.burst;
        config.sync.replay_rate_limit_rate = pacing.rate;
    }
    builder.with_pinc(config)
}

/// The pinc hub every node of this test process names: pinc topics run
/// through a hub.
static PINC_HUB: regolith::sync::Lazy<String> =
    regolith::sync::Lazy::new(|| spawn_hub(0x48, false));

/// The hub the nodes started with `relay_hub` name: it also runs pinc's
/// relay role, so its members reach each other by peer id alone.
static RELAY_HUB: regolith::sync::Lazy<String> =
    regolith::sync::Lazy::new(|| spawn_hub(0x52, true));

/// An open hub on loopback for the rest of the process, and its ticket.
fn spawn_hub(seed: u8, relay: bool) -> String {
    let bind = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
    spawn_hub_on(seed, relay, bind, Vec::new()).expect("the pinc hub binds")
}

fn spawn_hub_on(
    seed: u8,
    relay: bool,
    bind: std::net::SocketAddr,
    public_addrs: Vec<std::net::SocketAddr>,
) -> Result<String, String> {
    let edge = edge::testing::edge();
    let seeds = defra_pinc::PeerSeeds::from_arrays([seed; 32], [seed.wrapping_add(1); 32]);
    let mut config = defra_node::PincHubConfig::new(seeds, bind);
    config.relay = relay;
    config.public_addrs = public_addrs;
    config.members = defra_node::defra_pinc::PincAllowlistConfig::AcceptAll;
    let (ticket, _, task) = workers::block_on(
        edge.clone()
            .spawn(async move { defra_node::spawn_pinc_hub(config, edge).await }),
    )
    .expect("the test thread waits")
    .expect("the hub task runs")
    .map_err(|error| error.to_string())?;
    // ponytail: the hub lives as long as the process; nothing stops it.
    std::mem::forget(task);
    Ok(ticket)
}

/// What the host must give the relay tests of nodes on two loopback families,
/// or the first thing it lacks, in one sentence.
fn dual_stack_loopback() -> Result<(), String> {
    use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
    let lacks = |what: &str, error: std::io::Error| {
        format!("the relay tests need {what}, and this host has none: {error}")
    };
    UdpSocket::bind((Ipv6Addr::LOCALHOST, 0))
        .map_err(|error| lacks("the IPv6 loopback (::1)", error))?;
    let wildcard = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
        .map_err(|error| lacks("an IPv6 wildcard socket", error))?;
    let port = wildcard
        .local_addr()
        .map_err(|error| lacks("an IPv6 wildcard socket", error))?
        .port();
    let takes_ipv4 = "an IPv6 wildcard socket that also takes IPv4 packets (IPV6_V6ONLY off)";
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|sender| sender.send_to(b"?", (Ipv4Addr::LOCALHOST, port)))
        // A loaded machine hands a loopback packet over late rather than losing
        // it, so only a long wait says this host does not take IPv4 there.
        .and_then(|_| wildcard.set_read_timeout(Some(std::time::Duration::from_secs(30))))
        .and_then(|()| wildcard.recv_from(&mut [0u8; 1]))
        .map_err(|error| lacks(takes_ipv4, error))?;
    Ok(())
}

/// The relaying hub whose members can be on the IPv4 loopback or on the IPv6
/// one: its id and the port it serves both families on, or what the host lacks.
static DUAL_STACK_RELAY_HUB: regolith::sync::Lazy<Result<(String, u16), String>> =
    regolith::sync::Lazy::new(|| {
        use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
        dual_stack_loopback()?;
        // The hub names its own port as its public address, which is what
        // lets it start on a host with no network, so the port has to be
        // known before it binds: a port both families have free, picked
        // again if another process takes it first.
        let mut last = String::new();
        for _ in 0..5 {
            let port = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
                .and_then(|socket| socket.local_addr())
                .map_err(|error| format!("the OS has no free UDP port: {error}"))?
                .port();
            let anywhere = SocketAddr::from((Ipv6Addr::UNSPECIFIED, port));
            let public = vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))];
            match spawn_hub_on(0x53, true, anywhere, public) {
                Ok(ticket) => {
                    let (id, _) = ticket.split_once('@').expect("a ticket names an address");
                    return Ok((id.to_owned(), port));
                }
                Err(error) => last = error,
            }
        }
        Err(format!("the relay hub did not bind in 5 tries: {last}"))
    });

/// The ticket of the relaying hub of [`DUAL_STACK_RELAY_HUB`] at its address
/// on the IPv6 loopback, or at its address on the IPv4 one. A node on the one
/// and a node on the other both reach the hub and so each other through it,
/// and neither has an address of the other it could send a packet to: no
/// direct path exists between them, so what they say to each other is relayed.
///
/// # Panics
/// With one sentence saying what the host lacks, when it cannot give both
/// loopback families to one hub: the tests that need it never skip.
pub fn dual_stack_relay_hub(ipv6: bool) -> String {
    let (id, port) = match &*DUAL_STACK_RELAY_HUB {
        Ok(hub) => hub,
        Err(lacks) => panic!("{lacks}"),
    };
    match ipv6 {
        true => format!("{id}@[::1]:{port}"),
        false => format!("{id}@127.0.0.1:{port}"),
    }
}

/// The key a node signs with: its node identity's, or, for a node that only
/// signs, a key of its own that no test identity shares.
fn signing_key(spec: &NodeSpec) -> defra_node::SigningKey {
    // Go's node `i` signs as `NodeIdentity(i)` unless told otherwise.
    let seed = spec.node_identity.or(spec.go_index).unwrap_or(u64::MAX);
    let key = crate::scenario::identity::node_private_key(seed).to_vec();
    match spec.signing.unwrap_or_default() {
        KeyType::Secp256k1 => defra_node::SigningKey::Secp256k1(key),
        KeyType::MlDsa65 => defra_node::SigningKey::MlDsa65(key),
        // An Ed25519 key is stored as its seed and its public key.
        KeyType::Ed25519 => defra_node::SigningKey::Ed25519(
            crypto::keys::ed25519::ed25519_key_from_seed(&key)
                .expect("any 32 bytes are an Ed25519 seed"),
        ),
    }
}

/// Registers the key a node started as `spec` signs with in the process's
/// signing registry, as an FFI host registers an identity before
/// `defra_node_new`, and answers its DID. The registration is pinned for the
/// process, so a restart registers the same signer again.
fn register_node_identity(spec: &NodeSpec) -> Result<String, String> {
    use defra_core::signing::{SigningConfig, SigningKeyType};
    let seed = spec.node_identity.or(spec.go_index).unwrap_or(u64::MAX);
    let (key_type, signing_key_type) = match spec.signing.unwrap_or_default() {
        KeyType::Secp256k1 => (::identity::KeyType::Secp256k1, SigningKeyType::Secp256k1),
        KeyType::Ed25519 => (::identity::KeyType::Ed25519, SigningKeyType::Ed25519),
        KeyType::MlDsa65 => (::identity::KeyType::MlDsa65, SigningKeyType::MlDsa65),
    };
    let raw = ::identity::RawIdentity::from_bytes(
        key_type,
        &crate::scenario::identity::node_private_key(seed),
    )
    .map_err(|error| error.to_string())?;
    let did = ::identity::Identity::did(&raw)
        .map_err(|error| error.to_string())?
        .to_string();
    let public_key_bytes = raw.public_key_bytes();
    defra_core::signing::store_identity(
        &did,
        SigningConfig {
            key_type: signing_key_type,
            private_key_bytes: SigningConfig::private_key_bytes_from_vec(raw.private_key_bytes()),
            public_key_hex: hex::encode(&public_key_bytes),
            public_key_bytes,
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(did)
}

/// The node identity a Go node started as `spec` loads from its keyring: the
/// key a Rust node started the same way signs with.
fn go_node_key(spec: &NodeSpec) -> Option<crate::process::NodeKey> {
    if spec.node_identity.is_none() && spec.signing.is_none() {
        return None;
    }
    let (key_type, raw) = match signing_key(spec) {
        defra_node::SigningKey::Secp256k1(key) => ("secp256k1", key),
        // Go's Ed25519 private key is the seed, then the public key.
        defra_node::SigningKey::Ed25519(pair) => ("ed25519", pair),
        _ => unreachable!("a test node signs with secp256k1 or Ed25519"),
    };
    Some(crate::process::NodeKey { key_type, raw })
}

/// The public key (hex) and key type a node started as `spec` signs blocks
/// with, as their signature headers name it; `None` when it does not sign.
pub fn signer_public_key(spec: &NodeSpec) -> Option<(String, KeyType)> {
    // An identity alone signs nothing.
    spec.signing?;
    let public = |key_type, key: Vec<u8>| {
        ::identity::RawIdentity::from_bytes(key_type, &key)
            .expect("a valid key")
            .public_key_bytes()
    };
    let public = match signing_key(spec) {
        defra_node::SigningKey::Secp256k1(key) => public(::identity::KeyType::Secp256k1, key),
        // The seed, then the public key.
        defra_node::SigningKey::Ed25519(pair) => pair[32..].to_vec(),
        defra_node::SigningKey::MlDsa65(seed) => public(::identity::KeyType::MlDsa65, seed),
        _ => unreachable!("a test node signs with secp256k1 or Ed25519"),
    };
    Some((hex::encode(public), spec.signing.unwrap_or_default()))
}

/// The named field links of the block `bytes` encode, as Go's harness reads
/// `Block.Links`; none when the bytes are not a block.
fn field_links(bytes: &[u8]) -> RapidHashMap<String, String> {
    defra_core::block::Block::from_dag_cbor(bytes)
        .ok()
        .and_then(|block| block.links)
        .into_iter()
        .flatten()
        .filter(|link| link.name != "_head")
        .map(|link| (link.name, link.link.to_string()))
        .collect()
}

/// What a node's events said, read in order by the waits.
#[derive(Clone, Default)]
struct EventLog {
    /// Local updates not yet awaited, oldest first: (document, head).
    updates: VecDeque<(String, String)>,
    /// Every (document, head) a merge completed.
    merged: RapidHashSet<(String, String)>,
    /// The newest head seen for each document.
    heads: RapidHashMap<String, String>,
    /// Topic events not yet awaited: (topic, peer, JOINED or LEFT).
    topics: VecDeque<(String, String, String)>,
    /// Peers that opened a connection, not yet awaited, oldest first.
    connected: VecDeque<String>,
    /// Peers whose last connection closed, not yet awaited, oldest first.
    disconnected: VecDeque<String>,
    /// Gossip heads the node dropped past a deferral budget, not yet awaited.
    gossip_dropped: VecDeque<events::P2PGossipHeadDroppedData>,
    /// Committed writes whose gossip broadcast was dropped or failed, not yet awaited.
    broadcast_dropped: VecDeque<events::P2PBroadcastDroppedData>,
    /// The peers whose lists the node read and settled the dials of, not yet
    /// awaited, oldest first.
    peers_learned: VecDeque<String>,
    /// The replicators whose initial replay finished, not yet awaited,
    /// oldest first.
    replicators_completed: VecDeque<String>,
    /// Every document a searchable-encryption artifact arrived for.
    se_synced: RapidHashSet<String>,
    /// The field blocks each local update's head links to, by head: field
    /// name to block CID, as Go's harness records `FieldCIDs`.
    field_cids: RapidHashMap<String, RapidHashMap<String, String>>,
}

/// A node's recorded events.
pub struct Events {
    receiver: events::SubscriptionReceiver,
    log: Atom<EventLog>,
}

/// Why a wait for the next node event failed.
#[derive(Debug, thiserror::Error)]
pub enum EventWaitError {
    #[error("the node's event stream closed")]
    Closed,
    #[error("no event within {0:?}")]
    Timeout(Duration),
    #[error("could not wait for the node's next event: {0}")]
    Wait(#[source] workers::Error),
}

impl Events {
    fn new(receiver: events::SubscriptionReceiver) -> Self {
        Self {
            receiver,
            log: Atom::new(EventLog::default()),
        }
    }

    fn update<F>(&self, change: F)
    where
        F: UpdateCallback,
    {
        let mut log = self.log.load_clone();
        change(&mut log);
        self.log.store(log);
    }

    /// Receive one event within `deadline` and record it. The wait parks the
    /// calling test thread: an off-worker timer would run on the process's
    /// default pool, the first node's, and end the wait when that node stops.
    fn receive(&self, deadline: Duration) -> Result<(), EventWaitError> {
        let message = match workers::block_on_timeout(self.receiver.recv(), deadline) {
            Ok(Some(message)) => message,
            Ok(None) => return Err(EventWaitError::Closed),
            Err(workers::Error::TimedOut) => return Err(EventWaitError::Timeout(deadline)),
            Err(error) => return Err(EventWaitError::Wait(error)),
        };
        match message.data {
            MessageData::Update(update) if !update.is_relay => {
                let key = match update.doc_id.is_empty() {
                    true => update.collection_id,
                    false => update.doc_id,
                };
                let head = (key, update.cid.to_string());
                let fields = field_links(&update.block);
                self.update(|log| {
                    log.heads.insert(head.0.clone(), head.1.clone());
                    log.field_cids.insert(head.1.clone(), fields);
                    log.updates.push_back(head);
                });
            }
            MessageData::MergeComplete(merge) => {
                let key = match merge.doc_id.is_empty() {
                    true => merge.collection_id,
                    false => merge.doc_id,
                };
                let head = (key, merge.cid.to_string());
                self.update(|log| {
                    log.heads.insert(head.0.clone(), head.1.clone());
                    log.merged.insert(head);
                });
            }
            MessageData::TopicPeerEvent(event) => {
                self.update(|log| {
                    log.topics
                        .push_back((event.topic, event.peer_id, event.event_type))
                });
            }
            MessageData::PeerConnection(event) if event.connected => {
                self.update(|log| log.connected.push_back(event.peer_id))
            }
            MessageData::PeerConnection(event) => {
                self.update(|log| log.disconnected.push_back(event.peer_id))
            }
            MessageData::P2PGossipHeadDropped(event) => {
                self.update(|log| log.gossip_dropped.push_back(event))
            }
            MessageData::P2PBroadcastDropped(event) => {
                self.update(|log| log.broadcast_dropped.push_back(event))
            }
            MessageData::SEArtifactReceived(event) => self.update(|log| {
                log.se_synced.insert(event.doc_id);
            }),
            MessageData::PeersLearned(event) => {
                self.update(|log| log.peers_learned.push_back(event.peer_id))
            }
            MessageData::ReplicatorCompletedWithData(event) => {
                self.update(|log| log.replicators_completed.push_back(event.peer_id))
            }
            _ => {}
        }
        Ok(())
    }

    /// The field blocks update head `cid` links to, by field name.
    pub fn field_cids(&self, cid: &str) -> RapidHashMap<String, String> {
        self.log
            .load_clone()
            .field_cids
            .get(cid)
            .cloned()
            .unwrap_or_default()
    }

    /// The heads of the next local updates, one for each of `keys` (a
    /// document ID, or a branchable collection's ID), in any order, as Go's
    /// harness reads them.
    pub fn next_updates(&self, keys: &[&str], deadline: Duration) -> crate::Result<Vec<String>> {
        self.next_updates_harness(keys, deadline)
            .map_err(crate::Error::operation)
    }

    pub(crate) fn next_updates_harness(
        &self,
        keys: &[&str],
        deadline: Duration,
    ) -> Result<Vec<String>, String> {
        let mut heads: RapidHashMap<String, String> = RapidHashMap::new();
        while heads.len() < keys.len() {
            let mut log = self.log.load_clone();
            let Some((key, head)) = log.updates.pop_front() else {
                self.receive(deadline).map_err(|error| error.to_string())?;
                continue;
            };
            self.log.store(log);
            if !keys.contains(&key.as_str()) || heads.contains_key(&key) {
                return Err(format!("unexpected update to {key}; expected {keys:?}"));
            }
            heads.insert(key, head);
        }
        Ok(keys.iter().map(|key| heads[*key].clone()).collect())
    }

    /// Wait until a searchable-encryption artifact arrived for each of
    /// `doc_ids`, as Go's `WaitForSESync` waits for `SEArtifactReceived`.
    pub fn se_synced(&self, doc_ids: &[String], deadline: Duration) -> crate::Result<()> {
        self.se_synced_harness(doc_ids, deadline)
            .map_err(crate::Error::operation)
    }

    pub(crate) fn se_synced_harness(
        &self,
        doc_ids: &[String],
        deadline: Duration,
    ) -> Result<(), String> {
        loop {
            let log = self.log.load_clone();
            let missing: Vec<&String> = doc_ids
                .iter()
                .filter(|id| !log.se_synced.contains(*id))
                .collect();
            if missing.is_empty() {
                return Ok(());
            }
            self.receive(deadline)
                .map_err(|reason| format!("no SE artifact for {missing:?}: {reason}"))?;
        }
    }

    /// Wait until `doc_id` has merged `head`, or already holds it as its
    /// newest head.
    pub fn merged(&self, doc_id: &str, head: &str, deadline: Duration) -> crate::Result<()> {
        self.merged_harness(doc_id, head, deadline)
            .map_err(crate::Error::operation)
    }

    pub(crate) fn merged_harness(
        &self,
        doc_id: &str,
        head: &str,
        deadline: Duration,
    ) -> Result<(), String> {
        let key = (doc_id.to_owned(), head.to_owned());
        loop {
            let log = self.log.load_clone();
            if log.merged.contains(&key) || log.heads.get(doc_id).map(String::as_str) == Some(head)
            {
                return Ok(());
            }
            self.receive(deadline)
                .map_err(|reason| format!("{doc_id} did not merge {head}: {reason}"))?;
        }
    }

    /// The next `count` gossip heads the node dropped past a deferral budget.
    pub fn gossip_dropped(
        &self,
        count: usize,
        deadline: Duration,
    ) -> crate::Result<Vec<events::P2PGossipHeadDroppedData>> {
        self.gossip_dropped_harness(count, deadline)
            .map_err(crate::Error::operation)
    }

    pub(crate) fn gossip_dropped_harness(
        &self,
        count: usize,
        deadline: Duration,
    ) -> Result<Vec<events::P2PGossipHeadDroppedData>, String> {
        let end = std::time::Instant::now() + deadline;
        let mut dropped = Vec::with_capacity(count);
        while dropped.len() < count {
            let mut log = self.log.load_clone();
            if let Some(event) = log.gossip_dropped.pop_front() {
                self.log.store(log);
                dropped.push(event);
                continue;
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            self.receive(left).map_err(|reason| {
                format!(
                    "{} of {count} dropped gossip heads: {reason}",
                    dropped.len()
                )
            })?;
        }
        Ok(dropped)
    }

    pub(crate) fn broadcast_dropped_harness(
        &self,
        count: usize,
        deadline: Duration,
    ) -> Result<Vec<events::P2PBroadcastDroppedData>, String> {
        let end = std::time::Instant::now() + deadline;
        let mut dropped = Vec::with_capacity(count);
        while dropped.len() < count {
            let mut log = self.log.load_clone();
            if let Some(event) = log.broadcast_dropped.pop_front() {
                self.log.store(log);
                dropped.push(event);
                continue;
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            self.receive(left).map_err(|reason| {
                format!("{} of {count} dropped broadcasts: {reason}", dropped.len())
            })?;
        }
        Ok(dropped)
    }

    /// Wait until every peer in `wanted` has opened a connection to the node,
    /// consuming one connection event per peer; events from other peers stay
    /// for a later wait.
    pub fn connected(
        &self,
        mut wanted: RapidHashSet<String>,
        deadline: Duration,
    ) -> crate::Result<()> {
        let end = std::time::Instant::now() + deadline;
        loop {
            let mut log = self.log.load_clone();
            log.connected.retain(|peer| !wanted.remove(peer));
            self.log.store(log);
            if wanted.is_empty() {
                return Ok(());
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            if let Err(reason) = self.receive(left) {
                return Err(crate::Error::MissingConnections {
                    peers: wanted,
                    reason,
                });
            }
        }
    }

    /// Watch the node's events for `window` and fail if any peer in `peers`
    /// opens a connection to it meanwhile: the window in which a redial
    /// after an explicit disconnect would land. The window ending is the
    /// pass; connection events from other peers stay for a later wait.
    pub fn no_connection(
        &self,
        peers: RapidHashSet<String>,
        window: Duration,
    ) -> crate::Result<()> {
        let end = std::time::Instant::now() + window;
        loop {
            let log = self.log.load_clone();
            if let Some(peer) = log.connected.iter().find(|peer| peers.contains(*peer)) {
                return Err(crate::Error::Reconnected {
                    peer: peer.clone(),
                    window,
                });
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            match self.receive(left) {
                Ok(()) => {}
                Err(EventWaitError::Timeout(_)) => return Ok(()),
                Err(reason) => return Err(crate::Error::ReconnectWatch { peers, reason }),
            }
        }
    }

    /// Wait until every peer in `wanted` has lost its last connection to the
    /// node, consuming the disconnection events before it.
    pub fn disconnected(
        &self,
        mut wanted: RapidHashSet<String>,
        deadline: Duration,
    ) -> crate::Result<()> {
        let end = std::time::Instant::now() + deadline;
        loop {
            let mut log = self.log.load_clone();
            while let Some(peer) = log.disconnected.pop_front() {
                wanted.remove(&peer);
            }
            self.log.store(log);
            if wanted.is_empty() {
                return Ok(());
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            if let Err(reason) = self.receive(left) {
                return Err(crate::Error::MissingDisconnections {
                    peers: wanted,
                    reason,
                });
            }
        }
    }

    /// Wait until the node read a peer list from each of `peers` (peer IDs)
    /// and every discovery dial the list scheduled settled, consuming one
    /// such event per peer; events from other peers stay for a later wait.
    pub fn peers_learned(&self, mut peers: Vec<String>, deadline: Duration) -> crate::Result<()> {
        let end = std::time::Instant::now() + deadline;
        loop {
            let mut log = self.log.load_clone();
            peers.retain(|peer| {
                let Some(at) = log.peers_learned.iter().position(|from| from == peer) else {
                    return true;
                };
                log.peers_learned.remove(at);
                false
            });
            self.log.store(log);
            if peers.is_empty() {
                return Ok(());
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            if let Err(reason) = self.receive(left) {
                return Err(crate::Error::MissingPeerLists { peers, reason });
            }
        }
    }

    /// Wait until the initial replay to replicator `peer` finished,
    /// consuming that completion.
    pub fn replicator_completed(&self, peer: &str, deadline: Duration) -> crate::Result<()> {
        let end = std::time::Instant::now() + deadline;
        loop {
            let mut log = self.log.load_clone();
            if let Some(at) = log.replicators_completed.iter().position(|id| id == peer) {
                log.replicators_completed.remove(at);
                self.log.store(log);
                return Ok(());
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            self.receive(left)
                .map_err(|reason| crate::Error::IncompleteReplay {
                    peer: peer.to_owned(),
                    reason,
                })?;
        }
    }

    /// Wait until every (topic, peer) in `wanted` has an event of `kind`,
    /// consuming the topic events before it.
    pub fn topics(
        &self,
        wanted: RapidHashSet<(String, String)>,
        kind: &str,
        deadline: Duration,
    ) -> crate::Result<()> {
        self.topics_harness(wanted, kind, deadline)
            .map_err(crate::Error::operation)
    }

    pub(crate) fn topics_harness(
        &self,
        mut wanted: RapidHashSet<(String, String)>,
        kind: &str,
        deadline: Duration,
    ) -> Result<(), String> {
        let end = std::time::Instant::now() + deadline;
        loop {
            let mut log = self.log.load_clone();
            while let Some((topic, peer, event)) = log.topics.pop_front() {
                if event == kind {
                    wanted.remove(&(topic, peer));
                }
            }
            self.log.store(log);
            if wanted.is_empty() {
                return Ok(());
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            self.receive(left)
                .map_err(|reason| format!("missing {kind} events {wanted:?}: {reason}"))?;
        }
    }
}

/// The peer ID of an address: the end of a libp2p `/p2p/<ID>` address, or
/// the start of a pinc `<ID>@<ip:port>` one.
pub fn peer_id(address: &str) -> &str {
    let id = address.rsplit("/p2p/").next().unwrap_or(address);
    id.split('@').next().unwrap_or(id)
}

pub trait ReplicatorCompletedCallback<T>: FnOnce() -> crate::Result<T> {}

impl<CallbackImplementation, T> ReplicatorCompletedCallback<T> for CallbackImplementation where
    CallbackImplementation: FnOnce() -> crate::Result<T> + ?Sized
{
}

trait UpdateCallback: FnOnce(&mut EventLog) {}

impl<CallbackImplementation> UpdateCallback for CallbackImplementation where
    CallbackImplementation: FnOnce(&mut EventLog) + ?Sized
{
}
