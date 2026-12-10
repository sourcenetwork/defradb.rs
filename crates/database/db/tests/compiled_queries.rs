//! The compiled-query store of a database: registration, recovery, keys and counters.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use db::compiled_queries::{
    CompiledQueries, CompiledQueryOptions, EMBEDDED_MEMORY_BYTES, MIN_CACHE_BYTES,
};
use db::{DbOptions, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use regolith::sync::Event;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use storage::RegolithStore;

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

async fn seeded(docs: i64) -> (Arc<DB<RegolithStore>>, Vec<CollectionVersion>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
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

type Runner = QueryRunner<db::AutoCommitFetcher<RegolithStore>>;

fn plain(db: &Arc<DB<RegolithStore>>, versions: &[CollectionVersion]) -> Runner {
    QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.to_vec())
}

fn compiled(
    db: &Arc<DB<RegolithStore>>,
    versions: &[CollectionVersion],
    runtime: &Arc<SagaxRuntime>,
) -> Runner {
    plain(db, versions).with_sagax(runtime.clone())
}

async fn run(runner: &impl QueryExecutor, gql: &str) -> JsonValue {
    let resp = runner.execute(QueryRequest::new(gql)).await;
    assert!(!resp.has_errors(), "`{gql}` errored: {:?}", resp.errors);
    resp.data.expect("response data")
}

trait Condition: FnMut() -> bool {}

impl<F> Condition for F where F: FnMut() -> bool {}

fn wait_until(what: &str, mut done: impl Condition) {
    let deadline = Instant::now() + Duration::from_secs(20);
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

/// Fills a cache directory with compiled plans the way a node's first run would, with native
/// code compiled at the first run so the test does not depend on the interpreter's timings.
fn warm_cache(
    db: &Arc<DB<RegolithStore>>,
    versions: &[CollectionVersion],
    dir: &Path,
    at_rest_key: Option<[u8; 32]>,
) -> u64 {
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
    runtime.drain_all_jobs();
    assert!(
        runtime.stats().compiled >= 1,
        "nothing was compiled to persist: {:?} {:?}",
        runtime.stats(),
        runtime.metrics().jobs
    );
    runtime.stats().compiled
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
    settle(handle.runtime());
    workers::block_on(async {
        let compiled = compiled(&db, &versions, handle.runtime());
        let plain = plain(&db, &versions);
        for q in QUERIES {
            assert_eq!(run(&compiled, q).await, run(&plain, q).await, "{q}");
        }
    })
    .unwrap();
    let stats = handle.stats();
    assert_eq!(
        stats.prepared,
        QUERIES.len() as u64 - persisted,
        "a recovered plan is not prepared again"
    );
    assert_eq!(stats.answered, QUERIES.len() as u64);
    release(handle);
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
        settle(handle.runtime());
        assert_eq!(handle.stats().loaded, shaped.len() as u64);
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
fn shutdown_waits_for_an_inflight_blocking_job_and_releases_the_cache_dir() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let pool = workers::Pool::start(workers::Config::default()).unwrap();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(
            DB::open_from_arc_with_options(store, DbOptions::default().with_pool(pool))
                .await
                .unwrap(),
        );
        let versions = db
            .add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();

        let handle = CompiledQueries::start(&db, options(dir.path(), None))
            .await
            .unwrap();
        let entered = Arc::new(Event::new());
        let release = Arc::new(Event::new());
        let events_seen = Arc::new(AtomicUsize::new(0));
        {
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            let events_seen = Arc::clone(&events_seen);
            handle.runtime().disseminator().set_hook(Arc::new(move |_| {
                if events_seen.fetch_add(1, Ordering::AcqRel) == 0 {
                    entered.set();
                    let _ = workers::block_on(release.wait());
                }
            }));
        }

        let runner = compiled(&db, &versions, handle.runtime());
        run(&runner, QUERIES[0]).await;
        workers::timeout(Duration::from_secs(5), entered.wait())
            .await
            .expect("the blocking job thread entered run_job");
        // Queue a second shape while the blocking thread is paused in the first job so
        // shutdown must also stop before draining the second queued job.
        run(&runner, QUERIES[1]).await;
        drop(runner);

        let weak = Arc::downgrade(handle.runtime());
        let mut shutdown = std::pin::pin!(handle.shutdown());
        assert!(
            matches!(futures::poll!(&mut shutdown), Poll::Pending),
            "shutdown must wait while the blocking thread still holds the runtime"
        );
        assert!(
            weak.strong_count() > 0,
            "the paused blocking thread still holds the runtime"
        );

        release.set();
        workers::timeout(Duration::from_secs(5), shutdown)
            .await
            .expect("shutdown finishes once the in-flight blocking job completes");

        assert_eq!(
            weak.strong_count(),
            0,
            "no background task or blocking thread may hold SagaxRuntime after shutdown returns"
        );
        assert_eq!(
            events_seen.load(Ordering::Acquire),
            1,
            "the blocking thread must not start queued jobs after stop is set"
        );

        let reopened = CompiledQueries::start(&db, options(dir.path(), None))
            .await
            .expect("cache directory lock must be free immediately after shutdown returns");
        reopened.shutdown().await;
        db.close().await.unwrap();
    })
    .unwrap();
}

