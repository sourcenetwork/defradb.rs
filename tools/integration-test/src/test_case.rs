use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use defra_core::{RequestContext, TxnId};
use defra_node::Node;
use rapidhash::RapidHashMap;
use regolith::sync::Atom;
use serde_json::Value;
use testo::multiplier::{get_active_multipliers, SkipReason};
use testo::prelude::*;

use crate::actions::Actions;
use crate::client_type::ClientType;
use crate::export;
use crate::multiplier::TestMultiplier;
use crate::nodes::{NodeSpec, TestNode};
use crate::scenario::{Bindings, Failure};

/// What every action sees: the test's nodes, reached through its client type.
#[derive(Clone, Default)]
pub struct State {
    pub client_type: Option<ClientType>,
    /// Nodes that need a gate for a staged action listing.
    pub(crate) action_gate_nodes: rapidhash::RapidHashSet<String>,
    pub nodes: Nodes,
    pub captures: RapidHashMap<String, Value>,
    pub bindings: Bindings,
    /// The transactions the test began, in order; actions name one by index.
    pub txns: Txns,
    /// The patch an `async` action started and the test has not awaited yet.
    pub pending_patch: PendingPatch,
    /// The subscriptions the test opened, by name, until it reads them.
    pub subscriptions: crate::actions::Subscriptions,
    /// Stream-protocol streams the test keeps open across actions.
    pub streams: crate::actions::stream::KeptStreams,
    /// Application topic subscriptions the test keeps across actions.
    pub topics: crate::actions::topic::KeptTopics,
    /// `defradb hub` processes by name, with the rootdir each keeps across
    /// a stop.
    pub cli_hubs: RapidHashMap<String, Arc<crate::actions::CliHub>>,
    /// Root-only pushers kept connected for the rest of the test.
    pub pushers: crate::actions::KeptPushers,
    /// Peers a test keeps while they take part in a view's sync.
    pub view_peers: crate::actions::KeptViewPeers,
    /// The block backup files the test wrote, by name.
    pub backups: crate::actions::BackupFiles,
    /// How many nodes the test has started, Go's next node index.
    pub go_nodes_started: u64,
    /// The Vera node the test's nodes share for document ACP, once a
    /// `NewNode { isDocumentAcpTest }` started it.
    pub vera: Option<Arc<crate::shared_vera::SharedVera>>,
    pub vera_name: Option<String>,
    /// The radio the test's nodes with local links are devices on, once a
    /// `NewNode { localLinks }` made it.
    pub radio: Option<Arc<defra_node::defra_pinc::MemoryRadio>>,
}

/// The transactions a test has begun. Shared by every clone of the state, and
/// appended to by an op that only sees the state by reference.
#[derive(Clone)]
pub struct Txns(Arc<Atom<Vec<TxnId>>>);

impl Default for Txns {
    fn default() -> Self {
        Self(Arc::new(Atom::new(Vec::new())))
    }
}

impl Txns {
    pub fn push(&self, id: TxnId) {
        self.0.rcu(|ids| {
            let mut next = ids.clone();
            next.push(id);
            next
        });
    }

    pub fn get(&self, index: usize) -> Option<TxnId> {
        self.0.load_clone().get(index).copied()
    }
}

/// One async patch's result, written once by the thread that ran it. The error
/// is a message, because the failure itself is not cloneable.
pub type PatchOutcome = Arc<regolith::sync::OnceCell<Result<Value, String>>>;

/// The async patch a test started: its result cell, and whether an `Await` has
/// read it. Kept after its `Await` so a retried or polled `Await` reads the same
/// result.
#[derive(Clone)]
struct StartedPatch {
    outcome: PatchOutcome,
    awaited: Arc<AtomicBool>,
}

/// The latest async patch a test started. Shared by every clone of the state; a
/// one-slot handoff, because a thread's handle cannot be joined through a clone
/// of the state.
#[derive(Clone, Default)]
pub struct PendingPatch(Arc<Atom<Option<StartedPatch>>>);

impl PendingPatch {
    /// How long to wait for a patch to finish before giving up.
    pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
    /// How long to sleep between looks at the patch's result.
    const POLL: std::time::Duration = std::time::Duration::from_millis(10);

