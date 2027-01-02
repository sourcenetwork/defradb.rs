use crate::actions::shared::{IndexGate, KeyType, NodeClient, RefuseReplication, RefuseWrites};
use crate::client_type::ClientType;
use std::sync::Arc;
use std::time::Duration;

use crate::nodes::{NodeSpec, ProcessBinary, ProcessStart};
use crate::process::{config_names, flag_named, store_named};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Go's `indexBackfillBatchSize`. A watermark gate holds the build after its
/// first batch, so the corpus sizes its collections against this batch.
const GO_BACKFILL_BATCH_DOCS: usize = 100;

/// The host's genesis read access opt-in for one collection: the reader its
/// genesis grants is the node an immutable field names, or everyone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenesisReadAccessSpec {
    pub collection: String,
    /// The immutable field naming the reader; `None` opts the collection
    /// in as public.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addressed_by: Option<String>,
}

/// A Rust node's admission limits: its pending-DAG map, per-peer rate bucket
/// (tokens, and tokens refilled per second), and CAR-serve lane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionSpec {
    pub max_pending_dags: usize,
    pub rate_limit_burst: u32,
    pub rate_limit_rate: f64,
    /// CAR serves this node runs at once; `None` keeps the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_active_car_serves: Option<usize>,
    /// The byte budget for one peer's deferred gossip heads; `None` keeps
    /// the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferral_peer_bytes: Option<u64>,
    /// The most documents one doc sync request may cover; `None` keeps the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_doc_sync_request_doc_ids: Option<usize>,
}

/// A node's `embedding.provider`, `embedding.model` and `embedding.url`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeEmbedding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// How a Rust node paces the initial replay it sends a newly added
/// replicator: a per-peer bucket of `burst` documents refilled at `rate` per
/// second. Live pushes and what the node receives keep their own limits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayPacing {
    pub burst: u32,
    pub rate: f64,
}

/// The collection whose replicated merges a node's merge validator holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HoldMerges(pub String);

/// A Rust node's orphan block sweep schedule.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrphanSweepSpec {
    /// Milliseconds between sweeps.
    pub interval_millis: u64,
    /// Milliseconds a to-merge block is kept.
    pub ttl_millis: u64,
}

/// A node's local links: it joins the test's radio, on which
/// `LinkInRange` brings it near other such nodes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalLinksSpec {
    /// The most links open at once; `None` keeps the default of 4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_links: Option<usize>,
}