#[test]
fn shutdown_waits_for_an_inflight_blocking_job_even_after_pool_stop() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let pool = workers::Pool::start(workers::Config::default()).unwrap();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(
            DB::open_from_arc_with_options(store, DbOptions::default().with_pool(pool.clone()))
                .await
                .unwrap(),
        );
        let versions = db
            .add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();

        let handle = CompiledQueries::start(&db, options(dir.path(), None))
            .await
            .unwrap();
        let entered = Arc::new(Event::new());
        let release = Arc::new(Event::new());
        {
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            handle.runtime().disseminator().set_hook(Arc::new(move |_| {
                entered.set();
                let _ = workers::block_on(release.wait());
            }));
        }

        let runner = compiled(&db, &versions, handle.runtime());
        run(&runner, QUERIES[0]).await;
        workers::timeout(Duration::from_secs(5), entered.wait())
            .await
            .expect("the blocking job thread entered run_job");
        drop(runner);

        // Stop the worker pool BEFORE calling `handle.shutdown()`: workers drop
        // the `run_jobs` daemon while the blocking thread is still running.
        pool.shutdown();
        pool.stop().await.unwrap();

        let weak = Arc::downgrade(handle.runtime());
        let mut shutdown = std::pin::pin!(handle.shutdown());
        assert!(
            matches!(futures::poll!(&mut shutdown), Poll::Pending),
            "shutdown must still wait for the in-flight blocking thread after pool stop"
        );
        assert!(
            weak.strong_count() > 0,
            "the paused blocking thread still holds the runtime"
        );

        release.set();
        workers::timeout(Duration::from_secs(5), shutdown)
            .await
            .expect("shutdown completes once the blocking thread drops its runtime");

        assert_eq!(
            weak.strong_count(),
            0,
            "no blocking thread may hold SagaxRuntime after shutdown returns"
        );

        // Reopen on a fresh database/pool against the same cache directory immediately.
        let fresh_pool = workers::Pool::start(workers::Config::default()).unwrap();
        let fresh_store = Arc::new(RegolithStore::in_memory().unwrap());
        let fresh_db = Arc::new(
            DB::open_from_arc_with_options(fresh_store, DbOptions::default().with_pool(fresh_pool))
                .await
                .unwrap(),
        );
        let reopened = CompiledQueries::start(&fresh_db, options(dir.path(), None))
            .await
            .expect("cache directory lock must be free immediately after shutdown returns");
        reopened.shutdown().await;
        fresh_db.close().await.unwrap();
        db.close().await.unwrap();
    })
    .unwrap();
}