    /// Makes a fresh cell for the patch about to start, and returns it; fails,
    /// leaving the pending patch as it is, while an earlier patch has not been
    /// awaited, so its result is not lost.
    pub fn start(&self) -> crate::Result<PatchOutcome> {
        let started = StartedPatch {
            outcome: Arc::new(regolith::sync::OnceCell::new()),
            awaited: Arc::new(AtomicBool::new(false)),
        };
        let mut busy = false;
        self.0.rcu(|current| {
            busy = current
                .as_ref()
                .is_some_and(|patch| !patch.awaited.load(Ordering::Acquire));
            match busy {
                true => current.clone(),
                false => Some(started.clone()),
            }
        });
        match busy {
            true => Err(Failure::operation(
                "an async patch is still pending: Await it before starting another".to_owned(),
            )),
            false => Ok(started.outcome),
        }
    }

    /// Records that an `Await` has read the latest patch's result.
    pub fn mark_awaited(&self) {
        if let Some(patch) = self.0.load_clone() {
            patch.awaited.store(true, Ordering::Release);
        }
    }

    /// The outcome of the latest async patch, if the test started one.
    pub fn current(&self) -> Option<PatchOutcome> {
        self.0.load_clone().map(|patch| patch.outcome)
    }

    /// Waits until the latest async patch has finished, returning whether it
    /// did within [`PendingPatch::TIMEOUT`]; at once when none was started.
    /// The patch's thread drops its clone of the state before it publishes the
    /// outcome, so a finished patch no longer holds a node.
    pub fn wait(&self) -> bool {
        let Some(outcome) = self.current() else {
            return true;
        };
        let deadline = std::time::Instant::now() + Self::TIMEOUT;
        while outcome.get().is_none() {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Self::POLL);
        }
        true
    }
}

/// A node name's start options and, while it runs, the node.
#[derive(Clone)]
struct Slot {
    spec: NodeSpec,
    node: Option<Arc<TestNode>>,
}

/// The test's nodes by name. A plain owned map, so stopping a node drops
/// the last handle to its store at once and a restart can reopen it.
#[derive(Clone, Default)]
pub struct Nodes(RapidHashMap<String, Slot>);

impl State {
    fn slot(&self, name: &str) -> Option<&Slot> {
        self.nodes.0.get(name)
    }

    /// How node `name` starts, running or stopped.
    pub fn spec_of(&self, name: &str) -> crate::Result<&NodeSpec> {
        self.slot(name)
            .map(|slot| &slot.spec)
            .ok_or_else(|| Failure::operation(format!("no node {name}")))
    }

    /// [`State::spec_of`], to change how a stopped node next starts.
    pub fn spec_of_mut(&mut self, name: &str) -> crate::Result<&mut NodeSpec> {
        self.nodes
            .0
            .get_mut(name)
            .map(|slot| &mut slot.spec)
            .ok_or_else(|| Failure::operation(format!("no node {name}")))
    }

    pub fn client_type(&self) -> ClientType {
        self.client_type
            .expect("no client type: the Connect action did not run")
    }

    /// Every running node, by name.
    pub fn running(&self) -> Vec<(String, Arc<TestNode>)> {
        self.nodes
            .0
            .iter()
            .filter_map(|(name, slot)| Some((name.clone(), slot.node.clone()?)))
            .collect()
    }

    /// The running node `name`.
    pub fn node(&self, name: &str) -> crate::Result<Arc<TestNode>> {
        self.slot(name)
            .and_then(|slot| slot.node.clone())
            .ok_or_else(|| Failure::operation(format!("node {name} is not running")))
    }

    /// The running node `name` as the in-process client calls it.
    pub fn node_on(&self, name: &str) -> crate::Result<Arc<Node>> {
        self.node(name)?.node.clone().ok_or_else(|| {
            Failure::operation(format!(
                "node {name} has no in-process node: this client reaches it by URL"
            ))
        })
    }

    /// The URL the HTTP and CLI clients reach the running node `name` at.
    pub fn url_on(&self, name: &str) -> crate::Result<String> {
        self.node(name)?.url.clone().ok_or_else(|| {
            Failure::operation(format!(
                "node {name} has no URL: this client calls it in-process"
            ))
        })
    }

