//! The compiled-query store of a database: registration, recovery, keys and counters.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use db::compiled_queries::{
    CompiledQueries, CompiledQueryGate, CompiledQueryGateWait, CompiledQueryOptions, QueryGateStop,
    EMBEDDED_MEMORY_BYTES, MIN_CACHE_BYTES,
};
use db::DB;
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use storage::{RegolithStore, RegolithStoreOptions};

const SDL: &str = r#"
    type User { name: String age: Int }
    type Item { label: String weight: Int }
"#;

const QUERIES: [&str; 4] = [
    "query { User(order: {name: ASC}) { name age } }",
    "query { COUNT(User: {}) }",
    "query { Item(order: {label: ASC}) { label weight } }",
    "query { User(filter: {_and: [{age: {_gt: 2}}, {age: {_lt: 15}}]}, order: {name: ASC}) { name age } }",
];

async fn seeded(docs: i64) -> (Arc<DB>, Vec<CollectionVersion>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    populate(db, docs).await
}

async fn populate(db: Arc<DB>, docs: i64) -> (Arc<DB>, Vec<CollectionVersion>) {
    let versions = db
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
    for version in &versions {
        for seq in 0..docs {
            let mut doc = Document::new(version.clone());
            let (text, number) = match version.name.as_str() {
                "User" => ("name", "age"),
                _ => ("label", "weight"),
            };
            doc.set(text, NormalValue::String(format!("n-{seq:02}")))
                .unwrap();
            doc.set(number, NormalValue::Int(seq)).unwrap();
            mutator.create(&version.name, doc).await.unwrap();
        }
    }
    (db, versions)
}

type Runner = QueryRunner;

fn plain(db: &Arc<DB>, versions: &[CollectionVersion]) -> Runner {
    QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.to_vec())
}

fn compiled(db: &Arc<DB>, versions: &[CollectionVersion], runtime: &Arc<SagaxRuntime>) -> Runner {
    plain(db, versions).with_sagax(runtime.clone())
}

async fn run(runner: &impl QueryExecutor, gql: &str) -> JsonValue {
    let resp = runner.execute(QueryRequest::new(gql)).await;
    assert!(!resp.has_errors(), "`{gql}` errored: {:?}", resp.errors);
    resp.data.expect("response data")
}

trait Condition: FnMut() -> bool {}

impl<F> Condition for F where F: FnMut() -> bool {}

fn wait_until(what: &str, done: impl Condition) {
    wait_until_within(what, Duration::from_secs(20), done);
}

/// [`wait_until`] with `limit` as the deadline, for a wait a regression makes fail only by
/// timing out: a short one keeps that failure quick.
fn wait_until_within(what: &str, limit: Duration, mut done: impl Condition) {
    let deadline = Instant::now() + limit;
    let mut backoff = Duration::from_millis(1);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_millis(50));
    }
}

/// Waits until the runtime has run jobs and none are queued, twice in a row.
fn settle(runtime: &SagaxRuntime) {
    let mut last = None;
    wait_until("compiled query jobs to finish", || {
        let jobs = runtime.metrics().jobs;
        let idle = jobs.queued == 0 && jobs.compiles_waiting == 0 && jobs.jobs_run > 0;
        let stable = last == Some(jobs.jobs_run);
        last = Some(jobs.jobs_run);
        idle && stable
    });
}

/// Waits for the jobs that count prepared shapes: each runs after its query returned.
fn await_prepared(handle: &CompiledQueries, expected: u64) {
    wait_until("the prepared shapes to be counted", || {
        handle.stats().prepared >= expected
    });
    settle(handle.runtime());
}

fn release(handle: CompiledQueries) {
    let runtime = handle.runtime().clone();
    drop(handle);
    wait_until("the job task to stop", || Arc::strong_count(&runtime) == 1);
}

fn options(dir: &Path, key: Option<[u8; 32]>) -> CompiledQueryOptions {
    CompiledQueryOptions {
        cache_dir: Some(dir.to_path_buf()),
        at_rest_key: key,
        ..CompiledQueryOptions::default()
    }
}