/// Starts a node. Without options it is a plain in-process node; every option below is one of the corpus's ways to start one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewNode {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "releaseVersion")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_identity_seed: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enable_signing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_type: Option<KeyType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buckets: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_millis: Option<u64>,
    /// Whether the direct Rust client acts as a trusted host for transaction IDs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub embedder_transactions: bool,
    /// A Rust node that re-runs a transaction that lost a race at most this
    /// many times, in place of its default retry budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_txn_retries: Option<u32>,
    /// The node's embedding defaults; boxed, so the action enum stays small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<Box<NodeEmbedding>>,
    /// A Rust node hosted by the test harness that runs its database work on
    /// this many worker threads. By default they share out the machine's
    /// cores, which leaves a test's node with one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<usize>,
    /// The sweep interval of a Rust node hosted by the test harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_index_sweep_ms: Option<u64>,
    /// The vector index rebuild and merge sweep interval of a Rust node
    /// hosted by the test harness; zero disables the sweep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_index_sweep_ms: Option<u64>,
    /// The orphan block sweep schedule of a Rust node hosted by the test harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphan_sweep: Option<OrphanSweepSpec>,
    /// A Rust node whose vector indexes may keep this many bytes in memory
    /// between searches, in place of the default budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_memory_budget: Option<u64>,
    /// A Rust node whose general join (`_join`) indexes at most this many
    /// target documents before refusing the query, in place of the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_max_join_rows: Option<usize>,
    /// A Rust node whose named fragment expansion paths may be at most this deep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_max_fragment_nesting: Option<usize>,
    /// A Rust node whose query timeout, the bound on preparing a request and
    /// on each attempt at running it, is this many seconds; 0 means no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_timeout_secs: Option<u64>,
    /// A Rust node with compiled queries turned on or off, in place of the
    /// default (on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled_queries: Option<bool>,
    /// A Rust node with the sharing of compiled queries with its peers turned
    /// on or off, in place of the default (on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled_query_sharing: Option<bool>,
    /// A Rust node whose compiled queries may fill this many bytes on disk,
    /// in place of the default limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled_query_cache_bytes: Option<u64>,
    /// A Rust node whose first compiled-query round waits at the test's gate until the job task
    /// begins stopping, so the round is still in flight when the node closes; every later round
    /// passes at once. `WaitCompiledQueryHeld` waits for a round to reach the gate, a `Close` is what
    /// lets it go, and `ExpectHeldCompiledQueryRan` checks it ran.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compiled_query_gate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database_dir: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kms: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enable_searchable_encryption: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_type: Option<NodeClient>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_gate: Option<IndexGate>,
    /// A Rust node whose explicit commits pass the test's commit gate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commit_gate: bool,
    /// A Rust node whose replicator adds and removals pass the test's
    /// replicator gate between their durable write and their live apply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replicator_gate: bool,
    /// A Rust node whose HTTP server bounds its answer on a commit to this
    /// many milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_timeout_ms: Option<u64>,
    /// A Rust node whose HTTP server refuses a backup import of more than
    /// this many bytes (`api.max_backup_size`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_backup_size: Option<u64>,
    /// A node in a process of its own, which `Kill` and `CrashCommit` end:
    /// a plain Rust node under rust-http and cli, Go's node under go-http.
    /// It keeps its data in `databaseDir`, which it needs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_process: bool,
    /// Kept so corpus scenarios that set it still parse. It changes nothing:
    /// every node gets Go's `NodeIdentity(i)` and runs identity-only unless
    /// it signs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub with_identity: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_document_acp_test: bool,
    /// A Rust node with the given admission limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<Box<AdmissionSpec>>,
    /// A Rust node that paces its initial replays as given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_pacing: Option<Box<ReplayPacing>>,
    /// A Rust node whose app read validator refuses every read of this
    /// collection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refuse_reads: Option<String>,
    /// A Rust node whose host opts one collection into genesis read access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genesis_read_access: Option<Box<GenesisReadAccessSpec>>,
    /// A Rust node that embeds with the test's model when an `@embedding`
    /// gives no URL, every vector moved by this much in each dimension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_shift: Option<u32>,
    /// The trusted endpoint for the node's embedding credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_endpoint: Option<String>,
    /// A test credential for the node's embedding endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_api_key: Option<String>,
    /// Install an in-process validator that accepts (`true`) or refuses (`false`)
    /// truncate requests. `None` leaves truncate without a validator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_truncate: Option<bool>,
    /// Expected truncate filter conditions, in callback order; `null` means no filter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expected_truncate_filters: Vec<Value>,
    /// A Rust node that takes its node identity from the process's signing
    /// registry, where the test registers it first as an FFI host does,
    /// rather than loading it from a key it is given.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub registered_identity: bool,
    /// A Rust node with no node identity at all, neither one of Go's
    /// `NodeIdentity(i)` nor a key of its own, so it neither signs nor
    /// authenticates as a node.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub without_node_identity: bool,
    /// A Rust node started from this `config.yaml` body, loaded through the
    /// CLI. Its `net` section configures the node's pinc endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub go_config: Option<String>,
    /// A Rust node started on a data directory that already holds the
    /// Badger datastore Go DefraDB keeps there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub go_datastore: bool,
    /// A Rust node naming the process's relaying hub (pinc's relay role) in
    /// place of its topic-only one, so it reaches the other nodes naming it
    /// by peer id alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relay_hub: bool,
    /// A Rust node naming these hub addresses (`StartCliHub` captures) in
    /// place of the process's shared hubs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinc_hubs: Vec<Text>,
    /// A Rust node whose pinc endpoint tracks at most this many topics at
    /// once (`PincConfig::max_topics`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinc_max_topics: Option<usize>,
    /// A Rust node with per-document broadcast topics enabled or disabled
    /// (`SyncTuning::publish_document_topics`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_document_topics: Option<bool>,
    /// The certificate this node trusts besides the system's roots for a
    /// `wss://` hub carrier, as the PEM path a `StartCliHub { ws_tls: true }`
    /// captured at `/ca`. Boxed to keep `Actions` within clippy's
    /// `large_enum_variant` bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinc_hub_ca: Option<Box<Text>>,
    /// A Rust node whose pinc peer id comes from this seed
    /// (`scenario::identity::peer_id`), so a hub can list it before it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_key_seed: Option<u8>,
    /// A Rust node that names no hub, so topic messages use its direct peer
    /// sessions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub without_hub: bool,
    /// A Rust node whose pinc endpoint binds where `defra-node` binds an
    /// embedder that names no bind, in place of the harness's loopback one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default_pinc_bind: bool,
    /// A node configured through the CLI's loader (`start_args`,
    /// `go_config`) that names no pinc port binds `defradb start`'s default
    /// port, 9171, on every start, as the CLI does. Without it the harness
    /// moves such a node to a port the OS picks: tests run side by side and
    /// 9171 holds one node, so at most one test may set this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cli_default_port: bool,
    /// `defradb start` flags (`--peers <addr>`, `--pinc-bind-addr ..`). A
    /// `process` node starts with them; any other node is a Rust node under
    /// every client, whose config the CLI's loader reads from them, over
    /// `go_config` when that is set, as `defradb start` with those flags would.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start_args: Vec<Text>,
    /// A Rust node on a directory of its own whose store opens its files
    /// through a fault env, so `ArmCommitFault` can make its next commits
    /// fail. A restart starts it again with the fault disarmed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commit_fault: bool,
    /// A Rust node whose embedder's write validator refuses the writes this
    /// describes. Access hooks need a transport, so it runs pinc even when
    /// it is not networked. Boxed to keep `Actions` within clippy's
    /// `large_enum_variant` bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_validator: Option<Box<RefuseWrites>>,
    /// `defradb start` in a process of its own, whatever the client; the
    /// test then runs over HTTP under the in-process client. The node runs
    /// from `start_args` and `go_config`, and the harness adds a default hub,
    /// store and pinc port only where neither names them. A restart starts
    /// it afresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessBinary>,
    /// A Rust node built without a purge handler.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_purge_handler: bool,
    /// Development mode, which a purge needs; unset, a Rust node's HTTP
    /// server has it and a process node's config decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub development: Option<bool>,
    /// A process node keeps its keyring on, so its peer key lives there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keyring: bool,
    /// A Rust node whose embedder's replication filter refuses the
    /// replicated documents this describes. Boxed to keep `Actions` within
    /// clippy's `large_enum_variant` bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replication_filter: Option<Box<RefuseReplication>>,
    /// A Rust node whose embedder's merge validator holds every replicated
    /// merge of this collection until `ReleaseMerges` (`WaitMergeHeld`
    /// waits for one). It runs pinc even when it is not networked.
    /// Boxed to keep `Actions` within clippy's `large_enum_variant` bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_merges: Option<Box<HoldMerges>>,
    /// A Rust node with local links on the test's radio, under the
    /// in-process client: local links are an embedder API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_links: Option<Box<LocalLinksSpec>>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for NewNode {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        self.common.plain(Self::name())?;
        if self.process.is_some() && self.genesis_read_access.is_some() {
            return Err(Failure::unsupported(
                "genesisReadAccess requires a Rust node hosted by the test harness",
            ));
        }
        if self.is_document_acp_test {
            return self.start_shared_vera(state);
        }
        let mut probe = self.clone();
        probe.common = Common::default();
        probe.expected_data = Value::Null;
        probe.expected_error = None;
        probe.network = false;
        probe.database_dir = None;
        probe.admission = None;
        probe.replay_pacing = None;
        probe.refuse_reads = None;
        probe.genesis_read_access = None;
        probe.embedding_shift = None;
        probe.embedding_endpoint = None;
        probe.embedding_api_key = None;
        probe.accept_truncate = None;
        probe.expected_truncate_filters.clear();
        probe.registered_identity = false;
        probe.without_node_identity = false;
        probe.go_config = None;
        probe.go_datastore = false;
        probe.pinc_hubs = Vec::new();
        probe.pinc_max_topics = None;
        probe.publish_document_topics = None;
        probe.pinc_hub_ca = None;
        probe.peer_key_seed = None;
        probe.relay_hub = false;
        probe.without_hub = false;
        probe.default_pinc_bind = false;
        probe.process = None;
        probe.no_purge_handler = false;
        probe.development = None;
        probe.keyring = false;
        probe.cli_default_port = false;
        probe.start_args = Vec::new();
        probe.commit_fault = false;
        probe.node_identity_seed = None;
        probe.enable_signing = false;
        probe.key_type = None;
        probe.with_identity = false;
        probe.client_type = None;
        probe.enable_searchable_encryption = false;
        // Rust nodes always run pubsub KMS, so this only says what Go's
        // harness sets up for them.
        probe.kms = false;
        (probe.ttl_millis, probe.tick_millis, probe.buckets) = (None, None, None);
        probe.embedder_transactions = false;
        probe.index_gate = None;
        probe.commit_gate = false;
        probe.replicator_gate = false;
        probe.commit_timeout_ms = None;
        probe.max_backup_size = None;
        probe.max_txn_retries = None;
        probe.embedding = None;
        probe.workers = None;
        probe.deferred_index_sweep_ms = None;
        probe.vector_index_sweep_ms = None;
        probe.orphan_sweep = None;
        probe.vector_memory_budget = None;
        probe.query_timeout_secs = None;
        probe.compiled_queries = None;
        probe.compiled_query_sharing = None;
        probe.compiled_query_cache_bytes = None;
        probe.compiled_query_gate = false;
        probe.query_max_join_rows = None;
        probe.query_max_fragment_nesting = None;
        probe.own_process = false;
        probe.write_validator = None;
        probe.replication_filter = None;
        probe.hold_merges = None;
        probe.local_links = None;
        if probe != Self::default() {
            let options = serde_json::to_string(&probe).unwrap_or_default();
            return Err(Failure::unsupported(format!("{} {options}", Self::name())));
        }
        self.check_client(state.client_type())?;
        // Go gives node `i` its `NodeIdentity(i)` whether or not it signs,
        // and counts every node it starts, one with its own seed included.
        // `withIdentity` asks for no more than that.
        let go_index = state.next_go_node_index();
        let node_identity = match self.without_node_identity(state.client_type())? {
            true => None,
            false => self.node_identity_seed.or(Some(go_index)),
        };
        let signing = (self.enable_signing || self.key_type.is_some())
            .then(|| self.key_type.unwrap_or_default());
        let txn_ttl = self.txn_ttl(state.client_type())?;
        let index_gate = self.index_gate(state.client_type())?;
        if (self.commit_gate || self.commit_timeout_ms.is_some() || self.max_backup_size.is_some())
            && !matches!(state.client_type(), ClientType::RustHttp | ClientType::Cli)
        {
            return Err(Failure::unsupported(format!(
                "{} arguments commitGate, commitTimeoutMs and maxBackupSize under {:?}: they \
                 need a Rust node's HTTP server in this process",
                Self::name(),
                state.client_type()
            )));
        }
        if self.embedding.is_some() && state.client_type() == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument embedding under {:?}: Go has no node embedding defaults",
                Self::name(),
                state.client_type()
            )));
        }
        if self.embedding.is_some() && self.process.is_some() {
            return Err(Failure::unsupported(
                "embedding requires a Rust node hosted by the test harness",
            ));
        }
        self.check_own_process(state.client_type())?;
        self.check_process()?;
        self.check_refuse_reads(state.client_type())?;
        let client = state.client_type();
        if self.accept_truncate.is_some() && client != ClientType::InProcess {
            return Err(Failure::unsupported(format!(
                "{} argument acceptTruncate under {client:?}",
                Self::name()
            )));
        }
        let embedding_url = self.embedding_url(client)?;
        let max_txn_retries = self.max_txn_retries(state.client_type())?;
        if self.workers.is_some() && (self.own_process || state.client_type() == ClientType::GoHttp)
        {
            return Err(Failure::unsupported(
                "workers requires a Rust node hosted by the test harness",
            ));
        }
        if self.deferred_index_sweep_ms.is_some()
            && (self.own_process || state.client_type() == ClientType::GoHttp)
        {
            return Err(Failure::unsupported(
                "deferredIndexSweepMs requires a Rust node hosted by the test harness",
            ));
        }
        if self.vector_index_sweep_ms.is_some()
            && (self.own_process || state.client_type() == ClientType::GoHttp)
        {
            return Err(Failure::unsupported(
                "vectorIndexSweepMs requires a Rust node hosted by the test harness",
            ));
        }
        if self.orphan_sweep.is_some()
            && (self.own_process || state.client_type() == ClientType::GoHttp)
        {
            return Err(Failure::unsupported(
                "orphanSweep requires a Rust node hosted by the test harness",
            ));
        }
        if (self.pinc_max_topics.is_some() || self.publish_document_topics.is_some())
            && (self.own_process || state.client_type() == ClientType::GoHttp)
        {
            return Err(Failure::unsupported(
                "pincMaxTopics and publishDocumentTopics require a Rust node hosted by the test harness",
            ));
        }
        let vector_memory_budget = self.vector_memory_budget(state.client_type())?;
        if self.query_timeout_secs.is_some() && state.client_type() == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument queryTimeoutSecs under GoHttp",
                Self::name()
            )));
        }
        if (self.compiled_queries.is_some()
            || self.compiled_query_sharing.is_some()
            || self.compiled_query_cache_bytes.is_some())
            && state.client_type() == ClientType::GoHttp
        {
            return Err(Failure::unsupported(format!(
                "{} arguments compiledQueries, compiledQuerySharing and compiledQueryCacheBytes under GoHttp",
                Self::name()
            )));
        }
        let registered_identity = self.registered_identity(state.client_type())?;
        let fault = self.commit_fault(state.client_type())?;
        let dir = match (self.database_dir.is_some() || self.go_datastore, &fault) {
            (false, None) => None,
            _ => Some(Arc::new(tempfile::tempdir().map_err(|e| {
                Failure::operation(format!("could not make the node's directory: {e}"))
            })?)),
        };
        if let (true, Some(dir)) = (self.go_datastore, &dir) {
            std::fs::write(dir.path().join("MANIFEST"), GO_BADGER_MANIFEST).map_err(|e| {
                Failure::operation(format!("could not write the Go datastore's MANIFEST: {e}"))
            })?;
        }
        let loaded_args: Vec<&str> = match self.loads_start_args() {
            true => self.start_args.iter().map(Text::as_str).collect(),
            false => Vec::new(),
        };
        let cli_config = self.go_config.is_some() || !loaded_args.is_empty();
        // A node the CLI's loader configures is a Rust node under go-http,
        // and its flags may name a Go node's libp2p address, which the loader
        // refuses: check the mix before loading them.
        if cli_config && self.process.is_none() {
            let rust = NodeSpec {
                network: true,
                go_config: true,
                ..Default::default()
            };
            state.check_p2p_peers(self.common.node(), &rust)?;
        }
        // What the CLI's loader makes of the flags and config the scenario
        // wrote. A process node's `defradb start` reads them itself: the
        // harness reads them only to say what it adds, and the binary's own
        // check decides what it refuses.
        let loaded = self.process_loaded(&loaded_args);
        let process_start = match self.process {
            Some(binary) => self.process_start(binary, loaded.as_ref().ok()),
            None => ProcessStart::default(),
        };
        let start = match loaded {
            Ok(start) => start,
            // An embedded node takes the loader's refusal as its failure; a
            // process node runs as the scenario wrote it, so the binary's own
            // check answers.
            Err(_) if self.process.is_some() => self.plain_start(),
            Err(failure) => return Err(failure),
        };
        let local_links = self.local_links(state)?;
        let (embedding_provider, embedding_model, configured_embedding_url) =
            self.embedding_defaults(&start);
        let embedding_url = embedding_url.or(configured_embedding_url);
        let store = start.store;
        let data = self.expected_data.get("configWarnings").map(|_| {
            json!({
                "configWarnings": start.ignored_keys.clone(),
            })
        });
        let mut spec = NodeSpec {
            local_links,
            network: self.spec_network(&start),
            store_tuning: store.0,
            store_profile: store.1,
            compact_idle_after: start.compact_idle_after,
            compact_on_close_budget: start.compact_on_close_budget,
            dir,
            pinc_bind: start.pinc_bind,
            pinc_public_addrs: start.pinc_public_addrs,
            pinc_allowed_peers: start.pinc_allowed_peers,
            cli_default_port: self.cli_default_port,
            go_config: cli_config,
            bootstrap_peers: start.bootstrap_peers,
            max_merge_depth: start.max_merge_depth,
            development: self.development.or(start.development),
            node_acp_owner: start.node_acp_owner,
            relay_hub: self.relay_hub,
            pinc_hubs: self
                .pinc_hubs
                .iter()
                .map(|hub| hub.as_str().to_owned())
                .collect(),
            pinc_max_topics: self.pinc_max_topics,
            publish_document_topics: self.publish_document_topics,
            pinc_hub_ca: self.pinc_hub_ca.as_ref().map(|ca| ca.as_str().into()),
            peer_key: self.peer_key_seed.map(|seed| {
                let seed = seed.into();
                (
                    crate::scenario::identity::peer_key_seed(seed),
                    crate::scenario::identity::peer_ml_dsa_seed(seed),
                )
            }),
            without_hub: self.without_hub,
            go_datastore: self.go_datastore,
            admission: self.admission.as_deref().cloned(),
            replay_pacing: self.replay_pacing.as_deref().cloned(),
            refused_reads: self.refuse_reads.clone(),
            genesis_read_access: self.genesis_read_access.as_deref().cloned(),
            embedding_api_key: self.embedding_api_key.clone(),
            accept_truncate: self.accept_truncate,
            expected_truncate_filters: self.expected_truncate_filters.clone(),
            node_identity,
            registered_identity,
            go_index: Some(go_index),
            signing,
            txn_ttl,
            embedder_transactions: self.embedder_transactions,
            se_key: self.searchable_encryption_key()?,
            index_gate,
            backfill_batch_docs: (self.index_gate == Some(IndexGate::Watermark))
                .then_some(GO_BACKFILL_BATCH_DOCS),
            commit_gate: self
                .commit_gate
                .then(crate::commit_gate::TestCommitGate::default)
                .map(Arc::new),
            commit_timeout: self.commit_timeout_ms.map(Duration::from_millis),
            replicator_gate: self
                .replicator_gate
                .then(crate::replicator_gate::TestReplicatorGate::default)
                .map(Arc::new),
            max_backup_size: self.max_backup_size,
            max_txn_retries,
            embedding_provider,
            embedding_model,
            embedding_url,
            workers: self.workers,
            deferred_index_sweep: self.deferred_index_sweep_ms.map(Duration::from_millis),
            vector_index_sweep: self.vector_index_sweep_ms.map(Duration::from_millis),
            orphan_sweep: self
                .orphan_sweep
                .map(|sweep| db::block::orphan_gc::OrphanSweepConfig {
                    enabled: true,
                    interval: Duration::from_millis(sweep.interval_millis),
                    ttl: Duration::from_millis(sweep.ttl_millis),
                }),
            vector_memory_budget,
            query_timeout: self.query_timeout_secs.map(Duration::from_secs),
            compiled_queries: self.compiled_queries,
            compiled_query_sharing: self.compiled_query_sharing,
            compiled_query_cache_bytes: self.compiled_query_cache_bytes,
            compiled_query_gate: self
                .compiled_query_gate
                .then(crate::compiled_query_gate::TestCompiledQueryGate::default)
                .map(std::sync::Arc::new),
            max_join_rows: self.query_max_join_rows,
            max_fragment_nesting: self.query_max_fragment_nesting,
            vera: Self::shared_vera(state)?,
            own_process: self.own_process,
            fault,
            write_validator: self.write_validator.clone().map(|validator| {
                Arc::new(*validator) as Arc<dyn query::access_hooks::WriteValidator>
            }),
            process: self.process,
            process_start,
            no_purge_handler: self.no_purge_handler,
            keyring: self.keyring,
            start_args: match self.process {
                Some(_) => self
                    .start_args
                    .iter()
                    .map(|arg| arg.as_str().to_owned())
                    .collect(),
                None => Vec::new(),
            },
            replication_filter: self.replication_filter.clone().map(|filter| {
                Arc::new(*filter) as Arc<dyn db::replication_filter::ReplicationFilter>
            }),
            merge_hold: self
                .hold_merges
                .clone()
                .map(|collection| Arc::new(crate::merge_hold::MergeHold::new(collection.0))),
            ..Default::default()
        };
        spec.backups = Self::backup_directory(state.client_type(), &spec)?;
        Self::check_own_process_node(state.client_type(), &spec)?;
        state.check_p2p_peers(self.common.node(), &spec)?;
        state.try_start_node(self.common.node(), spec)?;
        Ok(data.unwrap_or_else(|| json!({})))
    }
}