    /// The node identity seed node `name` was started with, if any.
    pub fn node_identity_of(&self, name: &str) -> Option<u64> {
        self.slot(name).and_then(|slot| slot.spec.node_identity)
    }

    /// The index Go's harness gives the next node the test starts, which
    /// names its `NodeIdentity`: how many it started before, an unnamed one
    /// included, closed ones still counted. The default node every test
    /// begins with is not one of them, as Go has no counterpart of it.
    pub fn next_go_node_index(&mut self) -> u64 {
        let index = self.go_nodes_started;
        self.go_nodes_started += 1;
        index
    }

    /// The client seed that acts as node `name`'s identity, as an
    /// `identityNode` argument asks.
    pub fn node_as_client(&self, op: &str, name: &str) -> crate::Result<u64> {
        self.node_identity_of(name)
            .and_then(|seed| crate::scenario::identity::NODE_IDENTITY_BASE.checked_add(seed))
            .ok_or_else(|| {
                Failure::unsupported(format!(
                    "{op} argument identityNode: node {name} was started with no identity"
                ))
            })
    }

    /// The public key (hex) and key type node `name` signs blocks with, if it
    /// signs.
    pub fn signer_of(&self, name: &str) -> Option<(String, crate::actions::shared::KeyType)> {
        self.slot(name)
            .and_then(|slot| crate::nodes::signer_public_key(&slot.spec))
    }

    /// Start node `name` as `spec` says, closing any node of that name first.
    pub fn start_node(&mut self, name: &str, spec: NodeSpec) {
        self.stop_node(name, false);
        let spec = self
            .with_action_gate(name, spec)
            .unwrap_or_else(|error| panic!("{error}"));
        let node = Arc::new(TestNode::start(self.client_type(), spec.clone()));
        let slot = Slot {
            spec,
            node: Some(node),
        };
        self.nodes.0.insert(name.to_owned(), slot);
    }

    /// [`State::start_node`], failing with the node builder's error and
    /// leaving no node `name` when the start is refused.
    pub fn try_start_node(&mut self, name: &str, spec: NodeSpec) -> crate::Result<()> {
        self.stop_node(name, false);
        self.start_stopped(name, spec)
    }

    /// Start node `name`, already stopped, keeping its stopped slot when the
    /// start is refused.
    fn start_stopped(&mut self, name: &str, spec: NodeSpec) -> Result<(), Failure> {
        let spec = self.with_action_gate(name, spec)?;
        let node = TestNode::try_start(self.client_type(), spec.clone())?;
        let slot = Slot {
            spec,
            node: Some(Arc::new(node)),
        };
        self.nodes.0.insert(name.to_owned(), slot);
        Ok(())
    }

    fn with_action_gate(&self, name: &str, mut spec: NodeSpec) -> Result<NodeSpec, Failure> {
        if self.action_gate_nodes.contains(name) && spec.action_gate.is_none() {
            let gate = if self.client_type() == ClientType::GoHttp && !spec.needs_rust_node() {
                crate::action_gate::TestActionGate::for_go().map_err(|error| {
                    Failure::operation(format!("create Go action gate: {error}"))
                })?
            } else {
                crate::action_gate::TestActionGate::default()
            };
            spec.action_gate = Some(Arc::new(gate));
        }
        Ok(spec)
    }

    /// Under go-http a node with a Rust node's options runs as a Rust node
    /// and every other node as a Go one. A Rust node speaks pinc and a Go node
    /// libp2p, so a scenario networking both kinds is a Rust-only scenario.
    pub fn check_p2p_peers(&self, name: &str, spec: &NodeSpec) -> crate::Result<()> {
        if self.client_type() != ClientType::GoHttp || !spec.network {
            return Ok(());
        }
        let rust = spec.runs_rust_under_go_http();
        let mixed = self.nodes.0.iter().any(|(other, slot)| {
            other != name && slot.spec.network && slot.spec.runs_rust_under_go_http() != rust
        });
        match mixed {
            true => Err(Failure::unsupported(format!(
                "node {name} under go-http: a Rust node's options next to a Go node, and pinc \
                 and libp2p do not reach each other"
            ))),
            false => Ok(()),
        }
    }