#[test]
fn register_all_then_queries_keep_their_plans() {
    workers::block_on(async {
        let (db, versions) = seeded(20).await;
        let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        runtime.register(versions.iter().cloned().map(Arc::new));
        let runner = compiled(&db, &versions, &runtime);
        let queries = [QUERIES[0], QUERIES[2]];
        for q in queries {
            run(&runner, q).await;
        }
        runtime.drain_all_jobs();
        for q in queries {
            run(&runner, q).await;
        }
        let stats = runtime.stats();
        assert_eq!(stats.prepared, 2);
        assert_eq!(stats.answered, 4);
    })
    .unwrap();
}

#[test]
fn registering_in_one_call_or_one_at_a_time_gives_the_same_ids() {
    let sdl: String = (0..12)
        .map(|i| format!("type Kind{i} {{ name: String }}\n"))
        .collect();
    let versions: Vec<Arc<CollectionVersion>> = workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        db.add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap()
            .into_iter()
            .map(Arc::new)
            .collect()
    })
    .unwrap();
    assert_eq!(versions.len(), 12);
    let together = SagaxRuntime::new(SagaxConfig::default()).unwrap();
    together.register(versions.iter().cloned());
    together.register(versions.iter().cloned());
    let apart = SagaxRuntime::new(SagaxConfig::default()).unwrap();
    for version in &versions {
        apart.register([version.clone()]);
    }
    let ids = |rt: &SagaxRuntime| -> Vec<u32> {
        versions
            .iter()
            .map(|v| rt.collection_id(v).unwrap())
            .collect()
    };
    let all = ids(&together);
    assert_eq!(all, ids(&apart));
    let mut distinct = all.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), 12);
}

/// A runtime over the cache directory `dir` that has answered [`QUERIES`] and run none of the jobs
/// they queued. Native code compiles at the first run, so a test does not depend on the
/// interpreter's timings.
fn runtime_with_jobs(
    db: &Arc<DB>,
    versions: &[CollectionVersion],
    dir: &Path,
    at_rest_key: Option<[u8; 32]>,
) -> Arc<SagaxRuntime> {
    let derive = |info: &[u8]| at_rest_key.map(|key| crypto::derive_subkey(&key, info).unwrap());
    let runtime = Arc::new(
        SagaxRuntime::new(SagaxConfig {
            cache_dir: Some(dir.to_path_buf()),
            compile_policy: sagax::CompilePolicy::FirstRun,
            force_jit_multi_filter: true,
            integrity_key: derive(b"defradb compiled queries: signing v1"),
            plan_encryption_key: derive(b"defradb compiled queries: encryption v1"),
            ..SagaxConfig::default()
        })
        .unwrap(),
    );
    let mut current: Vec<_> = db
        .list_collections()
        .unwrap()
        .iter()
        .filter_map(|name| db.query_schema(name))
        .collect();
    current.sort_by(|a, b| a.version_id.cmp(&b.version_id));
    runtime.register(current);
    workers::block_on(async {
        let runner = compiled(db, versions, &runtime);
        for q in QUERIES {
            run(&runner, q).await;
        }
    })
    .unwrap();
    runtime
}

/// Fills a cache directory with compiled plans the way a node's first run would.
fn warm_cache(
    db: &Arc<DB>,
    versions: &[CollectionVersion],
    dir: &Path,
    at_rest_key: Option<[u8; 32]>,
) -> u64 {
    let runtime = runtime_with_jobs(db, versions, dir, at_rest_key);
    runtime.drain_all_jobs();
    assert!(
        runtime.stats().compiled >= 1,
        "nothing was compiled to persist: {:?} {:?}",
        runtime.stats(),
        runtime.metrics().jobs
    );
    runtime.stats().compiled
}

/// Whether a job has begun to write compiled queries under `dir`.
fn has_segment(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .unwrap()
        .any(|entry| entry.unwrap().path().extension() == Some("sgax".as_ref()))
}