/// The `MANIFEST` Go DefraDB's Badger store holds once a new rootdir has
/// started: Badger's magic text `Bdgr`, its format version 8, and the first
/// change set.
const GO_BADGER_MANIFEST: [u8; 32] = [
    0x42, 0x64, 0x67, 0x72, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x08, 0xb1, 0xdb, 0xb0, 0x99, 0x0a, 0x06, 0x08, 0x01, 0x20, 0x01, 0x30, 0x01,
];

/// What `defradb start` would run a node with, as far as the harness's node
/// takes it from the CLI's config.
struct CliStart {
    /// Whether the node runs P2P.
    network: bool,
    /// Where its pinc endpoint binds.
    pinc_bind: Option<std::net::SocketAddr>,
    /// The addresses it lists first.
    pinc_public_addrs: Vec<std::net::SocketAddr>,
    /// The peers it dials at start.
    bootstrap_peers: Vec<String>,
    /// The peers it admits.
    pinc_allowed_peers: Vec<String>,
    /// Warnings about ignored or migrated config keys.
    ignored_keys: Vec<String>,
    /// The node-level embedding defaults the CLI loaded.
    embedding_provider: Option<String>,
    embedding_model: Option<String>,
    embedding_url: Option<String>,
    /// How many blocks it merges in one go; `None` keeps the harness's default.
    max_merge_depth: Option<usize>,
    /// `--development`; `None` keeps the harness's default.
    development: Option<bool>,
    /// `--node-acp-owner`: node ACP on at start, owned by this DID.
    node_acp_owner: Option<String>,
    /// The store sizing the node opens with: its tuning and its profile.
    store: CliStore,
    /// The store's idle compaction period, when the CLI or config names one.
    compact_idle_after: Option<Duration>,
    /// The store's close compaction budget, when the CLI or config names one.
    compact_on_close_budget: Option<Duration>,
    /// Whether the flags or the config name pinc hubs.
    pinc_hubs_named: bool,
    /// Whether the flags or the config set P2P: `network` otherwise only
    /// holds the loader's default, which says nothing about the node.
    p2p_named: bool,
    /// The level the node logs at (`log.level`, `--log-level`), as a
    /// tracing filter directive.
    log_level: &'static str,
}