    /// Takes running node `name` out of the test without stopping it; its
    /// spec stays, so it can be started again.
    pub fn take_running(&mut self, name: &str) -> Option<Arc<TestNode>> {
        self.nodes.0.get_mut(name)?.node.take()
    }

    /// Running node `name` is now `node`, as when a process node restarts.
    pub fn replace_running(&mut self, name: &str, node: TestNode) {
        if let Some(slot) = self.nodes.0.get_mut(name) {
            slot.node = Some(Arc::new(node));
        }
    }

    /// Start stopped node `name` again with NAC options, as Go's `Start`:
    /// `enable_nac` turns NAC on, owned by `owner` when it was never set up.
    /// A start the node refuses leaves it stopped, with the refusal.
    pub fn start_node_with_nac<C>(
        &mut self,
        name: &str,
        enable_nac: bool,
        owner: Option<u64>,
        configure: C,
    ) -> crate::Result<()>
    where
        C: StartNodeWithNacCallback,
    {
        let mut spec = self
            .slot(name)
            .map(|slot| slot.spec.clone())
            .unwrap_or_default();
        spec.enable_nac = enable_nac;
        spec.nac_owner = owner;
        // The restart's NAC options replace the ones its first start's flags named.
        spec.node_acp_owner = None;
        configure(&mut spec);
        self.check_p2p_peers(name, &spec)?;
        self.stop_node(name, true);
        self.start_stopped(name, spec)
    }

    /// Start the in-process stream node `name` as `spec` says, failing with
    /// the builder's error, closing any node of that name first.
    pub fn start_stream_node(&mut self, name: &str, spec: NodeSpec) -> crate::Result<()> {
        self.stop_node(name, false);
        let node = Arc::new(TestNode::start_stream(spec.clone())?);
        let slot = Slot {
            spec,
            node: Some(node),
        };
        self.nodes.0.insert(name.to_owned(), slot);
        Ok(())
    }

    /// Stop node `name`; with `keep` its data and addresses stay for a restart.
    pub fn stop_node(&mut self, name: &str, keep: bool) {
        // An unawaited async patch's state clone holds the node, and with it
        // the store's directory lock, until the patch finishes.
        assert!(
            self.pending_patch.wait(),
            "async patch still running after {:?}: node {name} cannot stop",
            PendingPatch::TIMEOUT
        );
        let Some(slot) = self.nodes.0.remove(name) else {
            return;
        };
        let mut spec = slot.spec;
        if let Some(node) = slot.node {
            if keep && spec.network {
                spec.listen = node
                    .peer_info()
                    .unwrap_or_default()
                    .iter()
                    .map(|address| address.split("/p2p/").next().unwrap_or(address).to_owned())
                    .collect();
                if node.is_go() {
                    spec.reserved = crate::reserved_port::hold_all(&spec.listen);
                }
            }
            self.block_on(node.stop());
        }
        if keep {
            self.nodes
                .0
                .insert(name.to_owned(), Slot { spec, node: None });
        }
    }

    /// End node `name`'s process with SIGKILL and keep its data for a later
    /// start. With `crashed` the process kills itself at an armed crash
    /// point, and this only waits for that.
    pub fn kill_node(&mut self, name: &str, crashed: bool) -> crate::Result<()> {
        let node = self.node(name)?;
        match (node.process(), crashed) {
            (Some(process), true) => process.killed(),
            (Some(process), false) => process.kill(),
            // Dropping a Go node's process kills it with SIGKILL.
            (None, false) if node.is_go() => Ok(()),
            _ => {
                return Err(Failure::unsupported(format!(
                    "killing node {name}: it does not run in a process of its own (NewNode \
                     ownProcess)"
                )))
            }
        }?;
        if let Some(slot) = self.nodes.0.get_mut(name) {
            slot.node = None;
        }
        Ok(())
    }

    /// The merge hold node `name` was started with, running or stopped.
    pub fn merge_hold(&self, name: &str) -> Option<Arc<crate::merge_hold::MergeHold>> {
        self.slot(name)
            .and_then(|slot| slot.spec.merge_hold.clone())
    }