/// A close that meets a job holding the cache is refused, because the directory is still locked. A
/// close that succeeds leaves it free at once.
#[test]
#[mantra_macros::req_test("defra.node.close.releases_compiled_query_cache")]
fn a_close_succeeds_only_once_the_cache_directory_is_free() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let reopen = |dir: &Path| {
        SagaxRuntime::new(SagaxConfig {
            cache_dir: Some(dir.to_path_buf()),
            ..SagaxConfig::default()
        })
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < deadline, "no close met a running job");
        let dir = tempfile::tempdir().unwrap();
        let runtime = runtime_with_jobs(&db, &versions, dir.path(), None);
        let jobs = std::thread::spawn({
            let runtime = Arc::clone(&runtime);
            move || runtime.drain_all_jobs()
        });
        // The job that writes creates the segment file, then syncs it while it holds the cache.
        while !has_segment(dir.path()) && !jobs.is_finished() {
            std::thread::yield_now();
        }
        let refused = match runtime.close() {
            Ok(()) => {
                reopen(dir.path()).expect("a close that succeeded left the directory locked");
                false
            }
            Err(error) => {
                assert_eq!(
                    error.to_string(),
                    "compiled queries could not close: a background job still \
                     holds the cache"
                );
                true
            }
        };
        jobs.join().unwrap();
        reopen(dir.path()).expect("the job that held the cache left the directory locked");
        runtime.close().unwrap();
        if refused {
            return;
        }
    }
}

#[test]
fn compiled_queries_start_registers_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let persisted = warm_cache(&db, &versions, dir.path(), None);

    let handle = workers::block_on(CompiledQueries::start(&db, options(dir.path(), None)))
        .unwrap()
        .unwrap();
    wait_until("recovery of the stored plans", || {
        handle.runtime().metrics().cache.index_len as u64 >= persisted
    });
    let recovered = handle.runtime().metrics().cache.index_len as u64;
    assert!(
        recovered >= persisted,
        "{recovered} recovered, {persisted} compiled"
    );
    settle(handle.runtime());
    workers::block_on(async {
        let compiled = compiled(&db, &versions, handle.runtime());
        let plain = plain(&db, &versions);
        for q in QUERIES {
            assert_eq!(run(&compiled, q).await, run(&plain, q).await, "{q}");
        }
    })
    .unwrap();
    await_prepared(&handle, QUERIES.len() as u64 - recovered);
    let stats = handle.stats();
    assert_eq!(
        stats.prepared,
        QUERIES.len() as u64 - recovered,
        "a recovered plan is not prepared again"
    );
    assert_eq!(stats.answered, QUERIES.len() as u64);
    release(handle);
}

/// A gate that is never released, so every round waits out its deadline.
struct StuckGate {
    entered: Arc<AtomicUsize>,
    ran: Arc<AtomicUsize>,
}

impl CompiledQueryGate for StuckGate {
    fn enter<'gate>(
        &'gate self,
        _stop: Option<QueryGateStop<'gate>>,
    ) -> CompiledQueryGateWait<'gate> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        // Never ready: the round can only run because its wait timed out.
        Box::pin(std::future::pending())
    }

    fn ran(&self) {
        self.ran.fetch_add(1, Ordering::SeqCst);
    }
}

/// A gate that waits for the stop it is given, as a test that holds a round across a shutdown
/// does, and records whether it was given one at all.
struct StopWaitingGate {
    stop_offered: AtomicBool,
}

impl CompiledQueryGate for StopWaitingGate {
    fn enter<'gate>(
        &'gate self,
        stop: Option<QueryGateStop<'gate>>,
    ) -> CompiledQueryGateWait<'gate> {
        self.stop_offered.store(stop.is_some(), Ordering::Release);
        Box::pin(async move {
            if let Some(stop) = stop {
                stop.begun().await;
            }
        })
    }
}

/// A database with no pool runs its rounds on the job task itself, which a stop ends rather than
/// waits for: `begun` can never fire there, so the round is handed no stop and a gate that waits
/// for one is released at once. Handed the stop instead, the round would wait out the gate's
/// deadline and no job of the first query would run.
#[test]
fn an_unpooled_round_is_handed_no_stop_at_its_gate() {
    let dir = tempfile::tempdir().unwrap();
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let gate = Arc::new(StopWaitingGate {
        stop_offered: AtomicBool::new(false),
    });
    let handle = workers::block_on(CompiledQueries::start(
        &db,
        options(dir.path(), None)
            .with_query_gate(gate.clone())
            .with_query_gate_wait(Duration::from_secs(120)),
    ))
    .unwrap()
    .unwrap();

    workers::block_on(async {
        let runner = compiled(&db, &versions, handle.runtime());
        run(&runner, QUERIES[0]).await;
    })
    .unwrap();
    wait_until_within(
        "the unpooled round to run a job",
        Duration::from_secs(5),
        || handle.runtime().metrics().jobs.jobs_run > 0,
    );
    assert!(
        !gate.stop_offered.load(Ordering::Acquire),
        "an unpooled round was handed a stop no one can set: its gate can only time out"
    );
    release(handle);
}

