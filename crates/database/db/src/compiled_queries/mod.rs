//! The compiled-query store of one database: its `sagax` runtime and the task that runs the
//! runtime's background jobs.
//!
//! Invariants: one store per database; every collection the database has is registered in one
//! call before the first job runs, so the on-disk cache recovered at start is not discarded by a
//! later layout change, and every collection added or changed later is registered as it is
//! published; the cache is read back before `start` returns, so the first query finds
//! it; jobs run on the pool's blocking threads when the database has a pool,
//! never on a database worker; the cache keys derive from the store's at-rest key and are never
//! printed; stopping the job task waits for the round a blocking thread still runs, and a round
//! takes no job once the stop began; a gate the database was built with holds each round with a
//! blocking thread, after the recovery drain, until the stop begins, so a test can hold one in
//! flight across a shutdown; a browser has no such thread and runs every round at once.

pub mod gate;
mod job_task;
mod sharing;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub use gate::{CompiledQueryGate, CompiledQueryGateWait, QueryGateStop};
pub use job_task::JobTask;
use query::sagax_bridge::{CompiledQueryStats, SagaxConfig, SagaxRuntime};
use regolith::sync::Notify;
use schema::CollectionVersion;
pub use sharing::{PeerInbox, SharingEnds, SharingOutbox, SHARING_CAPACITY};
use workers::{spawn_background, Pool};

use crate::collection::epoch::EpochedCollections;
use crate::collection::{Collection, CollectionMap};
use crate::database::DB;
use crate::error::{Error, Result};
use job_task::Rounds;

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
    /// Holds each round after the recovery drain before it runs, on the blocking thread that runs
    /// it, and each write a round makes to the cache's files; `None` holds nothing. A browser's
    /// round has no blocking thread to hold.
    pub query_gate: Option<Arc<dyn CompiledQueryGate>>,
    /// How long a round or a write waits at `query_gate`, in place of `QUERY_ROUND_WAIT`. The wait
    /// runs from when it reaches the gate, not from when a stop begins, so it must exceed the setup
    /// a test does before it stops the node.
    pub query_gate_wait: Option<std::time::Duration>,
}

impl CompiledQueryOptions {
    /// These options with sharing on or off.
    pub fn with_sharing(mut self, sharing: bool) -> Self {
        self.sharing = sharing;
        self
    }

    /// These options with `query_gate` holding each round before it runs.
    pub fn with_query_gate(mut self, query_gate: Arc<dyn CompiledQueryGate>) -> Self {
        self.query_gate = Some(query_gate);
        self
    }