    /// Node `name` starts next with no node embedding defaults; refused where
    /// the restart would keep them (`NodeSpec::fixed_embedding_defaults`).
    pub fn drop_embedding_defaults(&mut self, name: &str) -> crate::Result<()> {
        let client = self.client_type();
        let slot = self
            .nodes
            .0
            .get_mut(name)
            .ok_or_else(|| Failure::operation(format!("no node {name} to restart")))?;
        if let Some(reason) = slot
            .spec
            .fixed_embedding_defaults(client, slot.node.is_some())
        {
            return Err(Failure::unsupported(format!(
                "Restart argument withoutEmbeddingDefaults on node {name}: {reason}"
            )));
        }
        slot.spec.embedding_provider = None;
        slot.spec.embedding_model = None;
        slot.spec.embedding_url = None;
        Ok(())
    }

    /// The compiled-query gate node `name` was started with, running or stopped.
    pub fn query_gate(
        &self,
        name: &str,
    ) -> Option<Arc<crate::compiled_query_gate::TestCompiledQueryGate>> {
        self.slot(name)
            .and_then(|slot| slot.spec.compiled_query_gate.clone())
    }

    /// Restart node `name`: start it again when it is stopped; stop and start
    /// it when it keeps its data; leave an in-memory node as it is, as Go's
    /// harness does.
    pub fn restart_node(&mut self, name: &str) -> crate::Result<()> {
        let (running, persistent) = self
            .slot(name)
            .map(|slot| (slot.node.is_some(), slot.spec.dir.is_some()))
            .ok_or_else(|| Failure::operation(format!("no node {name} to restart")))?;
        // A store latches a failed log sync until it reopens: the node starts
        // again on its files with the fault gone.
        if let Some(fault) = self.slot(name).and_then(|slot| slot.spec.fault.clone()) {
            fault.disarm();
        }
        if running {
            if !persistent {
                return Ok(());
            }
            self.stop_node(name, true);
        }
        let spec = self
            .slot(name)
            .map(|slot| slot.spec.clone())
            .unwrap_or_default();
        self.start_stopped(name, spec)
    }

    /// The context a request runs in: inside transaction number `txn` when
    /// the action names one.
    pub fn context(&self, txn: Option<usize>) -> RequestContext {
        let id = txn.map(|index| {
            self.txns
                .get(index)
                .unwrap_or_else(|| panic!("no transaction {index}: TxnBegin did not run"))
        });
        RequestContext::ambient().with_txn(id)
    }

    /// The scope an in-process node call runs in: inside transaction number
    /// `txn` when the action names one, as client identity `identity` when it
    /// names one.
    pub fn scope_as(
        &self,
        txn: Option<usize>,
        identity: Option<u64>,
    ) -> crate::node_scope::NodeScope {
        crate::node_scope::NodeScope {
            did: identity.map(|seed| {
                ::identity::Did::new(crate::scenario::identity::did(seed))
                    .expect("a client identity has a valid DID")
            }),
            bearer: None,
            signing: None,
            txn: self.context(txn).txn(),
            origin: None,
            collection_version: None,
        }
    }

    /// [`State::scope_as`] for an in-process write to node `node`, signing
    /// with the acting client identity's own key where
    /// [`State::context_on`] attaches it.
    pub fn scope_on(
        &self,
        node: &str,
        txn: Option<usize>,
        identity: Option<u64>,
        enable_signing: Option<bool>,
    ) -> crate::node_scope::NodeScope {
        crate::node_scope::NodeScope {
            signing: self
                .context_on(node, txn, identity, enable_signing)
                .signing()
                .cloned(),
            ..self.scope_as_on(node, txn, identity)
        }
    }

    /// [`State::context`] with client identity `identity` acting in it when
    /// the action names one.
    pub fn context_as(&self, txn: Option<usize>, identity: Option<u64>) -> RequestContext {
        let context = self.context(txn);
        match identity {
            Some(seed) => context.with_identity(Some(crate::scenario::identity::did(seed))),
            None => context,
        }
    }