/// Whether the harness's own build of the CLI cannot parse `start_args`: a
/// flag or value only a feature build of `defradb` has
/// (`--vera-deployment-id`, `--document-acp-type vera-embedded`), or flags
/// `defradb start` refuses itself.
fn harness_cannot_parse(start_args: &[&str]) -> bool {
    use clap::Parser;
    let args = ["defradb", "start"].iter().chain(start_args).copied();
    cli::cli::Cli::try_parse_from(args).is_err()
}

/// The store sizing a CLI-configured node opens with: its tuning, and its
/// profile.
type CliStore = (storage::StoreTuning, storage::StoreProfile);

/// Loads a Go-written `config.yaml` (when given) and `defradb start` flags
/// (when given) through the CLI's loader, as `defradb --rootdir <dir> start
/// <flags>` does, and answers whether the node runs P2P, where `defradb
/// start` binds its pinc endpoint for it, the public addresses it lists
/// first, the peers (`net.peers`, `--peers`) it dials once started, whether
/// it runs in development mode, who owns its node ACP, the peers it admits
/// and the config warnings. Go's listen addresses are libp2p's, which a pinc
/// node has no use for, so the bind is the CLI's own: loopback unless
/// `net.pinc_bind_addr` names another.
/// A node that names no port binds one the OS picks rather than `defradb
/// start`'s 9171 unless `keep_default_port`: tests run side by side and 9171
/// holds one node. A port the flags or config name, 9171 included, is kept.
fn cli_config_start(
    body: Option<&str>,
    start_args: &[&str],
    keep_default_port: bool,
) -> Result<CliStart, Failure> {
    use clap::Parser;
    let root = tempfile::tempdir()
        .map_err(|e| Failure::operation(format!("could not make the node's rootdir: {e}")))?;
    if let Some(body) = body {
        std::fs::write(root.path().join("config.yaml"), body)
            .map_err(|e| Failure::operation(format!("could not write config.yaml: {e}")))?;
    }
    let rootdir = root.path().to_string_lossy().into_owned();
    // A config alone is read as any command reads it; flags as `start`'s.
    let command: &[&str] = match start_args.is_empty() {
        true => &["version"],
        false => &["start"],
    };
    let prefix = ["defradb", "--rootdir", rootdir.as_str()];
    let args = prefix.iter().chain(command).chain(start_args).copied();
    let args = cli::cli::Cli::try_parse_from(args)
        .map_err(|e| Failure::operation(format!("could not parse the CLI arguments: {e}")))?;
    let mut config = cli::config::Config::load(&args)
        .map_err(|e| Failure::operation(format!("could not load config.yaml: {e}")))?;
    // `defradb start` applies its own flags over the loaded config and checks it.
    if let cli::cli::Command::Start(start) = &args.command {
        start
            .apply_to_config(&mut config)
            .and_then(|()| config.validate())
            .and_then(|()| config.datastore.store_options().map(|_| ()))
            .map_err(|e| Failure::operation(format!("invalid start flags: {e}")))?;
    }
    let mut bind = config.net.pinc_bind();
    if config.net.pinc_bind_port.is_none() && !keep_default_port {
        bind.set_port(0);
    }
    // The config names P2P when it writes the key, even as its default, in
    // Rust's spelling or Go's (`cli::config::go_layout`).
    let p2p_named = ["p2p_disabled", "p2pdisabled"]
        .iter()
        .any(|key| config_names(body, "net", key))
        || matches!(&args.command, cli::cli::Command::Start(start) if start.no_p2p.is_some());
    Ok(CliStart {
        p2p_named,
        network: !config.net.p2p_disabled,
        pinc_bind: Some(bind),
        pinc_public_addrs: config.net.pinc_public_addrs.clone(),
        bootstrap_peers: config.net.peers.clone(),
        pinc_allowed_peers: config.net.pinc_allowed_peers,
        ignored_keys: config.ignored_keys,
        embedding_provider: (!config.embedding.provider.is_empty())
            .then(|| config.embedding.provider.clone()),
        embedding_model: (!config.embedding.model.is_empty())
            .then(|| config.embedding.model.clone()),
        embedding_url: (!config.embedding.url.is_empty()).then(|| config.embedding.url.clone()),
        max_merge_depth: Some(config.datastore.max_merge_depth),
        development: Some(config.development),
        node_acp_owner: config.acp.node_owner.clone(),
        store: (
            config.datastore.store_tuning(),
            config.datastore.store_profile.into(),
        ),
        compact_idle_after: Some(Duration::from_secs(config.datastore.compact_idle_secs)),
        compact_on_close_budget: Some(Duration::from_secs(config.datastore.compact_on_close_secs)),
        pinc_hubs_named: !config.net.pinc_hubs.is_empty(),
        log_level: match config.log.level {
            cli::config::LogLevel::Debug => "debug",
            cli::config::LogLevel::Info => "info",
            _ => "error",
        },
    })
}

impl NewNode {
    /// The node's place on the test's radio, made on the first node that
    /// asks, with the links `localLinks` describes.
    fn local_links(&self, state: &mut State) -> Result<Option<crate::nodes::NodeLinks>, Failure> {
        let Some(spec) = &self.local_links else {
            return Ok(None);
        };
        if state.client_type() != ClientType::InProcess {
            return Err(Failure::unsupported(format!(
                "{} argument localLinks under {:?}: local links are an embedder API",
                Self::name(),
                state.client_type()
            )));
        }
        let radio = state
            .radio
            .get_or_insert_with(defra_node::defra_pinc::MemoryRadio::new);
        let (side, mut config) = radio
            .join()
            .ok_or_else(|| Failure::operation("the test's radio holds no more nodes".to_owned()))?;
        if let Some(max) = spec.max_links {
            config.max_links = max;
        }
        Ok(Some(crate::nodes::NodeLinks { side, config }))
    }

    /// The node-level embedding defaults: what the scenario names, else what
    /// the CLI's loader read from its config and flags.
    fn embedding_defaults(
        &self,
        start: &CliStart,
    ) -> (Option<String>, Option<String>, Option<String>) {
        let embedding = self.embedding.as_deref();
        (
            embedding
                .and_then(|embedding| embedding.provider.clone())
                .or_else(|| start.embedding_provider.clone()),
            embedding
                .and_then(|embedding| embedding.model.clone())
                .or_else(|| start.embedding_model.clone()),
            embedding
                .and_then(|embedding| embedding.url.clone())
                .or_else(|| start.embedding_url.clone()),
        )
    }

