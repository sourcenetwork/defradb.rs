//! The compiled-query store of one database: its `sagax` runtime and the task that runs the
//! runtime's background jobs.
//!
//! Invariants: one store per database; every collection the database has is registered in one
//! call before the first job runs, so the on-disk cache recovered at start is not discarded by a
//! later layout change, and every collection added or changed later is registered as it is
//! published; the cache is read back before `start` returns, so the first query finds
//! it; jobs run on the pool's blocking threads when the database has a pool,
//! never on a database worker; the cache keys derive from the store's at-rest key and are never
//! printed.

mod sharing;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures::future::{select, Either};
use query::sagax_bridge::{CompiledQueryStats, SagaxConfig, SagaxRuntime};
use regolith::sync::{Event, Notify};
use schema::CollectionVersion;
pub use sharing::{PeerInbox, SharingEnds, SHARING_CAPACITY};
use storage::corekv::Store;
use workers::{spawn_background, Pool};

use crate::collection::epoch::EpochedCollections;
use crate::collection::{Collection, CollectionMap};
use crate::database::DB;
use crate::error::{Error, Result};

/// The smallest on-disk limit the compiled-query cache accepts.
pub const MIN_CACHE_BYTES: u64 = 16 * 1024 * 1024;

/// The on-disk limit when none is given.
pub const DEFAULT_CACHE_BYTES: u64 = query::sagax_bridge::DEFAULT_MAX_DISK_BYTES;

/// The memory limit of a node on the embedded store profile.
pub const EMBEDDED_MEMORY_BYTES: u64 = 4 * 1024 * 1024;

/// The directory inside a store's directory that holds its compiled queries.
pub const CACHE_DIR_NAME: &str = "compiled-queries";

/// Where the compiled queries of the store at `store_dir` are kept.
pub fn cache_dir_in(store_dir: &Path) -> PathBuf {
    store_dir.join(CACHE_DIR_NAME)
}

const SIGNING_INFO: &[u8] = b"defradb compiled queries: signing v1";
const ENCRYPTION_INFO: &[u8] = b"defradb compiled queries: encryption v1";

/// How a database's compiled queries are stored.
#[derive(Clone, Default)]
pub struct CompiledQueryOptions {
    /// Directory for the on-disk cache; `None` keeps compiled queries in memory.
    pub cache_dir: Option<PathBuf>,
    /// On-disk limit in bytes; `None` is [`DEFAULT_CACHE_BYTES`].
    pub cache_bytes: Option<u64>,
    /// The store's at-rest key, when it has one: the cache's signing and
    /// encryption keys are derived from it.
    pub at_rest_key: Option<[u8; 32]>,
    /// In-memory limit in bytes; `None` keeps the runtime's default.
    pub memory_bytes: Option<u64>,
    /// Whether the node may tell its peers the shapes it compiled and prepare those they tell.
    pub sharing: bool,
}

impl CompiledQueryOptions {
    /// These options with sharing on or off.
    pub fn with_sharing(mut self, sharing: bool) -> Self {
        self.sharing = sharing;
        self
    }

    /// Refuses an on-disk limit under [`MIN_CACHE_BYTES`], before anything is opened.
    pub fn validate(&self) -> Result<()> {
        if self.cache_dir.is_some()
            && self
                .cache_bytes
                .is_some_and(|bytes| bytes < MIN_CACHE_BYTES)
        {
            return Err(Error::CompiledQueryCacheTooSmall);
        }
        Ok(())
    }

    /// The options of a node whose store is at `store_dir` (`None` for a memory store). A node on the
    /// embedded profile keeps the smallest limits unless the caller set a size.
    pub fn for_store(
        store_dir: Option<&Path>,
        cache_bytes: Option<u64>,
        at_rest_key: Option<[u8; 32]>,
        embedded: bool,
    ) -> Self {
        let cache_dir = store_dir.map(cache_dir_in);
        let cache_bytes = match (cache_bytes, embedded, &cache_dir) {
            (None, true, Some(_)) => Some(MIN_CACHE_BYTES),
            (given, _, _) => given,
        };
        Self {
            cache_dir,
            cache_bytes,
            at_rest_key,
            memory_bytes: embedded.then_some(EMBEDDED_MEMORY_BYTES),
            sharing: false,
        }
    }
}