    /// [`State::scope_as`] with the acting identity's delegation to the
    /// named node when it uses Vera for document ACP.
    pub fn scope_as_on(
        &self,
        node: &str,
        txn: Option<usize>,
        identity: Option<u64>,
    ) -> crate::node_scope::NodeScope {
        crate::node_scope::NodeScope {
            bearer: identity.and_then(|seed| self.vera_delegation(node, seed)),
            ..self.scope_as(txn, identity)
        }
    }

    /// The Vera delegation identity `seed` presents to node `name`, when the
    /// node is a Rust node that decides document ACP on Vera.
    pub fn vera_delegation(&self, name: &str, seed: u64) -> Option<String> {
        let core = self.slot(name)?.node.as_ref()?.core()?;
        crate::shared_vera::delegation(&core, seed)
            .unwrap_or_else(|error| panic!("a Vera delegation for identity {seed}: {error}"))
    }

    /// [`State::context_as`] for an in-process write to node `node`, carrying
    /// the acting client identity's own secp256k1 key when Go's in-process
    /// client would sign with it: Go's `contextForSigning` keeps a request
    /// identity that holds a private key, and signs with it when signing is
    /// on. The key is attached only when all three hold:
    ///
    /// - the write signs in Go: `enable_signing` is `Some(true)`, or it is
    ///   unset and node `node` signs; never when it is `Some(false)`, since
    ///   defradb.rs signs with any key a caller attaches;
    /// - the context does not bypass DAC, which explicit signing refuses;
    /// - the identity is a client seed. An `identityNode` write attaches
    ///   nothing, so the node signs with its own key of its own type, as
    ///   Go's `NodeIdentity` does.
    ///
    /// The harness's client keys are all secp256k1, so Go's Ed25519
    /// client-key test (`signature_with_client_identity_should_use_it_for_signing`)
    /// stays skipped, as Go skips it. The key is never put in the process's
    /// signing registry: a client identity there would let the HTTP and CLI
    /// routes sign with it too, where Go falls back to the node key.
    pub fn context_on(
        &self,
        node: &str,
        txn: Option<usize>,
        identity: Option<u64>,
        enable_signing: Option<bool>,
    ) -> RequestContext {
        let context = self.context_as(txn, identity);
        let Some(seed) =
            identity.filter(|seed| *seed < crate::scenario::identity::NODE_IDENTITY_BASE)
        else {
            return context;
        };
        let signs = enable_signing.unwrap_or_else(|| {
            self.slot(node)
                .is_some_and(|slot| slot.spec.signing.is_some())
        });
        if !signs || context.dac_bypass() {
            return context;
        }
        context.with_signing(Some(crate::scenario::identity::signing_config(seed)))
    }

    /// Transaction number `txn`'s ID as the HTTP API and the CLI write it.
    pub fn txn_id(&self, txn: Option<usize>) -> Option<String> {
        self.context(txn).txn().map(|id| id.to_string())
    }

    pub fn block_on<F>(&self, future: F) -> F::Output
    where
        F: Future,
    {
        workers::block_on(future).expect("run on a worker")
    }
}

/// A Go-style integration test: a list of actions run in order against one
/// fresh database, once for each client type selected by `DEFRA_CLIENT`.
#[derive(Default)]
pub struct TestCase {
    /// The scenario's name when exported, from `scenario_id!()`.
    pub id: &'static str,
    pub actions: Vec<ActionInstance<Actions>>,
    /// Why the upstream test is skipped; the test is not run.
    pub skip: Option<&'static str>,
    /// The scenario never opens the default `db` node.
    pub without_db: bool,
    /// Why the Go scenario does not apply to defradb.rs; it is not run.
    pub not_applying: Option<NotApplying>,
    /// The only clients the test runs under, Go's `SupportedClientTypes`:
    /// Go's in-process client is `InProcess`, its HTTP client `RustHttp` and
    /// `GoHttp`, its CLI `Cli`. Unset, every client.
    pub client_types: Option<&'static [ClientType]>,
    /// The `DEFRA_MULTIPLIERS` the test does not run under, Go's `MultiplierExcludes`.
    pub multiplier_excludes: &'static [&'static str],
}