    /// Starts the Vera node the test's later nodes share for document ACP,
    /// as Go's `setupRemoteDAC` starts its Vera service. It is no DefraDB
    /// node, so it takes no node index and no other option.
    fn start_shared_vera(&self, state: &mut State) -> Result<Value, Failure> {
        let alone = Self {
            is_document_acp_test: true,
            common: self.common.clone(),
            ..Self::default()
        };
        let mut probe = self.clone();
        probe.expected_data = Value::Null;
        probe.expected_error = None;
        if probe != alone {
            let options = serde_json::to_string(self).unwrap_or_default();
            return Err(Failure::unsupported(format!("{} {options}", Self::name())));
        }
        if state.client_type() == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument isDocumentAcpTest under GoHttp: Go's remote document ACP is a \
                 SourceHub chain, which the harness does not run, and Go speaks no vera.rs",
                Self::name()
            )));
        }
        if state.vera.is_some() {
            return Err(Failure::operation(format!(
                "{} argument isDocumentAcpTest: the test already started its Vera node",
                Self::name()
            )));
        }
        let vera = crate::shared_vera::SharedVera::start(&crate::client_type::network_edge())?;
        state.vera = Some(Arc::new(vera));
        state.vera_name.clone_from(&self.common.node);
        Ok(json!({}))
    }

    /// The test's shared Vera node, with a directory of the node's own for
    /// its Vera worker, when the test started one.
    fn shared_vera(state: &State) -> Result<Option<crate::shared_vera::NodeVera>, Failure> {
        let Some(vera) = &state.vera else {
            return Ok(None);
        };
        let home = tempfile::tempdir().map_err(|e| {
            Failure::operation(format!("could not make the Vera worker's directory: {e}"))
        })?;
        Ok(Some((vera.clone(), Arc::new(home))))
    }

    /// The fault env `commitFault` asks for. It is an env in the node's
    /// process, so a Go node cannot take one.
    fn commit_fault(
        &self,
        client: ClientType,
    ) -> Result<Option<Arc<storage::testing::FaultEnv>>, Failure> {
        if !self.commit_fault {
            return Ok(None);
        }
        if client == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument commitFault under {client:?}: the fault is an env in the node's process",
                Self::name()
            )));
        }
        Ok(Some(Arc::default()))
    }

    /// A key of the node's own when the scenario turns searchable encryption
    /// on, as Go's harness generates one per node.
    fn searchable_encryption_key(&self) -> crate::Result<Option<[u8; 32]>> {
        if !self.enable_searchable_encryption {
            return Ok(None);
        }
        let key = crypto::generate_aes256()
            .map_err(|e| Failure::operation(format!("searchable encryption key: {e}")))?;
        key.try_into()
            .map(Some)
            .map_err(|_| Failure::operation("an AES-256 key is 32 bytes".into()))
    }

    /// The gate the node's index backfills pass, Go's `db.IndexBuildGate`. It
    /// is a hook in the node's process, so a Go node cannot take one.
    fn index_gate(
        &self,
        client: ClientType,
    ) -> crate::Result<Option<Arc<crate::index_gate::TestIndexGate>>> {
        let Some(kind) = self.index_gate else {
            return Ok(None);
        };
        if client == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument indexGate under {client:?}: the gate is a hook in the node's process",
                Self::name()
            )));
        }
        Ok(Some(Arc::new(crate::index_gate::TestIndexGate::new(kind))))
    }

    /// The validator is a hook in the node's process, so only the in-process
    /// client can install it.
    fn check_refuse_reads(&self, client: ClientType) -> Result<(), Failure> {
        match (&self.refuse_reads, client) {
            (Some(_), client) if client != ClientType::InProcess => Err(Failure::unsupported(
                format!("{} argument refuseReads under {client:?}", Self::name()),
            )),
            _ => Ok(()),
        }
    }

    /// The model URL the node embeds with when an `@embedding` gives none.
    /// Go has no chunk vectors to compare.
    fn embedding_url(&self, client: ClientType) -> Result<Option<String>, Failure> {
        if let Some(url) = &self.embedding_endpoint {
            return Ok(Some(url.clone()));
        }
        match (self.embedding_shift, client) {
            (None, _) => Ok(None),
            (Some(_), ClientType::GoHttp) => Err(Failure::unsupported(format!(
                "{} argument embeddingShift under {client:?}",
                Self::name()
            ))),
            (Some(shift), _) => Ok(Some(crate::actions::shifted_model_url(shift))),
        }
    }

    /// Whether the node takes its identity from the signing registry. The
    /// registry is the node's process's, so a Go node cannot.
    fn registered_identity(&self, client: ClientType) -> Result<bool, Failure> {
        if self.registered_identity && client == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument registeredIdentity under {client:?}: the signing registry is the \
                 node's process's",
                Self::name()
            )));
        }
        Ok(self.registered_identity)
    }

    /// Whether the node starts with no node identity. Go's harness gives
    /// every node one, and an identity is what signing and a registered
    /// identity are made from, so it takes neither.
    fn without_node_identity(&self, client: ClientType) -> Result<bool, Failure> {
        if !self.without_node_identity {
            return Ok(false);
        }
        if client == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument withoutNodeIdentity under {client:?}: Go's harness gives every node \
                 an identity",
                Self::name()
            )));
        }
        if self.node_identity_seed.is_some()
            || self.enable_signing
            || self.key_type.is_some()
            || self.registered_identity
        {
            return Err(Failure::operation(format!(
                "{} argument withoutNodeIdentity with nodeIdentitySeed, enableSigning, keyType \
                 or registeredIdentity: each needs a node identity",
                Self::name()
            )));
        }
        Ok(true)
    }

    /// Whether the harness reads this node's `startArgs` through the CLI's
    /// loader. A Go process reads its own flags, so loading them here would
    /// give its spec a pinc bind and a config, and `needs_rust_node` would
    /// then take it for a Rust node under go-http. A Rust process and a node
    /// without one do run the loader.
    fn loads_start_args(&self) -> bool {
        self.process != Some(ProcessBinary::Go)
    }

    /// The settings the harness's loader reads for a process node, which say
    /// where it binds and what its `defradb start` is refused with.
    fn process_loaded(&self, args: &[&str]) -> Result<CliStart, Failure> {
        match self.go_config.is_some() || !args.is_empty() {
            // Flags the harness's own CLI cannot parse say nothing it could
            // add to: the binary reads them, and its own check answers.
            // The config is still read, so the hub and port it names are kept.
            // Read without the flags, it may fail where the flags would have
            // fixed it, so a failure here is no refusal: only the binary,
            // given every flag, can refuse it.
            true if self.process.is_some() && harness_cannot_parse(args) => {
                Ok(match self.go_config.as_deref() {
                    Some(body) => cli_config_start(Some(body), &[], self.cli_default_port)
                        .unwrap_or_else(|_| CliStart {
                            pinc_hubs_named: config_names(Some(body), "net", "pinc_hubs"),
                            ..self.plain_start()
                        }),
                    None => self.plain_start(),
                })
            }
            true => cli_config_start(self.go_config.as_deref(), args, self.cli_default_port),
            false => Ok(self.plain_start()),
        }
    }

    /// The start a node the CLI's loader does not configure takes: its own
    /// `network` and `defaultPincBind`, and nothing read from a config.
    fn plain_start(&self) -> CliStart {
        CliStart {
            network: self.network,
            pinc_bind: self
                .default_pinc_bind
                .then(|| defra_node::PincConfig::default().bind),
            pinc_public_addrs: Vec::new(),
            bootstrap_peers: Vec::new(),
            pinc_allowed_peers: Vec::new(),
            ignored_keys: Vec::new(),
            embedding_provider: None,
            embedding_model: None,
            embedding_url: None,
            development: None,
            node_acp_owner: None,
            max_merge_depth: None,
            store: Default::default(),
            compact_idle_after: None,
            compact_on_close_budget: None,
            pinc_hubs_named: false,
            p2p_named: false,
            log_level: "info",
        }
    }

    /// Whether the node runs P2P. An embedded node takes the loader's value,
    /// which is the whole point of loading it. A process node's own
    /// `defradb start` reads that value as only a default: it says nothing
    /// unless the flags or the config name P2P, so the scenario's own value
    /// stands in that case.
    fn spec_network(&self, start: &CliStart) -> bool {
        match self.process {
            None => start.network,
            Some(_) => match start.p2p_named {
                true => start.network,
                false => self.network,
            },
        }
    }

    /// What the harness adds to a Rust process node's `defradb start`: a hub,
    /// a port the OS picks and a store only where neither the flags nor the
    /// config name them, and the level the node logs at. `loaded` is `None`
    /// for a config the loader refused, which runs as written with nothing
    /// added, so the binary's own check answers.
    fn process_start(&self, binary: ProcessBinary, loaded: Option<&CliStart>) -> ProcessStart {
        let start_args: Vec<String> = self
            .start_args
            .iter()
            .map(|arg| arg.as_str().to_owned())
            .collect();
        // `defradb start` reads `config.yaml` from its rootdir, whichever
        // binary it is, so a Go process gets the scenario's config too.
        let config = self.go_config.clone();
        // A node that keeps its data in a directory runs on the store it
        // holds; one that names neither that nor a store runs in memory.
        // Go's node keeps a persistent store under the name it uses.
        let store = match (binary, self.database_dir.is_some()) {
            (ProcessBinary::Go, true) => "badger",
            (_, true) => "regolith",
            (_, false) => "memory",
        };
        // `store_named` reads the config body too: a refused one is still
        // what the binary reads, so it still names its store.
        let default_store =
            (!store_named(config.as_deref(), &start_args)).then(|| store.to_owned());
        // A config the loader refused goes to the binary as written, with
        // no hub or port of the harness's, so its own check answers.
        let Some(start) = loaded else {
            return ProcessStart {
                binary,
                config,
                default_store,
                config_refused: true,
                ..Default::default()
            };
        };
        ProcessStart {
            binary,
            config,
            default_store,
            // `nodes.rs` names the harness's hub only for Rust, so a Go
            // process must not be told it may take one.
            default_hub: binary == ProcessBinary::Rust
                && !self.without_hub
                && !start.pinc_hubs_named
                && !flag_named(&start_args, "--pinc-hubs"),
            // `defradb start` binds 9171, which holds one node, so a
            // networked node the test does not keep on 9171 binds a port the
            // OS picks. `cli_config_start` leaves port 0 where no port is
            // named and the test does not keep 9171, and where the flags name
            // port 0; a node that reads no config names no port at all.
            any_port: start
                .pinc_bind
                .map_or(self.network && !self.cli_default_port, |bind| {
                    bind.port() == 0
                })
                && !flag_named(&start_args, "--pinc-bind-port")
                && !config_names(self.go_config.as_deref(), "net", "pinc_bind_port"),
            no_p2p: !self.spec_network(start) && !flag_named(&start_args, "--no-p2p"),
            log_level: start.log_level,
            config_refused: false,
        }
    }

    /// A `process` node is configured by its flags and config alone: every
    /// other option names a setting its `defradb start` never gets, so it is
    /// refused by name. Go's node takes a few options of its own on top.
    fn check_process(&self) -> Result<(), Failure> {
        let Some(binary) = self.process else {
            return Ok(());
        };
        // Go's keyring takes only these two, so the harness cannot hand a Go
        // node any other key type.
        if binary == ProcessBinary::Go
            && !matches!(
                self.key_type,
                None | Some(KeyType::Secp256k1 | KeyType::Ed25519)
            )
        {
            return Err(Failure::unsupported(format!(
                "{} argument keyType {:?} with process Go: a Go node signs with secp256k1 \
                 or Ed25519",
                Self::name(),
                self.key_type
            )));
        }
        let launched = NewNode {
            process: Some(binary),
            start_args: self.start_args.clone(),
            go_config: self.go_config.clone(),
            // `nodes.rs` names the harness's hub only for Rust, so a Go
            // process never gets one: it must not accept the option either.
            relay_hub: binary == ProcessBinary::Rust && self.relay_hub,
            cli_default_port: self.cli_default_port,
            network: self.network,
            database_dir: self.database_dir.clone(),
            development: self.development,
            keyring: self.keyring,
            // A Rust node signs as the binary does unless its flags say
            // otherwise; Go's node takes its signing, key type and
            // searchable-encryption key from the harness.
            enable_signing: self.enable_signing,
            key_type: self.key_type.filter(|_| binary == ProcessBinary::Go),
            enable_searchable_encryption: binary == ProcessBinary::Go
                && self.enable_searchable_encryption,
            expected_data: self.expected_data.clone(),
            expected_error: self.expected_error.clone(),
            common: self.common.clone(),
            ..Default::default()
        };
        let (Ok(Value::Object(set)), Ok(Value::Object(used))) =
            (serde_json::to_value(self), serde_json::to_value(&launched))
        else {
            return Err(Failure::operation(format!(
                "{} does not serialize",
                Self::name()
            )));
        };
        let ignored: Vec<&str> = set
            .iter()
            .filter(|(key, value)| used.get(*key) != Some(*value))
            .map(|(key, _)| key.as_str())
            .collect();
        match ignored.is_empty() {
            true => Ok(()),
            false => Err(Failure::unsupported(format!(
                "{} argument process with {}: defradb start takes its settings from \
                 startArgs and goConfig alone",
                Self::name(),
                ignored.join(", ")
            ))),
        }
    }

    /// A node in its own process is a Go node or a plain Rust node reached
    /// by URL, and keeps its data in a directory.
    fn check_own_process(&self, client: ClientType) -> Result<(), Failure> {
        if !self.own_process {
            return Ok(());
        }
        if client == ClientType::InProcess {
            return Err(Failure::unsupported(format!(
                "{} argument ownProcess under {client:?}: the in-process client calls a node in \
                 this process",
                Self::name()
            )));
        }
        let plain = NewNode {
            own_process: true,
            database_dir: self.database_dir.clone(),
            common: self.common.clone(),
            expected_data: self.expected_data.clone(),
            expected_error: self.expected_error.clone(),
            ..Default::default()
        };
        if client != ClientType::GoHttp && *self != plain {
            return Err(Failure::unsupported(format!(
                "{} argument ownProcess with other options under {client:?}: a Rust node in its \
                 own process starts with none",
                Self::name()
            )));
        }
        if self.database_dir.is_none() {
            return Err(Failure::operation(format!(
                "{} argument ownProcess without databaseDir: the node keeps its data across a \
                 kill in a directory",
                Self::name()
            )));
        }
        Ok(())
    }

    /// Under go-http a node with a Rust node's options is a Rust node in this
    /// process ([`NodeSpec::needs_rust_node`]), which a test cannot kill, so
    /// it cannot also ask for a process of its own.
    /// A backup directory of the harness's for a node it keeps on disk and
    /// builds in this process; none for a node in a process of its own, which
    /// backs up where its own config says.
    fn backup_directory(
        client: ClientType,
        spec: &NodeSpec,
    ) -> Result<Option<Arc<tempfile::TempDir>>, Failure> {
        if spec.dir.is_none() || !spec.built_here(client) {
            return Ok(None);
        }
        let backups = tempfile::tempdir().map_err(|e| {
            Failure::operation(format!("could not make the node's backup directory: {e}"))
        })?;
        Ok(Some(Arc::new(backups)))
    }

    fn check_own_process_node(client: ClientType, spec: &NodeSpec) -> Result<(), Failure> {
        if spec.own_process && client == ClientType::GoHttp && spec.needs_rust_node() {
            return Err(Failure::unsupported(format!(
                "{} argument ownProcess with a Rust node's options under {client:?}: the node \
                 runs as a Rust node in this process",
                Self::name()
            )));
        }
        Ok(())
    }

    /// How many times the node re-runs a transaction that lost a race. Go's
    /// harness has no such option, so a Go node cannot take it.
    fn max_txn_retries(&self, client: ClientType) -> Result<Option<u32>, Failure> {
        if self.max_txn_retries.is_some() && client == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument maxTxnRetries under {client:?}",
                Self::name()
            )));
        }
        Ok(self.max_txn_retries)
    }

    /// The bytes the node's vector indexes may keep in memory between
    /// searches. Go has no such setting, so a Go node cannot take it.
    fn vector_memory_budget(&self, client: ClientType) -> Result<Option<u64>, Failure> {
        if self.vector_memory_budget.is_some() && client == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument vectorMemoryBudget under {client:?}",
                Self::name()
            )));
        }
        Ok(self.vector_memory_budget)
    }

    /// How long an idle explicit transaction lives and how often the node
    /// sweeps for idle ones, Go's `TxnTTL` and `TxnTTLTick`. Rust sweeps on
    /// its tick, so Go's bucket count has nothing to set. Every Rust node
    /// sweeps, with or without an HTTP server.
    fn txn_ttl(&self, client: ClientType) -> crate::Result<Option<(Duration, Duration)>> {
        let Some(ttl) = self.ttl_millis else {
            return Ok(None);
        };
        if client == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument ttlMillis under {client:?}",
                Self::name()
            )));
        }
        let tick = self.tick_millis.unwrap_or(ttl);
        Ok(Some((
            Duration::from_millis(ttl),
            Duration::from_millis(tick),
        )))
    }

    /// A scenario pinned to one client runs only under that client, as Go's
    /// harness skips it under the others.
    fn check_client(&self, running: ClientType) -> crate::Result<()> {
        let fits = match self.client_type {
            None => true,
            Some(NodeClient::Http) => matches!(running, ClientType::RustHttp | ClientType::GoHttp),
            Some(NodeClient::Cli) => running == ClientType::Cli,
            Some(NodeClient::C) => false,
        };
        match fits {
            true => Ok(()),
            false => Err(Failure::unsupported(format!(
                "{} for the {:?} client under {running:?}",
                Self::name(),
                self.client_type.unwrap_or_default()
            ))),
        }
    }
}