/// The job loop must keep running rounds after a gate's wait timed out, on the job task: the
/// round a later query needs still runs.
fn a_timed_out_gate_leaves_the_job_loop_running(
    db: &Arc<DB>,
    versions: &[CollectionVersion],
    handle: &CompiledQueries,
    entered: &AtomicUsize,
    ran: &AtomicUsize,
) {
    workers::block_on(async {
        let runner = compiled(db, versions, handle.runtime());
        run(&runner, QUERIES[0]).await;
    })
    .unwrap();
    wait_until("the timed-out round to run a job", || {
        handle.runtime().metrics().jobs.jobs_run > 0
    });
    // A round runs every job queued before it ends, so a query sent while the first round still
    // runs would be served without a second round reaching the gate.
    wait_until("the timed-out round to end", || {
        ran.load(Ordering::SeqCst) > 0
    });
    let first = handle.runtime().metrics().jobs.jobs_run;
    workers::block_on(async {
        let runner = compiled(db, versions, handle.runtime());
        run(&runner, QUERIES[1]).await;
    })
    .unwrap();
    wait_until("a job after the gate timed out", || {
        handle.runtime().metrics().jobs.jobs_run > first
    });
    assert!(
        entered.load(Ordering::SeqCst) >= 2,
        "a round reached the gate {} times, not the two the queries needed",
        entered.load(Ordering::SeqCst)
    );
}

/// A gate nothing releases stops holding rounds once its deadline passes: the job loop keeps
/// running rounds for the node's life instead of ending on the timeout.
#[test]
fn a_gate_that_times_out_does_not_end_the_job_loop() {
    let dir = tempfile::tempdir().unwrap();
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let entered = Arc::new(AtomicUsize::new(0));
    let ran = Arc::new(AtomicUsize::new(0));
    let handle = workers::block_on(CompiledQueries::start(
        &db,
        options(dir.path(), None)
            .with_query_gate(Arc::new(StuckGate {
                entered: Arc::clone(&entered),
                ran: Arc::clone(&ran),
            }))
            .with_query_gate_wait(Duration::from_millis(20)),
    ))
    .unwrap()
    .unwrap();
    a_timed_out_gate_leaves_the_job_loop_running(&db, &versions, &handle, &entered, &ran);
    release(handle);
}

/// The same, on the pool's blocking thread: the path a timed-out gate would take to end
/// `run_jobs` for good.
#[test]
fn a_gate_that_times_out_does_not_end_the_job_loop_on_a_pool() {
    let dir = tempfile::tempdir().unwrap();
    let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap();
    let store = RegolithStore::open_with_options(
        "compiled-query-gate-timeout",
        RegolithStoreOptions::memory().placed_on(&pool),
    )
    .unwrap();
    let db = Arc::new(
        DB::with_options(store, db::DbOptions::default().with_pool(pool.clone())).unwrap(),
    );
    let (db, versions) = workers::block_on(populate(db, 20)).unwrap();
    let entered = Arc::new(AtomicUsize::new(0));
    let ran = Arc::new(AtomicUsize::new(0));
    let handle = workers::block_on(CompiledQueries::start(
        &db,
        options(dir.path(), None)
            .with_query_gate(Arc::new(StuckGate {
                entered: Arc::clone(&entered),
                ran: Arc::clone(&ran),
            }))
            .with_query_gate_wait(Duration::from_millis(20)),
    ))
    .unwrap()
    .unwrap();
    a_timed_out_gate_leaves_the_job_loop_running(&db, &versions, &handle, &entered, &ran);
    release(handle);
    workers::block_on(pool.stop())
        .expect("a thread runs the stop")
        .expect("the stop ends");
}

#[test]
fn a_cache_under_another_key_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let persisted = warm_cache(&db, &versions, dir.path(), Some([1; 32]));
    assert!(persisted >= 1);

    let handle = workers::block_on(CompiledQueries::start(
        &db,
        options(dir.path(), Some([2; 32])),
    ))
    .unwrap()
    .unwrap();
    settle(handle.runtime());
    workers::block_on(async {
        let compiled = compiled(&db, &versions, handle.runtime());
        let plain = plain(&db, &versions);
        for q in QUERIES {
            assert_eq!(run(&compiled, q).await, run(&plain, q).await, "{q}");
        }
    })
    .unwrap();
    await_prepared(&handle, QUERIES.len() as u64);
    let stats = handle.stats();
    assert_eq!(stats.loaded, 0);
    assert_eq!(
        stats.prepared,
        QUERIES.len() as u64,
        "plans signed under another key are not trusted"
    );
    release(handle);
}