/// Why a Go conformance scenario does not apply to defradb.rs. The scenario
/// stays as Go wrote it, so the corpus round trip still checks it; what
/// defradb.rs does instead is tested where the reason says.
#[derive(Clone, Copy, Debug)]
pub enum NotApplying {
    /// What the scenario asserts cannot cross a client boundary, Go's own
    /// included.
    Interop(&'static str),
    /// The scenario asserts what its requirement marks `Go-Bug-Suspect`;
    /// defradb.rs does not copy it.
    GoBugSuspect(&'static str),
}

impl std::fmt::Display for NotApplying {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Interop(reason) => write!(f, "interop: {reason}"),
            Self::GoBugSuspect(reason) => write!(f, "Go-Bug-Suspect: {reason}"),
        }
    }
}

impl TestCase {
    /// The actions, without the sync/async wrapper.
    pub fn actions(&self) -> Vec<Actions> {
        self.actions
            .iter()
            .map(|instance| match instance {
                ActionInstance::Sync(action) | ActionInstance::Async(action) => action.clone(),
            })
            .collect()
    }

    pub fn from_actions(actions: Vec<Actions>) -> Self {
        Self {
            actions: actions.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn execute(self) {
        if let Some(dir) = std::env::var_os("DEFRA_EXPORT_SCENARIOS") {
            self.export(std::path::Path::new(&dir));
            return;
        }
        self.check_export();
        if let Some(reason) = self.skip {
            eprintln!("skipped: {reason}");
            return;
        }
        if let Some(reason) = self.not_applying {
            eprintln!("not applying: {reason}");
            return;
        }
        let clients: Vec<ClientType> = active_client_types()
            .into_iter()
            .filter(|client| self.client_types.is_none_or(|only| only.contains(client)))
            .collect();
        if clients.is_empty() {
            eprintln!("skipped: runs only under {:?}", self.client_types);
            return;
        }
        let multipliers = TestMultiplier::active();
        let multipliers: Vec<&TestMultiplier> = multipliers.iter().collect();
        let skip = testo::multiplier::skip::<State, Actions, Actions, TestMultiplier>(
            &self.actions,
            &multipliers,
            &[],
            self.multiplier_excludes,
        );
        if let SkipReason::Skip(reason) = skip {
            eprintln!("skipped: {reason}");
            return;
        }
        trace_from_env(self.actions().iter().any(expects_log));
        let actions = testo::multiplier::apply(&self.actions, &multipliers);
        let actions = with_stub_embedder(&actions);
        let action_gate_nodes: rapidhash::RapidHashSet<_> = actions
            .iter()
            .filter_map(|instance| match instance {
                ActionInstance::Sync(Actions::ListActions(list))
                | ActionInstance::Async(Actions::ListActions(list))
                    if list.after_action.is_some() =>
                {
                    Some(list.common.node().to_owned())
                }
                _ => None,
            })
            .collect();
        let process = self.actions().iter().any(starts_process);
        for client_type in clients {
            // A node in a process of its own is reached over HTTP.
            let client_type = match (process, client_type) {
                (true, ClientType::InProcess) => ClientType::RustHttp,
                (_, other) => other,
            };
            if let Some(reason) = first_unsupported(&actions, client_type) {
                panic!("unsupported op: {reason}");
            }
            let actions = client_type.apply(&actions);
            let state = State {
                action_gate_nodes: action_gate_nodes.clone(),
                ..State::default()
            };
            drop(testo::action::execute(state, &actions));
        }
    }
}

/// Whether `action` starts a node in a process of its own, looking inside
/// `Parallel` groups too.
fn starts_process(action: &Actions) -> bool {
    match action {
        Actions::NewNode(node) => node.process.is_some(),
        Actions::Parallel(group) => group.actions.iter().any(starts_process),
        _ => false,
    }
}

fn expects_log(action: &Actions) -> bool {
    match action {
        Actions::ExpectLog(_) => true,
        Actions::Parallel(group) => group.actions.iter().any(expects_log),
        _ => false,
    }
}

/// The `unsupported op` reason of the first step in `actions` that no node
/// can run under `client_type`, so the test stops before running setup that
/// can only end there. Each reason comes from the action's own check.
fn first_unsupported(
    actions: &[ActionInstance<Actions>],
    client_type: ClientType,
) -> Option<String> {
    actions.iter().find_map(|instance| match instance {
        ActionInstance::Sync(action) | ActionInstance::Async(action) => {
            unsupported_action(action, client_type)
        }
    })
}

fn unsupported_action(action: &Actions, client_type: ClientType) -> Option<String> {
    match action {
        Actions::Benchmark(_) => {
            crate::actions::Benchmark::unsupported_under(client_type).map(str::to_owned)
        }
        Actions::Request(request) => request.unsupported_everywhere(),
        Actions::Parallel(parallel) => parallel
            .actions
            .iter()
            .find_map(|child| unsupported_action(child, client_type)),
        _ => None,
    }
}

/// `actions` with every embedding provider URL pointed at the stub
/// embedder, so tests that generate embeddings need no model server.
fn with_stub_embedder(actions: &[ActionInstance<Actions>]) -> Vec<ActionInstance<Actions>> {
    let route = |action: &Actions| {
        let text = serde_json::to_string(action).expect("an action serializes");
        let routed = crate::stub_embedder::route(&text);
        match routed == text {
            true => action.clone(),
            false => serde_json::from_str(&routed).expect("a routed action deserializes"),
        }
    };
    actions
        .iter()
        .map(|instance| match instance {
            ActionInstance::Sync(action) => ActionInstance::Sync(route(action)),
            ActionInstance::Async(action) => ActionInstance::Async(route(action)),
        })
        .collect()
}

impl TestCase {
    fn export(&self, dir: &std::path::Path) {
        let steps: Vec<_> = self.actions().iter().flat_map(Actions::wires).collect();
        let id = self.id.split("::").skip(1).collect::<Vec<_>>().join(".");
        let scenario = export::scenario(&id, &steps, self.without_db, self.skip);
        export::write(dir, &id, &scenario);
    }

    fn check_export(&self) {
        let steps: Vec<_> = self.actions().iter().flat_map(Actions::wires).collect();
        if self.id.is_empty() || steps.is_empty() {
            return;
        }
        let scenario = export::scenario(self.id, &steps, self.without_db, self.skip);
        if let Err(reason) = export::check(&scenario, self.without_db) {
            panic!("{}: {reason}", self.id);
        }
    }
}

/// With `DEFRA_TEST_TRACE` set (a tracing filter, such as `p2p=debug`), the in-process nodes' traces
/// go to the test's own output, which the test runner shows only when the test fails. With
/// `capture`, their warnings and errors are kept for `ExpectLog` too.
fn trace_from_env(capture: bool) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::Layer;

    let output = std::env::var("DEFRA_TEST_TRACE").ok().map(|filter| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_test_writer()
            .with_filter(tracing_subscriber::EnvFilter::new(filter))
    });
    if output.is_none() && !capture {
        return;
    }
    let capture = capture.then_some(
        crate::log_capture::Capture.with_filter(tracing_subscriber::filter::LevelFilter::WARN),
    );
    let _ = tracing_subscriber::registry()
        .with(output)
        .with(capture)
        .try_init();
}

/// The client types named by `DEFRA_CLIENT` (comma separated), or in-process.
fn active_client_types() -> Vec<ClientType> {
    let requested = std::env::var("DEFRA_CLIENT").unwrap_or_default();
    let requested: Vec<&str> = requested
        .split(',')
        .filter(|name| !name.is_empty())
        .collect();
    if requested.is_empty() {
        return vec![ClientType::InProcess];
    }
    let all = ClientType::ALL;
    let possible: Vec<&ClientType> = all.iter().collect();
    let active =
        get_active_multipliers::<State, Actions, Actions, ClientType>("DEFRA_CLIENT", &possible);
    assert_eq!(
        active.len(),
        requested.len(),
        "DEFRA_CLIENT={requested:?}: expected names from {}",
        ClientType::names()
    );
    active.into_iter().cloned().collect()
}

pub trait StartNodeWithNacCallback: FnOnce(&mut NodeSpec) {}

impl<CallbackImplementation> StartNodeWithNacCallback for CallbackImplementation where
    CallbackImplementation: FnOnce(&mut NodeSpec) + ?Sized
{
}