impl Action for NewNode {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::FailureKind;

    /// The compaction flags reach the CLI-loaded start as the node's
    /// periods, and the config keys do too when no flag replaces them.
    #[test]
    fn a_cli_node_forwards_its_compaction_periods() {
        let start = cli_config_start(
            None,
            &["--compact-idle-secs", "1", "--compact-on-close-secs", "30"],
            false,
        )
        .unwrap();
        assert_eq!(start.compact_idle_after, Some(Duration::from_secs(1)));
        assert_eq!(start.compact_on_close_budget, Some(Duration::from_secs(30)));
        let start = cli_config_start(
            Some("datastore:\n  compact_idle_secs: 5\n  compact_on_close_secs: 0\n"),
            &[],
            false,
        )
        .unwrap();
        assert_eq!(start.compact_idle_after, Some(Duration::from_secs(5)));
        assert_eq!(start.compact_on_close_budget, Some(Duration::ZERO));
    }

    /// Only a node on disk the harness builds here gets its backup
    /// directory: a process node would never be told of it.
    #[test]
    fn only_a_node_built_here_gets_the_harness_backup_directory() {
        let dir = Some(Arc::new(tempfile::tempdir().unwrap()));
        let here = NodeSpec {
            dir: dir.clone(),
            ..Default::default()
        };
        let process = NodeSpec {
            dir: dir.clone(),
            process: Some(ProcessBinary::Rust),
            ..Default::default()
        };
        let own = NodeSpec {
            dir,
            own_process: true,
            ..Default::default()
        };
        let backups =
            |client, spec: &NodeSpec| NewNode::backup_directory(client, spec).unwrap().is_some();
        assert!(backups(ClientType::InProcess, &here));
        assert!(backups(ClientType::Cli, &here));
        assert!(!backups(ClientType::InProcess, &NodeSpec::default()));
        assert!(!backups(ClientType::InProcess, &process));
        assert!(!backups(ClientType::RustHttp, &own));
    }