#[test]
fn a_cache_size_under_the_minimum_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = workers::block_on(seeded(20)).unwrap();
    let refused = workers::block_on(CompiledQueries::start(
        &db,
        CompiledQueryOptions {
            cache_bytes: Some(MIN_CACHE_BYTES - 1),
            ..options(dir.path(), None)
        },
    ))
    .unwrap()
    .err()
    .expect("a cache under the minimum must be refused");
    assert_eq!(
        refused.to_string(),
        "compiled query cache size must be at least 16777216 bytes; turn compiled queries off instead"
    );
}

#[test]
fn answered_counts_only_compiled_answers() {
    workers::block_on(async {
        let (db, versions) = seeded(20).await;
        let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = compiled(&db, &versions, &runtime);
        run(
            &runner,
            "query { User(groupBy: [name]) { name GROUP { age } } }",
        )
        .await;
        assert_eq!(runtime.stats().answered, 0);
        run(&runner, QUERIES[1]).await;
        assert_eq!(runtime.stats().answered, 1);
    })
    .unwrap();
}

#[test]
fn document_id_filter_uses_the_point_lookup() {
    workers::block_on(async {
        let (db, versions) = seeded(2).await;
        let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = compiled(&db, &versions, &runtime);
        let data = run(&runner, "{ User(order: {age: ASC}) { _docID age } }").await;
        let id = data["User"][0]["_docID"].as_str().unwrap();
        let answered = runtime.stats().answered;
        assert_eq!(answered, 1, "the initial scan uses compiled queries");

        let response = run(
            &runner,
            &format!(r#"{{ User(filter: {{_docID: {{_eq: "{id}"}}}}) {{ age }} }}"#),
        )
        .await;
        assert_eq!(response, serde_json::json!({"User": [{"age": 0}]}));
        assert_eq!(runtime.stats().answered, answered);
    })
    .unwrap();
}

const RELATED_SDL: &str = r#"
    type Author { name: String, books: [Book] }
    type Book { title: String, a: Int, b: Int, c: Int, d: Int, e: Int, author: Author }
    type Reading { name: String, a: Int, b: Int, c: Int, d: Int, e: Int }
"#;

fn five(collection: &str) -> String {
    let (op, fields) = match collection {
        "Reading" => ("_gt", "a b c d e"),
        _ => ("_lt", "e d c b a"),
    };
    let bound = if op == "_gt" { 0 } else { 9 };
    let clauses: Vec<_> = fields
        .split(' ')
        .map(|field| format!("{{{field}: {{{op}: {bound}}}}}"))
        .collect();
    format!(
        "query {{ {collection}(filter: {{_and: [{}]}}, order: {{a: ASC}}) {{ a }} }}",
        clauses.join(", ")
    )
}

fn files_in(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| match entry.path().is_dir() {
                    true => files_in(&entry.path()),
                    false => 1,
                })
                .sum()
        })
        .unwrap_or(0)
}

fn restart_reads_back(shaped: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().to_path_buf();
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let (db, versions) = workers::block_on(async {
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let handle = CompiledQueries::start(
            &db,
            CompiledQueryOptions {
                cache_dir: Some(cache.clone()),
                ..CompiledQueryOptions::default()
            },
        )
        .await
        .unwrap();
        let versions = db
            .add_collection(&RequestContext::ambient(), RELATED_SDL)
            .await
            .unwrap();
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        for version in &versions {
            if matches!(version.name.as_str(), "Book" | "Reading") {
                for seq in 1..=5 {
                    let mut doc = Document::new(version.clone());
                    for field in ["a", "b", "c", "d", "e"] {
                        doc.set(field, NormalValue::Int(seq)).unwrap();
                    }
                    mutator.create(&version.name, doc).await.unwrap();
                }
            }
        }
        let runner = compiled(&db, &versions, handle.runtime());
        for _ in 0..4 {
            for collection in shaped {
                run(&runner, &five(collection)).await;
            }
        }
        wait_until("the shapes on disk", || {
            handle.runtime().stats().compiled >= shaped.len() as u64 && files_in(&cache) >= 1
        });
        drop(runner);
        release(handle);
        (db, versions)
    })
    .unwrap();

    workers::block_on(async {
        let handle = CompiledQueries::start(&db, options(&cache, None))
            .await
            .unwrap();
        let runner = compiled(&db, &versions, handle.runtime());
        for collection in shaped {
            run(&runner, &five(collection)).await;
            assert_eq!(
                handle.stats().prepared,
                0,
                "{collection} was prepared again, not found in the cache read back at start"
            );
        }
        wait_until("the stored code to be loaded", || {
            handle.stats().loaded >= shaped.len() as u64
        });
        settle(handle.runtime());
        assert_eq!(handle.stats().loaded, shaped.len() as u64);
        assert_eq!(handle.stats().prepared, 0);
        drop(runner);
        release(handle);
    })
    .unwrap();
}

