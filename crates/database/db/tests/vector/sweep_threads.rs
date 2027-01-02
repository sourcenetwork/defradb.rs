//! A merge on threads of its own ends with whoever waits for it: a close
//! waits until its threads hold nothing of the store, a dropped sweep stops
//! it, and a failure or a panic on one of them is the merge's failure. The
//! sweep's worker does none of its reads.

use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::ThreadId;
use std::time::Duration;

use async_trait::async_trait;
use defra_core::vector::Metric;
use futures::future::{select, Either};
use futures::FutureExt;
use rapidhash::{RapidHashMap, RapidHashSet};
use regolith::sync::Event;
use storage::corekv::{
    private::Sealed, AppendLog, BeforeCommit, IterOptions, Iterator, Key, OnAbort, OnCommit,
    Reader, Result, RetryAttempt, RetryAttemptError, RetryAttemptValue, RetryOptions, Store, Txn,
    Writer,
};
use storage::keys::datastore::{VectorAuxKey, VectorIndexKey};
use storage::RegolithStore;

use crate::collection::Collection;
use crate::database::{DbOptions, DB};
use crate::index::vector::engine::ann::VectorIndexEngine;
use crate::index::vector::engine::diskann::{codec, DiskAnn};
use crate::index::vector::index::{VectorIndex, LIVE_EPOCH};
use crate::index::vector::merge_workers::VectorMergeWorkers;
use crate::index::vector::store::{KvNodeStore, NodeId};

/// Past anything a correct run waits for.
const DEADLINE: Duration = Duration::from_secs(60);

/// What the store does to a read of a merge's transaction.
const PASS: u8 = 0;
/// Holds the reading thread until [`Gate::release`] or the database's
/// closing.
const HOLD: u8 = 1;
const FAIL: u8 = 2;
/// Fails the reads of the threads helping the merge's own thread, which waits
/// until one of them has.
const FAIL_HELPERS: u8 = 3;
/// As [`FAIL_HELPERS`], with a panic.
const PANIC_HELPERS: u8 = 4;
/// Notes where each reading thread runs, the merge's own thread waiting until
/// a helper has read.
const PLACED: u8 = 5;

/// Where the OS runs the calling thread.
#[derive(Debug, Clone)]
struct Where {
    /// It is the merge's own thread.
    owner: bool,
    cpus: workers::topology::CpuSet,
    /// `sched_getscheduler`'s policy and the nice value.
    policy: i64,
    nice: i64,
}

/// The calling thread's place, as Linux reports it.
fn place_of_this_thread(owner: bool) -> Where {
    let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap_or_default();
    // The command name may hold spaces; the fields after it do not, the first
    // of them being the third of the line.
    let fields: Vec<&str> = stat
        .rsplit_once(") ")
        .map_or("", |(_, rest)| rest)
        .split(' ')
        .collect();
    let field = |at: usize| fields.get(at - 3).and_then(|field| field.parse().ok());
    Where {
        owner,
        cpus: workers::current_affinity().unwrap_or_default(),
        policy: field(41).unwrap_or(-1),
        nice: field(19).unwrap_or(-100),
    }
}

#[derive(Default)]
struct Gate {
    reads: AtomicU8,
    /// A merge's read is being held.
    reached: Event,
    release: Event,
    /// The database's closing signal, which also releases a held read.
    closing: regolith::sync::OnceCell<Arc<Event>>,
    /// The step to hold the merge at until the database is closing.
    stop_at: regolith::sync::OnceCell<StopAt>,
    /// The pending nodes whose vectors the merge has read.
    planned: regolith::sync::Mutex<RapidHashSet<u64>>,
    /// The steps the merge began once the database was closing.
    late: AtomicUsize,
    /// The merge's own thread, the first of the merge to read.
    owner: regolith::sync::Mutex<Option<ThreadId>>,
    helper_struck: Event,
    /// Where each thread that read under [`PLACED`] ran.
    placed: regolith::sync::Mutex<RapidHashMap<ThreadId, Where>>,
    /// Holds the next blocking transaction before it opens.
    hold_open: AtomicBool,
    opening: Event,
    open: Event,
    /// Holds the merge's discard once the transaction is gone, while the
    /// thread still holds the store.
    hold_discard: AtomicBool,
    discarded: Event,
    finish: Event,
    closed: AtomicBool,
    committed: AtomicBool,
    /// The store and everything it holds have been dropped.
    gone: Event,
}