    #[test]
    fn go_http_refuses_own_process_on_a_node_it_runs_as_rust() {
        let validator = RefuseWrites {
            field: "name".into(),
            value: json!("Fred"),
            message: "refused".into(),
        };
        let rust = NodeSpec {
            own_process: true,
            write_validator: Some(Arc::new(validator)),
            ..Default::default()
        };
        let failure = NewNode::check_own_process_node(ClientType::GoHttp, &rust).unwrap_err();
        assert_eq!(failure.failure_kind(), FailureKind::Unsupported);
        let go = NodeSpec {
            own_process: true,
            ..Default::default()
        };
        assert!(NewNode::check_own_process_node(ClientType::GoHttp, &go).is_ok());
    }

    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.node")]
    fn cli_start_args_supply_embedding_defaults() {
        let start = cli_config_start(
            None,
            &[
                "--embedding-provider",
                "ollama",
                "--embedding-model",
                "nomic-embed-text",
                "--embedding-url",
                "http://localhost:11434/api",
            ],
            false,
        )
        .unwrap();

        assert_eq!(start.embedding_provider.as_deref(), Some("ollama"));
        assert_eq!(start.embedding_model.as_deref(), Some("nomic-embed-text"));
        assert_eq!(
            start.embedding_url.as_deref(),
            Some("http://localhost:11434/api")
        );

        let node = NewNode {
            embedding: Some(Box::new(NodeEmbedding {
                provider: Some("openai".into()),
                model: None,
                url: None,
            })),
            ..Default::default()
        };
        let (provider, model, url) = node.embedding_defaults(&start);
        assert_eq!(provider.as_deref(), Some("openai"));
        assert_eq!(model.as_deref(), Some("nomic-embed-text"));
        assert_eq!(url.as_deref(), Some("http://localhost:11434/api"));
    }

    /// A CLI-configured node keeps a port its flags name, `defradb start`'s
    /// 9171 included; only a node that names none moves to a port the OS
    /// picks, unless the test keeps the default.
    #[test]
    fn a_cli_node_keeps_the_pinc_port_its_flags_name() {
        let port = |args: &[&str], keep: bool| {
            let start = cli_config_start(None, args, keep).unwrap();
            start.pinc_bind.unwrap().port()
        };
        assert_eq!(port(&["--pinc-bind-port", "9171"], false), 9171);
        assert_eq!(port(&["--pinc-bind-port", "9200"], false), 9200);
        assert_eq!(port(&["--pinc-bind-addr", "127.0.0.1"], false), 0);
        assert_eq!(port(&["--pinc-bind-addr", "127.0.0.1"], true), 9171);
    }

    /// A `process` node's `defradb start` gets the harness's hub and a port
    /// the OS picks only where neither its flags nor its config name them: an
    /// injected flag would win over the file.
    #[test]
    fn a_process_node_keeps_the_hubs_and_port_its_config_names() {
        let hub = "ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6@127.0.0.1:9172";
        let launch = |config: Option<&str>, args: &[&str]| {
            let node = NewNode {
                go_config: config.map(str::to_owned),
                start_args: args.iter().map(|arg| Text::from(*arg)).collect(),
                process: Some(ProcessBinary::Rust),
                ..Default::default()
            };
            let start = node.process_loaded(args).unwrap();
            let mut launched = crate::process::rust_defaults(
                &node.process_start(ProcessBinary::Rust, Some(&start)),
                "HARNESS_HUB",
            );
            launched.extend(args.iter().map(|arg| (*arg).to_owned()));
            launched
        };
        let config = format!("net:\n  pinc_hubs:\n    - {hub}\n  pinc_bind_port: 9300\n");
        let named = launch(Some(&config), &[]);
        assert!(
            !named
                .iter()
                .any(|arg| arg == "--pinc-hubs" || arg == "--pinc-bind-port"),
            "{named:?}"
        );
        let by_flag = launch(None, &["--pinc-hubs", hub, "--pinc-bind-port", "9300"]);
        assert_eq!(
            by_flag.iter().filter(|arg| *arg == "--pinc-hubs").count(),
            1
        );
        assert_eq!(
            by_flag
                .iter()
                .filter(|arg| *arg == "--pinc-bind-port")
                .count(),
            1
        );
        let plain = launch(None, &["--pinc-bind-addr", "127.0.0.1"]);
        assert!(plain
            .windows(2)
            .any(|pair| pair == ["--pinc-hubs", "HARNESS_HUB"]));
        assert!(plain
            .windows(2)
            .any(|pair| pair == ["--pinc-bind-port", "0"]));
        // Flags the harness's CLI cannot parse still leave the config's hub
        // and port alone.
        let unparsed = ["--document-acp-type", "not-a-type"];
        assert!(harness_cannot_parse(&unparsed));
        let bypassed = launch(Some(&config), &unparsed);
        assert!(
            !bypassed
                .iter()
                .any(|arg| arg == "--pinc-hubs" || arg == "--pinc-bind-port"),
            "{bypassed:?}"
        );
        // A config the loader refuses without the flags the harness cannot
        // parse is left to the binary: no refusal, and still no hub or port
        // over the ones it names.
        let fixed_by_flags = "net:\n  pinc_hubs:\n    - not-a-hub\n  pinc_bind_port: 9300\n";
        let node = NewNode {
            go_config: Some(fixed_by_flags.to_owned()),
            start_args: unparsed.iter().map(|arg| Text::from(*arg)).collect(),
            process: Some(ProcessBinary::Rust),
            network: true,
            ..Default::default()
        };
        let start = node
            .process_loaded(&unparsed)
            .expect("a config read without every flag is not refused");
        let process_start = node.process_start(ProcessBinary::Rust, Some(&start));
        assert!(!process_start.config_refused);
        let launched = crate::process::rust_defaults(&process_start, "HARNESS_HUB");
        assert!(
            !launched
                .iter()
                .any(|arg| arg == "--pinc-hubs" || arg == "--pinc-bind-port"),
            "{launched:?}"
        );
    }