#[test]
fn a_restart_reads_back_a_shape_before_the_first_query() {
    restart_reads_back(&["Reading"]);
}

#[test]
fn a_restart_reads_back_a_related_collections_shape_before_the_first_query() {
    restart_reads_back(&["Book"]);
}

#[test]
fn an_embedded_store_gets_the_smallest_limits_unless_a_size_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let embedded = CompiledQueryOptions::for_store(Some(dir.path()), None, None, true);
    assert_eq!(embedded.cache_bytes, Some(MIN_CACHE_BYTES));
    assert_eq!(embedded.memory_bytes, Some(EMBEDDED_MEMORY_BYTES));
    let sized = CompiledQueryOptions::for_store(Some(dir.path()), Some(1 << 30), None, true);
    assert_eq!(sized.cache_bytes, Some(1 << 30));
    let server = CompiledQueryOptions::for_store(Some(dir.path()), None, None, false);
    assert_eq!(server.cache_bytes, None);
    assert_eq!(server.memory_bytes, None);
}

#[test]
fn stopping_the_job_task_waits_for_the_round_a_blocking_thread_runs() {
    let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap();
    let store = RegolithStore::open_with_options(
        "job-task-stop",
        RegolithStoreOptions::memory().placed_on(&pool),
    )
    .unwrap();
    let db = Arc::new(
        DB::with_options(store, db::DbOptions::default().with_pool(pool.clone())).unwrap(),
    );
    let (db, versions) = workers::block_on(populate(db, 20)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let handle = workers::block_on(CompiledQueries::start(&db, options(dir.path(), None)))
        .unwrap()
        .unwrap();

    let entered = Arc::new(AtomicBool::new(false));
    let released = Arc::new(AtomicBool::new(false));
    let (inside, held) = (entered.clone(), released.clone());
    let blocker = workers::block_on(pool.spawn_blocking(move || {
        inside.store(true, Ordering::Release);
        wait_until("the release", || held.load(Ordering::Acquire));
    }))
    .unwrap()
    .unwrap();
    wait_until("the blocking thread to be taken", || {
        entered.load(Ordering::Acquire)
    });

    workers::block_on(async {
        let runner = compiled(&db, &versions, handle.runtime());
        run(&runner, QUERIES[0]).await;
    })
    .unwrap();
    wait_until("the round to be handed over", || handle.round_running());

    let jobs_run = handle.runtime().metrics().jobs.jobs_run;
    let (runtime, task) = handle.into_task();
    let task = task.unwrap();
    task.abort();
    let mut ended = Box::pin(task.ended());
    workers::block_on(async {
        assert!(
            workers::timeout(Duration::from_millis(200), ended.as_mut())
                .await
                .is_err(),
            "the job task ended while a round still held the store"
        );
        released.store(true, Ordering::Release);
        assert!(
            workers::timeout(Duration::from_secs(10), ended.as_mut())
                .await
                .is_ok(),
            "the job task never ended"
        );
    })
    .unwrap();
    drop(ended);
    drop(blocker);
    assert_eq!(
        runtime.metrics().jobs.jobs_run,
        jobs_run,
        "a stopped round started a job"
    );
    assert_eq!(
        Arc::strong_count(&runtime),
        1,
        "something still holds the store after the job task ended"
    );
    drop(runtime);

    let again = workers::block_on(CompiledQueries::start(&db, options(dir.path(), None)))
        .unwrap()
        .unwrap();
    release(again);
}