fn wait(event: &Event) {
    workers::block_on_timeout(event.wait(), DEADLINE).expect("never signalled");
}

impl Gate {
    async fn read(&self) -> Result<()> {
        let what = self.reads.load(Ordering::SeqCst);
        match what {
            HOLD => {
                self.reached.set();
                match self.closing.get() {
                    Some(closing) => {
                        let release = std::pin::pin!(self.release.wait());
                        let closing = std::pin::pin!(closing.wait());
                        select(release, closing).await;
                    }
                    None => self.release.wait().await,
                }
            }
            PLACED => {
                let this = std::thread::current().id();
                let owner = *self.owner.lock().await.get_or_insert(this) == this;
                let place = place_of_this_thread(owner);
                self.placed.lock().await.insert(this, place);
                if !owner {
                    self.helper_struck.set();
                }
            }
            FAIL => return Err(storage::Error::Other("injected read failure".into())),
            FAIL_HELPERS | PANIC_HELPERS => {
                let this = std::thread::current().id();
                let owner = *self.owner.lock().await.get_or_insert(this);
                if this != owner {
                    self.helper_struck.set();
                    assert_ne!(what, PANIC_HELPERS, "injected panic");
                    return Err(storage::Error::Other("injected read failure".into()));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Counts a step of the merge begun once the database is closing, and
    /// holds one the merge is to be stopped at until then.
    async fn step(&self, held: bool) {
        let closing = self.closing.get().expect("set before the step to stop at");
        if closing.is_set() {
            self.late.fetch_add(1, Ordering::SeqCst);
        } else if held {
            self.reached.set();
            closing.wait().await;
        }
    }

    /// The first read of a pending node's vector is the plan of its insert
    /// beginning.
    async fn node_read(&self, key: &[u8]) {
        let Some(stop) = self.stop_at.get().filter(|stop| stop.step == Step::Plan) else {
            return;
        };
        let Some((id, _)) = stop.pending.iter().find(|(_, node)| key.ends_with(node)) else {
            return;
        };
        if self.planned.lock().await.insert(*id) {
            self.step(true).await;
        }
    }

    /// A write of a graph record is an insert being linked, for a pending
    /// node's, else a patch.
    async fn record_write(&self, key: &[u8]) {
        let Some(stop) = self.stop_at.get() else {
            return;
        };
        let graph = stop.graph.as_slice();
        if !key.windows(graph.len()).any(|at| at == graph) {
            return;
        }
        let id = u64::from_be_bytes(*key.last_chunk().unwrap());
        let writes = if id > TRAINED {
            Step::Insert
        } else {
            Step::Patch
        };
        self.step(stop.step == writes).await;
    }

    /// A node read of a plan, which every thread of a merge makes.
    async fn planned_read(&self) -> Result<()> {
        let what = self.reads.load(Ordering::SeqCst);
        self.read().await?;
        if matches!(what, FAIL_HELPERS | PANIC_HELPERS | PLACED)
            && *self.owner.lock().await == Some(std::thread::current().id())
        {
            self.helper_struck.wait().await;
        }
        Ok(())
    }
}

/// A step of a merge a close can arrive at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// An insert's plan begins.
    Plan,
    /// An insert is linked.
    Insert,
    /// An existing node's record is patched.
    Patch,
}

/// The step a gate holds a merge at, and the keys that show it.
struct StopAt {
    step: Step,
    /// The store key of each pending node's vector, by id.
    pending: Vec<(u64, Vec<u8>)>,
    /// What a graph record's store key holds before its node's id.
    graph: Vec<u8>,
}

struct SetOnDrop(Arc<Gate>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.gone.set();
    }
}

struct GateStore {
    inner: RegolithStore,
    gate: Arc<Gate>,
    /// Dropped after `inner`.
    _gone: SetOnDrop,
}

impl GateStore {
    fn new(inner: RegolithStore, gate: &Arc<Gate>) -> Self {
        Self {
            inner,
            gate: gate.clone(),
            _gone: SetOnDrop(gate.clone()),
        }
    }

    fn txn(&self, inner: Box<dyn Txn>) -> Box<dyn Txn> {
        if inner.is_readonly() {
            return inner;
        }
        Box::new(GateTxn {
            inner,
            gate: self.gate.clone(),
        })
    }
}

impl Sealed for GateStore {}

#[async_trait]
impl Store for GateStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> Result<Box<dyn Txn>> {
        Ok(self.txn(self.inner.new_txn(readonly).await?))
    }

    async fn new_blocking_txn(&self) -> Result<Box<dyn Txn>> {
        if self.gate.hold_open.load(Ordering::SeqCst) {
            self.gate.opening.set();
            self.gate.open.wait().await;
        }
        Ok(self.txn(self.inner.new_blocking_txn().await?))
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> Result<()> {
        self.gate.closed.store(true, Ordering::SeqCst);
        self.inner.close().await
    }
}

struct GateTxn {
    inner: Box<dyn Txn>,
    gate: Arc<Gate>,
}

impl Sealed for GateTxn {}

#[async_trait]
impl Reader for GateTxn {
    async fn get(&self, key: &[u8]) -> Result<Option<bytes::Bytes>> {
        self.gate.node_read(key).await;
        self.gate.read().await?;
        self.inner.get(key).await
    }

    async fn get_parts(&self, key: &[u8], parts: &[u32]) -> Result<Option<bytes::Bytes>> {
        self.gate.node_read(key).await;
        self.gate.planned_read().await?;
        self.inner.get_parts(key, parts).await
    }

    async fn has(&self, key: &[u8]) -> Result<bool> {
        self.inner.has(key).await
    }

    async fn get_size(&self, key: &[u8]) -> Result<Option<usize>> {
        self.inner.get_size(key).await
    }

    async fn iterator(&self, opts: IterOptions) -> Result<Box<dyn Iterator>> {
        self.inner.iterator(opts).await
    }
}

#[async_trait]
impl Writer for GateTxn {
    async fn merge_shared(&self, key: &[u8], operand: &[u8]) -> Result<()> {
        self.inner.merge_shared(key, operand).await
    }

    async fn append_shared(
        &self,
        log: &AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> Result<()> {
        self.inner.append_shared(log, entry, once_key).await
    }

    async fn truncate_log_shared(
        &self,
        log: &AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> Result<()> {
        self.inner.truncate_log_shared(log, positions).await
    }

    async fn appended(&self, log: &AppendLog) -> Result<Vec<Vec<u8>>> {
        self.inner.appended(log).await
    }

    async fn set_shared(&self, key: &[u8], value: &[u8]) -> Result<()> {
        self.gate.record_write(key).await;
        self.inner.set_shared(key, value).await
    }

    async fn delete_shared(&self, key: &[u8]) -> Result<()> {
        self.inner.delete_shared(key).await
    }
}

#[async_trait]
impl Txn for GateTxn {
    async fn commit(self: Box<Self>) -> Result<()> {
        self.gate.committed.store(true, Ordering::SeqCst);
        self.inner.commit().await
    }

    fn set_savepoint(&mut self) -> Result<()> {
        self.inner.set_savepoint()
    }

    fn rollback_to_savepoint(&mut self) -> Result<()> {
        self.inner.rollback_to_savepoint()
    }

    fn release_savepoint(&mut self) -> Result<()> {
        self.inner.release_savepoint()
    }

    fn discard(self: Box<Self>) {
        self.inner.discard();
        if self.gate.hold_discard.load(Ordering::SeqCst) {
            self.gate.discarded.set();
            wait(&self.gate.finish);
        }
    }

    fn on_commit(&mut self, callback: OnCommit) -> Result<()> {
        self.inner.on_commit(callback)
    }

    fn on_abort(&mut self, callback: OnAbort) {
        self.inner.on_abort(callback)
    }

    fn before_commit(&mut self, callback: BeforeCommit) {
        self.inner.before_commit(callback)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn is_readonly(&self) -> bool {
        self.inner.is_readonly()
    }

    fn callback_count(&self) -> usize {
        self.inner.callback_count()
    }
}

fn vector(id: u64) -> [f32; 4] {
    [1.0, (id % 7) as f32, (id % 11) as f32, (id % 13) as f32]
}

/// A database over `store` whose merges run on `threads` threads, with one
/// trained DiskANN index that has inserts pending.
struct Backlog {
    db: Arc<DB>,
    collection: Collection,
    index: Arc<VectorIndex>,
    gate: Arc<Gate>,
}

const COLLECTION: &str = "ThreadProbe";

/// The nodes a [`backlog`] trains and merges before what it leaves pending.
const TRAINED: u64 = 300;

/// What is pending of a [`backlog`] beside its [`TRAINED`] nodes.
#[derive(Debug, Clone, Copy)]
enum Pending {
    /// This many new inserts.
    Inserts(u64),
    /// Deletes of this many nodes, enough of them to be consolidated.
    Deletes(u64),
}

async fn backlog(store: RegolithStore, threads: usize, pool: Option<workers::Pool>) -> Backlog {
    backlog_of(store, threads, pool, Pending::Inserts(100)).await
}

async fn backlog_of(
    store: RegolithStore,
    threads: usize,
    pool: Option<workers::Pool>,
    pending: Pending,
) -> Backlog {
    let gate = Arc::new(Gate::default());
    let mut options = DbOptions::default().with_vector_merge_workers(VectorMergeWorkers::Count(
        NonZeroUsize::new(threads).unwrap(),
    ));
    if let Some(pool) = pool {
        options = options.with_pool(pool);
    }
    let db = Arc::new(DB::with_options(GateStore::new(store, &gate), options).unwrap());
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type ThreadProbe { embedding: [Float32!] @index(name: \"by_embedding\", \
         vector: {dimensions: 4, diskann: {R: 8, m: 2}}) }",
    )
    .await
    .unwrap();
    let collection = db.get_collection(COLLECTION).unwrap().unwrap();
    let desc = collection.get_indexes()[0].clone();
    let index = VectorIndex::try_new(collection.resolved_root_id(), desc.clone())
        .unwrap()
        .with_code_caches(db.vector_codes());

    let txn = db.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        let store = KvNodeStore::new(
            &mut data,
            collection.resolved_root_id(),
            desc.id,
            LIVE_EPOCH,
        );
        let mut graph = DiskAnn::try_new(store, Metric::Cosine, index.diskann_params(), 7).unwrap();
        for id in 1..=TRAINED {
            graph.insert(NodeId(id), &vector(id)).await.unwrap();
        }
        graph.build().await.unwrap();
        match pending {
            Pending::Inserts(count) => {
                for id in TRAINED + 1..=TRAINED + count {
                    graph.insert(NodeId(id), &vector(id)).await.unwrap();
                }
            }
            Pending::Deletes(count) => {
                for id in 1..=count {
                    assert!(graph.delete(NodeId(id)).await.unwrap());
                }
            }
        }
    }
    txn.commit().await.unwrap();
    gate.committed.store(false, Ordering::SeqCst);
    Backlog {
        db,
        collection,
        index: Arc::new(index),
        gate,
    }
}

/// One merge of the sweep, and the reason it was counted a failure under.
async fn merge(
    db: Arc<DB>,
    collection: Collection,
    index: Arc<VectorIndex>,
) -> Option<&'static str> {
    let desc = &collection.get_indexes()[0];
    db.merge_diskann(collection.name(), &collection, desc, &index)
        .await
}

/// How many pending entries a merge of `backlog` would still take.
async fn pending(backlog: &Backlog) -> usize {
    let txn = backlog.db.new_txn(true).await.unwrap();
    let plan = {
        let mut data = txn.datastore().unwrap();
        backlog.index.merge_plan(&mut data).await.unwrap()
    };
    txn.discard().unwrap();
    plan.map_or(0, |plan| plan.pending.len())
}

impl Backlog {
    fn merge(&self) -> impl Future<Output = Option<&'static str>> {
        merge(self.db.clone(), self.collection.clone(), self.index.clone())
    }
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_close_waits_until_no_merge_thread_holds_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    workers::block_on(async {
        let backlog = backlog(RegolithStore::open(path).unwrap(), 4, None).await;
        let gate = backlog.gate.clone();
        gate.reads.store(HOLD, Ordering::SeqCst);
        gate.hold_discard.store(true, Ordering::SeqCst);

        let merging = std::pin::pin!(backlog.merge());
        let reached = std::pin::pin!(gate.reached.wait());
        let Either::Left((_, merging)) = select(reached, merging).await else {
            panic!("the merge ended before it read");
        };
        let db = backlog.db.clone();
        let mut closing = Box::pin(db.close_without_compaction());
        assert!(closing.as_mut().now_or_never().is_none());
        assert!(
            !gate.closed.load(Ordering::SeqCst),
            "the store closed under a running merge"
        );

        gate.release.set();
        wait(&gate.discarded);
        assert!(closing.as_mut().now_or_never().is_none());
        assert!(
            !gate.closed.load(Ordering::SeqCst),
            "the store closed while a merge thread held it"
        );
        gate.finish.set();

        let (closed, merged) = workers::timeout(DEADLINE, futures::future::join(closing, merging))
            .await
            .expect("the close never ended");
        closed.unwrap();
        assert_eq!(merged, None, "a stopped merge is no failure");
        assert!(!gate.committed.load(Ordering::SeqCst));
        drop(db);
        drop(backlog);
        wait(&gate.gone);
        RegolithStore::open(path).expect("the store reopens at once");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_close_waits_for_a_merge_that_is_opening_its_transaction() {
    workers::block_on(async {
        let backlog = backlog(RegolithStore::in_memory().unwrap(), 4, None).await;
        let gate = backlog.gate.clone();
        gate.hold_open.store(true, Ordering::SeqCst);

        let merging = std::pin::pin!(backlog.merge());
        let opening = std::pin::pin!(gate.opening.wait());
        let Either::Left((_, merging)) = select(opening, merging).await else {
            panic!("the merge ended before it opened a transaction");
        };
        let db = backlog.db.clone();
        let mut closing = std::pin::pin!(db.close_without_compaction());
        assert!(closing.as_mut().now_or_never().is_none());
        assert!(
            !gate.closed.load(Ordering::SeqCst),
            "the store closed under a merge about to run"
        );

        gate.open.set();
        let (closed, merged) = workers::timeout(DEADLINE, futures::future::join(closing, merging))
            .await
            .expect("the close never ended");
        closed.unwrap();
        assert_eq!(merged, None);
        assert!(!gate.committed.load(Ordering::SeqCst));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_dropped_sweep_stops_its_merge_threads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    workers::block_on(async {
        let backlog = backlog(RegolithStore::open(path).unwrap(), 4, None).await;
        let gate = backlog.gate.clone();
        gate.reads.store(HOLD, Ordering::SeqCst);
        {
            let merging = std::pin::pin!(backlog.merge());
            let reached = std::pin::pin!(gate.reached.wait());
            let Either::Left(_) = select(reached, merging).await else {
                panic!("the merge ended before it read");
            };
        }
        gate.release.set();
        drop(backlog);
        wait(&gate.gone);
        assert!(
            !gate.committed.load(Ordering::SeqCst),
            "a merge nothing waits for committed"
        );
        RegolithStore::open(path).expect("the store reopens at once");
    })
    .unwrap()
}

/// A close stops a running merge at its next step, on each of its paths: its
/// threads begin no plan after the ones they are on, and it writes no graph
/// record after the one it is writing.
#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_close_stops_a_running_merge_at_its_next_step() {
    const THREADS: usize = 4;
    const PENDING: u64 = 400;
    workers::block_on(async {
        for (pending, step, most) in [
            (Pending::Inserts(PENDING), Step::Plan, THREADS),
            (Pending::Inserts(PENDING), Step::Insert, 0),
            (Pending::Inserts(PENDING), Step::Patch, 0),
            // Consolidation writes the records of the nodes that stay.
            (Pending::Deletes(80), Step::Patch, 0),
        ] {
            let held =
                backlog_of(RegolithStore::in_memory().unwrap(), THREADS, None, pending).await;
            let gate = held.gate.clone();
            assert!(gate.closing.set(held.db.merge_threads.closing()).is_ok());
            let (collection, index) = (
                held.collection.resolved_root_id(),
                held.collection.get_indexes()[0].id,
            );
            let node = |id| VectorIndexKey::node(collection, index, LIVE_EPOCH, id).bytes();
            let mut graph =
                VectorAuxKey::new(collection, index, LIVE_EPOCH, codec::GRAPH, b"").bytes();
            graph.push(b'/');
            let stop_at = StopAt {
                step,
                pending: (TRAINED + 1..=TRAINED + PENDING)
                    .map(|id| (id, node(id)))
                    .collect(),
                graph,
            };
            assert!(gate.stop_at.set(stop_at).is_ok());

            let merging = std::pin::pin!(held.merge());
            let reached = std::pin::pin!(gate.reached.wait());
            let Either::Left((_, merging)) = select(reached, merging).await else {
                panic!("{pending:?}: the merge ended before its {step:?}");
            };
            let closing = held.db.close_without_compaction();
            let (closed, merged) =
                workers::timeout(DEADLINE, futures::future::join(closing, merging))
                    .await
                    .expect("the close never ended");
            closed.unwrap();
            assert_eq!(merged, None, "a stopped merge is no failure");
            assert!(!gate.committed.load(Ordering::SeqCst));
            let late = gate.late.load(Ordering::SeqCst);
            assert!(
                late <= most,
                "{pending:?}: {late} steps begun once closing, held at a {step:?}"
            );
        }
    })
    .unwrap()
}

/// The names of the threads of the process's default pool, as Linux cuts them.
#[cfg(target_os = "linux")]
fn default_pool_threads() -> Vec<String> {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
        .filter(|name| name.starts_with("defra-default"))
        .collect()
}

/// A database closes on the pool it was given, from off a worker, without
/// starting the default pool, whether or not a merge is running: that pool
/// would live as long as the process.
#[test]
#[cfg(target_os = "linux")]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_close_starts_no_pool_beside_the_database_s_own() {
    // It runs in a process of its own: other tests start the default pool.
    const ALONE: &str = "DEFRA_TEST_ALONE";
    let test = concat!(
        module_path!(),
        "::a_close_starts_no_pool_beside_the_database_s_own"
    );
    if std::env::var_os(ALONE).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([test.split_once("::").unwrap().1, "--exact", "--nocapture"])
            .env(ALONE, "1")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && output.contains("1 passed"),
            "{output}{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    for running in [false, true] {
        let pool = workers::Pool::start(workers::Config::unplaced(2)).unwrap();
        let close = async {
            let backlog = backlog(RegolithStore::in_memory().unwrap(), 4, Some(pool.clone())).await;
            let gate = backlog.gate.clone();
            assert_eq!(default_pool_threads(), [""; 0], "before the close");
            if running {
                assert!(gate.closing.set(backlog.db.merge_threads.closing()).is_ok());
                gate.reads.store(HOLD, Ordering::SeqCst);
                let merging = std::pin::pin!(backlog.merge());
                let reached = std::pin::pin!(gate.reached.wait());
                let Either::Left((_, merging)) = select(reached, merging).await else {
                    panic!("the merge ended before it read");
                };
                let (closed, merged) = futures::future::join(backlog.db.close(), merging).await;
                closed.unwrap();
                assert_eq!(merged, None);
            } else {
                backlog.db.close().await.unwrap();
            }
            assert_eq!(default_pool_threads(), [""; 0], "merge running: {running}");
        };
        workers::block_on_timeout(close, DEADLINE).expect("the close never ended");
        pool.shutdown_blocking().unwrap();
    }
}

/// A database dropped without a close while a merge runs leaves its store free
/// to open once the drop returns, with the merge on the sweep's worker or on
/// threads. A held read on a merge thread is released by the drop itself.
#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_database_dropped_under_a_merge_reopens_at_once() {
    for threads in [1, 4] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        workers::block_on(async {
            let backlog = backlog(RegolithStore::open(path).unwrap(), threads, None).await;
            let gate = backlog.gate.clone();
            assert!(gate.closing.set(backlog.db.merge_threads.closing()).is_ok());
            gate.reads.store(HOLD, Ordering::SeqCst);
            {
                let merging = std::pin::pin!(backlog.merge());
                let reached = std::pin::pin!(gate.reached.wait());
                let Either::Left(_) = select(reached, merging).await else {
                    panic!("the merge ended before it read");
                };
            }
            drop(backlog);
            let reopened = RegolithStore::open(path).map(drop);
            gate.release.set();
            wait(&gate.gone);
            reopened.unwrap_or_else(|error| panic!("{threads} threads: {error}"));
            assert!(!gate.committed.load(Ordering::SeqCst));
        })
        .unwrap();
    }
}

/// A merge whose reads `fault` fails is counted as failed and leaves its
/// backlog, and the next merge takes it in.
fn fails_and_recovers(fault: u8) {
    workers::block_on(async {
        let backlog = backlog(RegolithStore::in_memory().unwrap(), 4, None).await;
        let before = pending(&backlog).await;
        backlog.gate.reads.store(fault, Ordering::SeqCst);

        let reason = workers::timeout(DEADLINE, backlog.merge())
            .await
            .expect("the merge hung");

        assert_eq!(reason, Some("failed"));
        backlog.gate.reads.store(PASS, Ordering::SeqCst);
        assert_eq!(pending(&backlog).await, before);
        assert_eq!(backlog.merge().await, None);
        assert_eq!(pending(&backlog).await, 0);
        backlog.db.close().await.unwrap();
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_read_error_on_a_merge_thread_fails_the_merge() {
    fails_and_recovers(FAIL);
    fails_and_recovers(FAIL_HELPERS);
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_panic_on_a_merge_thread_fails_the_merge() {
    fails_and_recovers(PANIC_HELPERS);
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_read_error_is_the_same_failure_on_any_thread_count() {
    workers::block_on(async {
        let mut errors = Vec::new();
        for threads in [1, 4] {
            let backlog = backlog(RegolithStore::in_memory().unwrap(), threads, None).await;
            backlog.gate.reads.store(FAIL, Ordering::SeqCst);
            let index_id = backlog.collection.get_indexes()[0].id;
            let failed = backlog
                .db
                .merge_diskann_once(backlog.collection.collection_id(), index_id, &backlog.index)
                .await
                .expect_err("the merge failed");
            errors.push(failed.error.to_string());
        }
        assert_eq!(errors[0], errors[1]);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn the_sweep_s_worker_stays_free_while_its_merge_reads() {
    let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap();
    workers::block_on(async {
        let backlog = backlog(RegolithStore::in_memory().unwrap(), 4, Some(pool.clone())).await;
        let gate = backlog.gate.clone();
        gate.reads.store(HOLD, Ordering::SeqCst);
        let (db, collection, index) = (
            backlog.db.clone(),
            backlog.collection.clone(),
            backlog.index.clone(),
        );
        let merging = pool
            .submit(workers::Target::Worker(0), move || {
                merge(db, collection, index)
            })
            .await
            .unwrap();
        wait(&gate.reached);

        let other = pool
            .submit(workers::Target::Worker(0), || async {})
            .await
            .unwrap();
        let ran = workers::timeout(DEADLINE / 4, other).await;

        gate.release.set();
        ran.expect("the merge holds its worker").unwrap();
        assert_eq!(merging.await.unwrap(), None);
        assert!(gate.committed.load(Ordering::SeqCst));
        backlog.db.close().await.unwrap();
    })
    .unwrap()
}

/// A merge started by a worker pinned to one CPU runs neither only there nor
/// at the worker's real-time policy: its threads may run on every CPU the pool
/// holds, at nice 10.
#[test]
#[cfg(target_os = "linux")]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn merge_threads_run_on_every_cpu_of_the_pool_below_its_workers() {
    let allowed = workers::current_affinity().unwrap();
    if allowed.len() < 4 {
        println!("SKIPPED: needs 4 CPUs to have two spare, has {allowed}");
        return;
    }
    let pool = workers::Pool::start(storage::with_worker_io(workers::Config {
        workers: workers::Workers::Count(2),
        placement: workers::Placement::Spread,
        ..workers::Config::default()
    }))
    .unwrap();
    let report = pool.report();
    println!("workers: {report}");
    // The pool's CPUs: its workers' and those its periodic jobs take, one
    // NUMA node after another.
    let mut held = {
        let pool = pool.clone();
        let placements = allowed.len();
        std::thread::spawn(move || {
            let mut spare = workers::topology::CpuSet::new();
            for _ in 0..placements {
                pool.place_current_thread(workers::ThreadClass::Periodic);
                spare.union_with(&workers::current_affinity().unwrap());
            }
            spare
        })
        .join()
        .unwrap()
    };
    for worker in &report.workers {
        let granted = &worker.placement.pinning.granted;
        if let Ok(cpus) = workers::topology::CpuSet::parse(granted.trim_start_matches("CPUs ")) {
            held.union_with(&cpus);
        }
    }
    workers::block_on(async {
        let backlog = backlog(RegolithStore::in_memory().unwrap(), 4, Some(pool.clone())).await;
        let gate = backlog.gate.clone();
        gate.reads.store(PLACED, Ordering::SeqCst);
        let (db, collection, index) = (
            backlog.db.clone(),
            backlog.collection.clone(),
            backlog.index.clone(),
        );
        let merging = pool
            .submit(workers::Target::Worker(0), move || {
                merge(db, collection, index)
            })
            .await
            .unwrap();
        let merged = workers::timeout(DEADLINE, merging)
            .await
            .expect("the merge hung");
        assert_eq!(merged.unwrap(), None);

        let placed: Vec<Where> = gate.placed.lock().await.values().cloned().collect();
        println!("pool CPUs {held}; merge threads: {placed:?}");
        assert!(placed.iter().any(|place| place.owner));
        assert!(placed.iter().any(|place| !place.owner), "no helper read");
        for place in placed {
            assert_eq!(place.cpus, held, "{place:?}");
            // SCHED_OTHER, at the index merge class's nice value.
            assert_eq!((place.policy, place.nice), (0, 10), "{place:?}");
        }
        backlog.db.close().await.unwrap();
    })
    .unwrap();
    pool.shutdown_blocking().unwrap();
}