    /// A flag a `process` node's `startArgs` give, as `--flag value` or
    /// `--flag=value`, gets no harness default beside it: `defradb start`
    /// refuses a flag given twice. Port 0 is the case the loaded config
    /// cannot tell from no port at all.
    #[test]
    fn a_process_node_adds_no_flag_its_start_args_give() {
        let launch = |args: &[&str]| {
            let node = NewNode {
                start_args: args.iter().map(|arg| Text::from(*arg)).collect(),
                process: Some(ProcessBinary::Rust),
                ..Default::default()
            };
            let start = node.process_loaded(args).unwrap();
            let mut launched = crate::process::rust_defaults(
                &node.process_start(ProcessBinary::Rust, Some(&start)),
                "HARNESS_HUB",
            );
            launched.extend(args.iter().map(|arg| (*arg).to_owned()));
            launched
        };
        let given = |args: &[String], flag: &str| {
            args.iter()
                .filter(|arg| arg.split('=').next() == Some(flag))
                .count()
        };
        for args in [
            &["--pinc-bind-port", "0"][..],
            &["--pinc-bind-port=0"],
            &["--store", "memory"],
            &["--store=memory"],
        ] {
            let flag = args[0].split('=').next().unwrap();
            let launched = launch(args);
            assert_eq!(given(&launched, flag), 1, "{launched:?}");
        }
    }

    /// A `process` node's `defradb start` runs on an in-memory store only
    /// where neither its config nor its flags name a store: the flag would
    /// win over the file's store. A node that keeps its data in a directory
    /// runs on the store it holds instead.
    #[test]
    fn a_process_node_keeps_the_store_its_config_names() {
        let launch = |config: Option<&str>, args: &[&str], dir: bool| {
            let node = NewNode {
                go_config: config.map(str::to_owned),
                start_args: args.iter().map(|arg| Text::from(*arg)).collect(),
                database_dir: dir.then(String::new),
                process: Some(ProcessBinary::Rust),
                ..Default::default()
            };
            let start = node.process_loaded(args).unwrap();
            let mut launched = crate::process::rust_defaults(
                &node.process_start(ProcessBinary::Rust, Some(&start)),
                "HARNESS_HUB",
            );
            launched.extend(args.iter().map(|arg| (*arg).to_owned()));
            launched
        };
        let memory = |args: &[String]| args.windows(2).any(|pair| pair == ["--store", "memory"]);
        let by_file = launch(Some("datastore:\n  store: regolith\n"), &[], false);
        assert!(!memory(&by_file), "{by_file:?}");
        let by_file_with_unknown_mapping = launch(
            Some("datastore: {store: regolith}\nextra: {[a, b]: c}\n"),
            &[],
            false,
        );
        assert!(
            !memory(&by_file_with_unknown_mapping),
            "{by_file_with_unknown_mapping:?}"
        );
        let by_flag = launch(None, &["--store", "regolith"], false);
        assert!(!memory(&by_flag), "{by_flag:?}");
        let unnamed = launch(Some("net:\n  p2p_disabled: true\n"), &[], false);
        assert!(memory(&unnamed), "{unnamed:?}");
        let on_disk = launch(None, &[], true);
        assert!(
            on_disk
                .windows(2)
                .any(|pair| pair == ["--store", "regolith"]),
            "{on_disk:?}"
        );
    }

    /// A `process` node refuses, by name, each option its `defradb start`
    /// process would never get, and takes its flags, config and hub choice.
    #[test]
    fn a_process_node_refuses_the_options_it_would_drop() {
        let node = NewNode {
            start_args: vec![Text::from("--pinc-bind-port"), Text::from("0")],
            process: Some(ProcessBinary::Rust),
            relay_hub: true,
            ..Default::default()
        };
        assert!(node.check_process().is_ok());
        let dropped = NewNode {
            commit_gate: true,
            commit_timeout_ms: Some(5),
            key_type: Some(KeyType::Ed25519),
            ..node
        };
        let crate::scenario::ScenarioError::Operation(failure) =
            dropped.check_process().unwrap_err()
        else {
            panic!("check_process fails with an operation failure");
        };
        assert_eq!(failure.kind, crate::scenario::FailureKind::Unsupported);
        for option in ["commitGate", "commitTimeoutMs", "keyType"] {
            assert!(failure.message.contains(option), "{}", failure.message);
        }
    }

    /// A Go process reads its own flags, so the harness never loads them as
    /// the CLI's: loading them would give its spec a pinc bind and a config,
    /// and `needs_rust_node` would take it for a Rust node under go-http.
    #[test]
    fn a_go_process_does_not_take_a_rust_node_s_options() {
        let go = NewNode {
            start_args: vec![Text::from("--development")],
            process: Some(ProcessBinary::Go),
            network: true,
            ..Default::default()
        };
        assert!(!go.loads_start_args(), "a Go process loaded its own flags");
        let rust = NewNode {
            process: Some(ProcessBinary::Rust),
            ..go.clone()
        };
        assert!(rust.loads_start_args(), "a Rust process skipped the loader");
        let embedded = NewNode {
            process: None,
            ..go.clone()
        };
        assert!(
            embedded.loads_start_args(),
            "a node without a process skipped the loader"
        );
    }

    /// A Go process signs only with the key types Go's keyring holds; an
    /// ML-DSA key is refused by name before the child starts.
    #[test]
    fn a_go_process_refuses_a_key_type_go_cannot_hold() {
        let go = |key_type| NewNode {
            process: Some(ProcessBinary::Go),
            key_type: Some(key_type),
            ..Default::default()
        };
        assert!(go(KeyType::Secp256k1).check_process().is_ok());
        assert!(go(KeyType::Ed25519).check_process().is_ok());
        let crate::scenario::ScenarioError::Operation(failure) =
            go(KeyType::MlDsa65).check_process().unwrap_err()
        else {
            panic!("check_process fails with an operation failure");
        };
        assert_eq!(failure.kind, crate::scenario::FailureKind::Unsupported);
        assert!(failure.message.contains("MlDsa65"), "{}", failure.message);
    }

    /// A Go process's `goConfig` reaches the child as its `config.yaml`, and
    /// its store default is Go's, since a Go node keeps a badger store.
    #[test]
    fn a_go_process_keeps_the_config_and_store_its_flags_name() {
        let node = NewNode {
            go_config: Some("datastore:\n  store: badger\n".to_owned()),
            database_dir: Some(String::new()),
            process: Some(ProcessBinary::Go),
            ..Default::default()
        };
        let start = node.process_start(ProcessBinary::Go, Some(&node.plain_start()));
        assert_eq!(
            start.config.as_deref(),
            Some("datastore:\n  store: badger\n"),
            "a Go process drops its config"
        );
        let dir = NewNode {
            database_dir: Some(String::new()),
            process: Some(ProcessBinary::Go),
            ..Default::default()
        };
        let start = dir.process_start(ProcessBinary::Go, Some(&dir.plain_start()));
        assert_eq!(start.default_store.as_deref(), Some("badger"));
    }

    /// A Rust process's `network: false` stands when neither its flags nor
    /// its config name P2P: the loader's value is only its default, so
    /// taking it would turn P2P on behind the scenario's back.
    #[test]
    fn a_rust_process_keeps_its_network_when_nothing_names_p2p() {
        let node = NewNode {
            network: false,
            start_args: vec![Text::from("--development")],
            process: Some(ProcessBinary::Rust),
            ..Default::default()
        };
        let start = node.process_loaded(&["--development"]).unwrap();
        assert!(!start.p2p_named, "no flag names P2P here");
        let process_start = node.process_start(ProcessBinary::Rust, Some(&start));
        assert!(
            process_start.no_p2p,
            "a scenario that names no P2P ran with P2P on"
        );

        let named = NewNode {
            network: false,
            start_args: vec![Text::from("--pinc-bind-port"), Text::from("9400")],
            process: Some(ProcessBinary::Rust),
            ..Default::default()
        };
        let start = named.process_loaded(&["--pinc-bind-port", "9400"]).unwrap();
        assert!(
            !start.p2p_named,
            "a pinc flag does not decide whether P2P runs"
        );

        // A config that turns P2P on by name is kept, whatever the flags.
        let by_file = NewNode {
            network: false,
            go_config: Some("net:\n  p2p_disabled: false\n".to_owned()),
            start_args: vec![Text::from("--development")],
            process: Some(ProcessBinary::Rust),
            ..Default::default()
        };
        let start = by_file.process_loaded(&["--development"]).unwrap();
        assert!(start.p2p_named, "the config names P2P");
        assert!(
            !by_file
                .process_start(ProcessBinary::Rust, Some(&start))
                .no_p2p,
            "the config's P2P was overridden with --no-p2p"
        );
    }

    /// `relayHub` is refused for a Go process, which is never given a hub.
    #[test]
    fn a_go_process_refuses_the_hub_it_would_never_get() {
        let node = NewNode {
            process: Some(ProcessBinary::Go),
            relay_hub: true,
            ..Default::default()
        };
        let crate::scenario::ScenarioError::Operation(failure) = node.check_process().unwrap_err()
        else {
            panic!("check_process fails with an operation failure");
        };
        assert!(failure.message.contains("relayHub"), "{}", failure.message);
    }
}