impl std::fmt::Debug for CompiledQueryOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledQueryOptions")
            .field("cache_dir", &self.cache_dir)
            .field("cache_bytes", &self.cache_bytes)
            .field("memory_bytes", &self.memory_bytes)
            .field("sharing", &self.sharing)
            .field(
                "at_rest_key",
                &format_args!(
                    "{}",
                    if self.at_rest_key.is_some() {
                        "Some(..)"
                    } else {
                        "None"
                    }
                ),
            )
            .finish()
    }
}

/// Tracks compiled-query jobs currently handed to `Pool::spawn_blocking`,
/// independently of whether the async `run_jobs` daemon survives.
#[derive(Debug, Default)]
struct InFlightBlocking {
    active: AtomicUsize,
    drained: Notify,
}

impl InFlightBlocking {
    fn enter(self: &Arc<Self>) -> BlockingGuard {
        self.active.fetch_add(1, Ordering::SeqCst);
        BlockingGuard {
            tracker: Arc::clone(self),
        }
    }

    async fn wait_drained(&self) {
        loop {
            let notified = self.drained.notified();
            if self.active.load(Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }
}

struct BlockingGuard {
    tracker: Arc<InFlightBlocking>,
}

impl Drop for BlockingGuard {
    fn drop(&mut self) {
        if self.tracker.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.tracker.drained.notify_waiters();
        }
    }
}

/// Runs one blocking round while holding an [`InFlightBlocking`] guard.
///
/// Field order (`round` before `_guard`) and local binding order inside [`Self::run`]
/// (`_guard` before `round`) are both load-bearing: whether `run` returns
/// normally, panics, or the job is dropped without running, `round` (and its
/// `Arc<SagaxRuntime>`) always drops before `_guard` signals completion.
struct BlockingRound {
    round: PeerInbox,
    stop: Arc<Event>,
    _guard: BlockingGuard,
}

impl BlockingRound {
    fn run(self) -> bool {
        let Self {
            _guard,
            stop,
            round,
        } = self;
        round.round_until(&stop)
    }
}

/// The background job runner of a [`CompiledQueries`] instance.
///
/// Stopping it asks the runner to exit after at most the single blocking job already in flight;
/// [`shutdown`](Self::shutdown) waits until that job has dropped its [`SagaxRuntime`] handle and
/// the runner task has ended, even if the worker pool stopped first and dropped the async runner.
/// Dropping it signals stop without waiting, so a drop on a worker thread never stalls.
#[derive(Debug)]
pub struct CompiledQueryTask {
    stop: Arc<Event>,
    in_flight: Arc<InFlightBlocking>,
    runner: Option<crate::Background>,
}

impl CompiledQueryTask {
    /// Signals the job runner to stop after at most the job already in flight, without waiting.
    pub fn stop(&self) {
        self.stop.set();
    }