    /// These options waiting `wait` at `query_gate`.
    pub fn with_query_gate_wait(mut self, wait: std::time::Duration) -> Self {
        self.query_gate_wait = Some(wait);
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
            query_gate: None,
            query_gate_wait: None,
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
                "query_gate",
                &format_args!(
                    "{}",
                    if self.query_gate.is_some() {
                        "Some(..)"
                    } else {
                        "None"
                    }
                ),
            )
            .field("query_gate_wait", &self.query_gate_wait)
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

/// A database's compiled-query runtime and the task that runs its jobs; dropping it stops the task.
pub struct CompiledQueries {
    runtime: Arc<SagaxRuntime>,
    runner: Option<JobTask>,
    rounds: Arc<Rounds>,
    inbox: PeerInbox,
    sharing: bool,
}

impl CompiledQueries {
    /// Opens the cache, registers every collection the database has now, reads the cache back from
    /// disk, and starts the job task.
    pub async fn start(database: &Arc<DB>, options: CompiledQueryOptions) -> Result<Self> {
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
        // Without a pool a job runs on a worker, which cannot wait at a gate.
        #[cfg(not(target_family = "wasm"))]
        let gated_files = options
            .query_gate
            .clone()
            .filter(|_| database.pool().is_some())
            .map(|gate| {
                Arc::new(gate::GatedFiles {
                    gate,
                    database: Arc::downgrade(database),
                    armed: AtomicBool::new(false),
                    limit: options.query_gate_wait.unwrap_or(QUERY_ROUND_WAIT),
                })
            });
        #[cfg(not(target_family = "wasm"))]
        let file_ops = gated_files
            .clone()
            .map(|files| files as Arc<dyn sagax::FileOps>);
        #[cfg(target_family = "wasm")]
        let file_ops = None;
        let runtime = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                cache_dir: options.cache_dir,
                max_disk_bytes: options.cache_bytes.unwrap_or(DEFAULT_CACHE_BYTES),
                max_memory_bytes: options
                    .memory_bytes
                    .unwrap_or(SagaxConfig::default().max_memory_bytes),
                integrity_key,
                plan_encryption_key,
                file_ops,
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
        let rounds = Rounds::new();
        let query_gate = options.query_gate;
        let wait = options.query_gate_wait;
        // The recovery drain is not gated: `start` awaits it, so a held round would hang the build.
        while run_round(&runtime, &inbox, pool.as_ref(), &rounds, None, None)
            .await
            .map_err(Error::CompiledQueryRecovery)?
        {}
        #[cfg(not(target_family = "wasm"))]
        if let Some(files) = &gated_files {
            files.armed.store(true, Ordering::Release);
        }
        let task_inbox = inbox.clone();
        let task_runtime = runtime.clone();
        let task_wake = wake.clone();
        let task_rounds = rounds.clone();
        let task_gate = query_gate.clone();
        let runner = spawn_background(database.pool(), "compiled-queries", move || {
            run_jobs(
                task_runtime,
                task_inbox,
                task_wake,
                pool,
                task_rounds,
                task_gate,
                wait,
            )
        });
        wake.notify_one();
        Ok(Self {
            runtime,
            runner: Some(JobTask::new(runner.into(), rounds.clone())),
            rounds,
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
        let (sender, outbox) = regolith::sync::bounded(SHARING_CAPACITY);
        let open = Arc::new(AtomicBool::new(true));
        let sink_open = Arc::clone(&open);
        self.runtime.set_share_sink(Arc::new(move |message| {
            sink_open.load(Ordering::Acquire) && sender.try_send(message).is_ok()
        }));
        Some(SharingEnds {
            outbox: SharingOutbox::new(outbox, open),
            inbox: self.inbox.clone(),
            runtime: self.runtime.clone(),
        })
    }

    /// Hands the job task to the caller, which stops it, and keeps the runtime for its stats.
    pub fn into_task(mut self) -> (Arc<SagaxRuntime>, Option<JobTask>) {
        (self.runtime.clone(), self.runner.take())
    }

    /// The runtime to hand to a query runner.
    pub fn runtime(&self) -> &Arc<SagaxRuntime> {
        &self.runtime
    }

    /// Whether a round of jobs is out on a blocking thread.
    pub fn round_running(&self) -> bool {
        self.rounds.running()
    }

    /// Stops the job task; a later call and the drop do nothing more.
    pub fn stop(&self) {
        if let Some(runner) = &self.runner {
            runner.abort();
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
/// Collections that `sagax` can never execute (unresolved `policy_cid` with `policy == None`,
/// views, chunk collections, embedded-only) are kept out of the catalog, so a peer's plan never
/// names one. Collections with a resolved inline policy are registered so they can be compiled
/// locally behind `AccessGate`, while outbound P2P sharing withholds plans touching them and
/// inbound peer-plan validation refuses any scan missing a valid `AccessGate`. A collection that
/// gains an unresolved `policy_cid` later keeps the binding it already had: `Bindings` only grows,
/// and a plan for it is declined at admission and peer-plan validation.
fn versions_of(map: &CollectionMap) -> Vec<Arc<CollectionVersion>> {
    let mut versions: Vec<_> = map
        .names()
        .filter_map(|name| map.get(name).map(Collection::schema_for_queries))
        .filter(|version| query::sagax_bridge::is_sagax_eligible_collection(version))
        .collect();
    versions.sort_by(|a, b| a.version_id.cmp(&b.version_id));
    versions
}

/// Runs every local job, then prepares at most one plan a peer told; `false` when none waited.
/// On the pool's blocking threads when the database has a pool, so no database worker blocks.
async fn run_round(
    runtime: &SagaxRuntime,
    inbox: &PeerInbox,
    pool: Option<&Pool>,
    rounds: &Arc<Rounds>,
    gate: Option<&Arc<dyn CompiledQueryGate>>,
    wait: Option<std::time::Duration>,
) -> workers::Result<bool> {
    match pool {
        Some(pool) => {
            let pass = rounds.pass().await;
            let round = inbox.clone();
            let stop = rounds.clone();
            let gate = gate.cloned();
            pool.spawn_blocking(move || {
                let more = past_gate(stop.as_ref(), gate.as_deref(), wait, || {
                    round.round_until_stopped(&stop)
                });
                // The round holds the runtime, which holds the directory lock: it goes first.
                drop(round);
                drop(pass);
                more
            })
            .await?
            .await?
        }
        None => {
            if let Some(gate) = gate {
                // The same wait as a blocking thread's, on this task rather than a thread. No stop:
                // this round runs on the job task itself, which a stop ends rather than waits for,
                // so `begun` can never fire here and a gate handed one could only be released by
                // the wait. A gate nothing released in time is let go, so one stuck gate cannot end
                // the job loop.
                let limit = wait.unwrap_or(QUERY_ROUND_WAIT);
                match workers::timeout(limit, gate.enter(None)).await {
                    Ok(()) | Err(workers::Error::TimedOut) => {}
                    Err(error) => return Err(error),
                }
            }
            while runtime.run_job() {
                workers::yield_now().await;
            }
            let more = inbox.accept_next();
            if more {
                workers::yield_now().await;
            }
            if let Some(gate) = gate {
                gate.ran();
            }
            Ok(more)
        }
    }
}

/// Runs `round` on the blocking thread this is called on, once the gate lets it through. The gate
/// parks that thread, which is what the job task's stop waits for; without a gate the round runs at
/// once.
fn past_gate<T, R>(
    stop: &Rounds,
    gate: Option<&dyn CompiledQueryGate>,
    wait: Option<std::time::Duration>,
    round: R,
) -> workers::Result<T>
where
    R: QueryRound<T>,
{
    // A browser has no blocking thread to park, so its round runs at once and the gate is not
    // consulted at all: one told a round ran would be told of an `enter` it never saw.
    #[cfg(not(target_family = "wasm"))]
    if let Some(gate) = gate {
        // This is a blocking thread, not a database worker: the job task's stop waits for this
        // round, so parking it keeps the round in flight until that stop begins.
        let limit = wait.unwrap_or(QUERY_ROUND_WAIT);
        // A gate nothing released in time is let go, not failed: the round runs anyway, so one
        // stuck gate cannot end the job loop for the node's life.
        match workers::block_on_timeout(gate.enter(Some(QueryGateStop::new(stop))), limit) {
            Ok(()) | Err(workers::Error::TimedOut) => {}
            Err(error) => return Err(error),
        }
    }
    #[cfg(target_family = "wasm")]
    let _ = (stop, gate, wait);
    let ran = round();
    #[cfg(not(target_family = "wasm"))]
    if let Some(gate) = gate {
        gate.ran();
    }
    Ok(ran)
}

/// How long a round waits at its gate when the options name no wait.
const QUERY_ROUND_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Runs one round of compiled-query jobs. A named trait, not an `impl FnOnce`, as the code shape
/// requires; [`workers::ValueFactory`] is the same shape.
pub(super) trait QueryRound<T>: FnOnce() -> T {}

impl<T, Round> QueryRound<T> for Round where Round: FnOnce() -> T + ?Sized {}

/// Runs the runtime's jobs each time it is woken, then the plans peers told, one at a time and
/// only once no local job waits; a wake that lands mid-drain is kept as a permit.
async fn run_jobs(
    runtime: Arc<SagaxRuntime>,
    inbox: PeerInbox,
    wake: Arc<Notify>,
    pool: Option<Pool>,
    rounds: Arc<Rounds>,
    gate: Option<Arc<dyn CompiledQueryGate>>,
    wait: Option<std::time::Duration>,
) {
    loop {
        wake.notified().await;
        loop {
            match run_round(
                &runtime,
                &inbox,
                pool.as_ref(),
                &rounds,
                gate.as_ref(),
                wait,
            )
            .await
            {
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use super::{past_gate, CompiledQueryGate, CompiledQueryGateWait, QueryGateStop};

    /// A gate that records what its `ran` saw: whether the round's jobs had run by then.
    struct OrderGate {
        jobs: Arc<AtomicBool>,
        entered: AtomicBool,
        ran: AtomicBool,
        ran_saw_jobs: AtomicBool,
    }

    impl OrderGate {
        fn new(jobs: Arc<AtomicBool>) -> Self {
            Self {
                jobs,
                entered: AtomicBool::new(false),
                ran: AtomicBool::new(false),
                ran_saw_jobs: AtomicBool::new(false),
            }
        }
    }

    impl CompiledQueryGate for OrderGate {
        fn enter<'gate>(
            &'gate self,
            _stop: Option<QueryGateStop<'gate>>,
        ) -> CompiledQueryGateWait<'gate> {
            self.entered.store(true, Ordering::Release);
            Box::pin(std::future::ready(()))
        }

        fn ran(&self) {
            self.ran.store(true, Ordering::Release);
            self.ran_saw_jobs
                .store(self.jobs.load(Ordering::Acquire), Ordering::Release);
        }
    }

    /// `ran` must fire after the round's jobs, not with the wait that lets it through: a gate whose
    /// `ran` came first would report a round finished that had not run, and a stop that returned
    /// before the round would look like it had waited. Ordering inside the blocking thread is
    /// invisible from a whole node, so it is pinned here.
    #[test]
    fn a_gates_ran_fires_after_the_rounds_jobs() {
        let rounds = super::Rounds::new();
        let jobs = Arc::new(AtomicBool::new(false));
        let gate = OrderGate::new(jobs.clone());
        let jobs_ran = jobs.clone();

        let outcome = past_gate(
            &rounds,
            Some(&gate as &dyn CompiledQueryGate),
            None,
            move || jobs_ran.store(true, Ordering::Release),
        );

        assert!(outcome.is_ok());
        assert!(
            gate.entered.load(Ordering::Acquire),
            "the round must pass the gate"
        );
        assert!(jobs.load(Ordering::Acquire), "the round must run its jobs");
        assert!(
            gate.ran.load(Ordering::Acquire),
            "the gate must be told the round ran"
        );
        assert!(
            gate.ran_saw_jobs.load(Ordering::Acquire),
            "`ran` fired before the round's jobs: it must come after them"
        );
    }
}