    /// Signals stop and waits until both the job task has ended and any in-flight blocking job has
    /// dropped its runtime handle (even if the worker pool stopped first).
    pub async fn shutdown(mut self) {
        self.stop.set();
        if let Some(runner) = self.runner.take() {
            let _ = runner.await;
        }
        self.in_flight.wait_drained().await;
    }
}

impl Drop for CompiledQueryTask {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A database's compiled-query runtime and the task that runs its jobs; dropping it signals the
/// task to stop without waiting, and [`shutdown`](Self::shutdown) waits for any in-flight job to
/// release the runtime.
pub struct CompiledQueries {
    runtime: Arc<SagaxRuntime>,
    task: Option<CompiledQueryTask>,
    inbox: PeerInbox,
    sharing: bool,
}

impl CompiledQueries {
    /// Opens the cache, registers every collection the database has now, reads the cache back from
    /// disk, and starts the job task.
    pub async fn start<S>(database: &Arc<DB<S>>, options: CompiledQueryOptions) -> Result<Self>
    where
        S: Store + 'static,
    {
        options.validate()?;
        let (integrity_key, plan_encryption_key) = match &options.at_rest_key {
            Some(key) => (
                Some(crypto::derive_subkey(key, SIGNING_INFO).map_err(Error::CompiledQueryKey)?),
                Some(crypto::derive_subkey(key, ENCRYPTION_INFO).map_err(Error::CompiledQueryKey)?),
            ),
            None => (None, None),
        };
        if let Some(dir) = &options.cache_dir {
            std::fs::create_dir_all(dir).map_err(Error::CompiledQueryCacheDir)?;
        }
        let runtime = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                cache_dir: options.cache_dir,
                max_disk_bytes: options.cache_bytes.unwrap_or(DEFAULT_CACHE_BYTES),
                max_memory_bytes: options
                    .memory_bytes
                    .unwrap_or(SagaxConfig::default().max_memory_bytes),
                integrity_key,
                plan_encryption_key,
                ..SagaxConfig::default()
            })
            .map_err(Error::QueryBoundary)?,
        );

        register_all(&database.collections, &runtime);

        let followed = Arc::downgrade(&runtime);
        database.collections.set_on_change(Arc::new(move |map| {
            if let Some(runtime) = followed.upgrade() {
                runtime.register(versions_of(map));
            }
        }));

        let wake = Arc::new(Notify::new());
        let waker = wake.clone();
        runtime.set_job_waker(Arc::new(move || waker.notify_one()));
        let pool = database.pool().cloned();
        let known = Arc::downgrade(&database.collections);
        let inbox = PeerInbox::registering(
            runtime.clone(),
            wake.clone(),
            Arc::new(move |runtime| {
                if let Some(collections) = known.upgrade() {
                    register_all(&collections, runtime);
                }
            }),
        );
        let stop = Arc::new(Event::new());
        let in_flight = Arc::new(InFlightBlocking::default());
        while run_round(&runtime, &inbox, pool.as_ref(), &stop, &in_flight)
            .await
            .map_err(Error::CompiledQueryRecovery)?
        {}
        let task_inbox = inbox.clone();
        let task_runtime = runtime.clone();
        let task_wake = wake.clone();
        let task_stop = Arc::clone(&stop);
        let task_in_flight = Arc::clone(&in_flight);
        let runner = spawn_background(database.pool(), "compiled-queries", move || {
            run_jobs(
                task_runtime,
                task_inbox,
                task_wake,
                task_stop,
                task_in_flight,
                pool,
            )
        });
        wake.notify_one();
        Ok(Self {
            runtime,
            task: Some(CompiledQueryTask {
                stop,
                in_flight,
                runner: Some(runner.into()),
            }),
            inbox,
            sharing: options.sharing,
        })
    }

    /// Starts telling peers the shapes this node compiles and takes the ends the network edge
    /// serves, or `None` when sharing is off. A later call replaces the earlier ends.
    pub fn share(&self) -> Option<SharingEnds> {
        if !self.sharing {
            return None;
        }
        let (sender, outbox) = p2p::rt::mpsc::channel(SHARING_CAPACITY);
        self.runtime
            .set_share_sink(Arc::new(move |message| sender.try_send(message).is_ok()));
        Some(SharingEnds {
            outbox,
            inbox: self.inbox.clone(),
            runtime: self.runtime.clone(),
        })
    }

    /// Hands the job task to the caller, which stops and awaits it, and keeps the runtime for its
    /// stats.
    pub fn into_task(mut self) -> (Arc<SagaxRuntime>, Option<CompiledQueryTask>) {
        (self.runtime.clone(), self.task.take())
    }

    /// The runtime to hand to a query runner.
    pub fn runtime(&self) -> &Arc<SagaxRuntime> {
        &self.runtime
    }

    /// Signals the job task to stop without waiting; a later call and the drop do nothing more.
    pub fn stop(&self) {
        if let Some(task) = &self.task {
            task.stop();
        }
    }

    /// Signals the job task to stop and waits until any in-flight blocking job has dropped its
    /// runtime handle and the task has ended.
    pub async fn shutdown(mut self) {
        if let Some(task) = self.task.take() {
            task.shutdown().await;
        }
    }

    /// What the compiled queries have done since the store started.
    pub fn stats(&self) -> CompiledQueryStats {
        self.runtime.stats()
    }
}

impl Drop for CompiledQueries {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Registers every collection `database` has with `runtime` in one call.
fn register_all(collections: &EpochedCollections, runtime: &SagaxRuntime) {
    runtime.register(collections.peek(versions_of));
}

/// The versions a query's `get_collection` returns for the collections in `map`, in a fixed
/// order so ids match across starts. Registration at start and on every change calls this.
fn versions_of(map: &CollectionMap) -> Vec<Arc<CollectionVersion>> {
    let mut versions: Vec<_> = map
        .names()
        .filter_map(|name| map.get(name).map(Collection::schema_for_queries))
        .collect();
    versions.sort_by(|a, b| a.version_id.cmp(&b.version_id));
    versions
}

/// Runs local jobs until none wait or `stop` is set, then prepares at most one plan a peer told;
/// `false` when stopped or when none waited. On the pool's blocking threads when the database has
/// a pool, so no database worker blocks.
async fn run_round(
    runtime: &SagaxRuntime,
    inbox: &PeerInbox,
    pool: Option<&Pool>,
    stop: &Arc<Event>,
    in_flight: &Arc<InFlightBlocking>,
) -> workers::Result<bool> {
    if stop.is_set() {
        return Ok(false);
    }
    match pool {
        Some(pool) => {
            let job = BlockingRound {
                round: inbox.clone(),
                stop: Arc::clone(stop),
                _guard: in_flight.enter(),
            };
            let completion = {
                let submit = std::pin::pin!(pool.spawn_blocking(move || job.run()));
                let stopped = std::pin::pin!(stop.wait());
                match select(stopped, submit).await {
                    Either::Left(_) => return Ok(false),
                    Either::Right((result, _)) => result?,
                }
            };
            // The closure is queued or running on a blocking thread holding `BlockingRound`
            // (`PeerInbox` -> `Arc<SagaxRuntime>`); always await it so the thread drops the
            // runtime before this task ends.
            completion.await
        }
        None => {
            while !stop.is_set() && runtime.run_job() {
                workers::yield_now().await;
            }
            if stop.is_set() {
                return Ok(false);
            }
            let more = inbox.accept_next();
            if more && !stop.is_set() {
                workers::yield_now().await;
            }
            Ok(more)
        }
    }
}

/// Runs the runtime's jobs each time it is woken, then the plans peers told, one at a time and
/// only once no local job waits; a wake that lands mid-drain is kept as a permit. Exits once
/// `stop` is set, after any in-flight blocking job has dropped its runtime handle.
async fn run_jobs(
    runtime: Arc<SagaxRuntime>,
    inbox: PeerInbox,
    wake: Arc<Notify>,
    stop: Arc<Event>,
    in_flight: Arc<InFlightBlocking>,
    pool: Option<Pool>,
) {
    loop {
        if stop.is_set() {
            return;
        }
        let stopped = std::pin::pin!(stop.wait());
        let woken = std::pin::pin!(wake.notified());
        if matches!(select(stopped, woken).await, Either::Left(_)) {
            return;
        }
        while !stop.is_set() {
            match run_round(&runtime, &inbox, pool.as_ref(), &stop, &in_flight).await {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    tracing::warn!(%error, "compiled query jobs stopped");
                    return;
                }
            }
        }
    }
}
