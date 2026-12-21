//! Concurrent standalone reads through the HTTP router, on an on-disk store
//! placed on the node's worker pool, wired as a server wires them: the readers
//! run on the network edge's cores, the pool on the rest. No
//! network, signing or ACP.
//!
//! `cargo bench -p benches --bench read_baseline --profile release-fast`
//! runs 1, 4, 16 and 64 readers, 1024 requests each, three times, for a read
//! of one document by its ID, a page of ten, and a listing of 300 chunks across 15 articles. Override with
//! DEFRA_BASELINE_READERS (comma-separated), DEFRA_BASELINE_OPERATIONS and
//! DEFRA_BASELINE_REPETITIONS. Raw samples and provenance go to stdout as JSON
//! lines; dashboard families use DEFRA_BENCH_OUT through the existing emitter.
//!
//! Each workload runs twice, with the pool and the network runtime placed
//! alike: first by default (`read_baseline_<workload>`), then with the `auto`
//! opt-in (`read_baseline_auto_<workload>`). On a host that gives the process
//! every CPU, `auto` runs both unpinned, so the second pass measures what a
//! process sharing its host gives up.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use defra_perf::emit::{Family, Group, Row, Trust};
use defra_perf::measure::{median, min_max, percentile_ms};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::QueryRequest;
use storage::corekv::Store;
use storage::{RegolithStore, RegolithStoreOptions};
use tower::ServiceExt;

mod common;
use common::{counts, git, positive};

const COLLECTION: &str = "User";
const COLLECTION_SDL: &str = "type User { name: String age: Int }";
const DOCUMENTS: usize = 1024;
const PAGE: usize = 10;
const CHUNK_COLLECTION: &str = "Article__body_chunk";
const CHUNK_ARTICLES: usize = 15;
const CHUNKS_PER_ARTICLE: usize = 20;
const CHUNK_DOCUMENTS: usize = CHUNK_ARTICLES * CHUNKS_PER_ARTICLE;
const CHUNK_SDL: &str = r#"
    type Article {
        title: String
        body: String @chunk(maxChars: 64)
    }
"#;

#[derive(Clone, Copy)]
enum Shape {
    Point,
    Page,
    Chunks,
}

impl Shape {
    const ALL: [Self; 3] = [Self::Point, Self::Page, Self::Chunks];

    fn selected() -> Vec<Self> {
        let Some(names) = std::env::var_os("DEFRA_BASELINE_SHAPES") else {
            return Self::ALL.to_vec();
        };
        names
            .to_string_lossy()
            .split(',')
            .filter_map(|name| match name.trim() {
                "point" => Some(Self::Point),
                "page" => Some(Self::Page),
                "chunks" => Some(Self::Chunks),
                _ => None,
            })
            .collect()
    }

    fn name(self) -> &'static str {
        match self {
            Self::Point => "point",
            Self::Page => "page",
            Self::Chunks => "chunks",
        }
    }

    fn query(self, reader: usize, operation: usize, ids: &[String]) -> String {
        match self {
            Self::Point => {
                let id = &ids[(reader * 7919 + operation) % ids.len()];
                format!(r#"query {{ User(docID: "{id}") {{ name age }} }}"#)
            }
            Self::Page => format!("query {{ User(limit: {PAGE}) {{ name age }} }}"),
            Self::Chunks => {
                format!("query {{ {CHUNK_COLLECTION} {{ hash }} }}")
            }
        }
    }

    fn collection(self) -> &'static str {
        match self {
            Self::Point | Self::Page => COLLECTION,
            Self::Chunks => CHUNK_COLLECTION,
        }
    }

    fn rows(self) -> usize {
        match self {
            Self::Point => 1,
            Self::Page => PAGE,
            Self::Chunks => CHUNK_DOCUMENTS,
        }
    }

    fn warmup_requests(self) -> usize {
        match self {
            Self::Chunks => 1,
            Self::Point | Self::Page => DOCUMENTS,
        }
    }

    fn operations(self, configured: usize) -> usize {
        match self {
            Self::Chunks => configured.min(8),
            Self::Point | Self::Page => configured,
        }
    }
}

struct Measurement {
    elapsed: Duration,
    latencies: Vec<Duration>,
    pool_tasks: u64,
}

struct Fixture {
    router: Router,
    pool: workers::Pool,
    store: Arc<RegolithStore>,
    ids: Arc<[String]>,
    _directory: tempfile::TempDir,
}

impl Fixture {
    async fn new(edge: edge::Edge, placement: workers::Placement) -> Self {
        let config = workers::Config {
            placement,
            ..workers::Config::default()
        };
        let pool = storage::start_pool(config, None).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            RegolithStore::open_with_options(
                directory.path(),
                RegolithStoreOptions::new().placed_on(&pool),
            )
            .unwrap(),
        );
        let db = Arc::new(
            db::DB::open_from_arc_with_options(
                store.clone(),
                db::DbOptions::new().with_pool(pool.clone()),
            )
            .await
            .unwrap(),
        );
        db.add_collection(&defra_core::RequestContext::ambient(), COLLECTION_SDL)
            .await
            .unwrap();
        db.add_collection(&defra_core::RequestContext::ambient(), CHUNK_SDL)
            .await
            .unwrap();
        let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
        let article_schema = db.query_schema("Article").unwrap();
        for article_index in 0..CHUNK_ARTICLES {
            let body = (0..CHUNKS_PER_ARTICLE)
                .map(|index| format!("Article {article_index}, paragraph {index}: numbered topic."))
                .collect::<Vec<_>>()
                .join("\n\n");
            let mut article = Document::new((*article_schema).clone());
            article
                .set(
                    "title",
                    NormalValue::String(format!("article-{article_index}")),
                )
                .unwrap();
            article.set("body", NormalValue::String(body)).unwrap();
            mutator.create("Article", article).await.unwrap();
        }
        let schemas = [COLLECTION, "Article", CHUNK_COLLECTION]
            .iter()
            .map(|name| (*db.query_schema(name).unwrap()).clone())
            .collect();
        let runner = query::QueryRunner::with_registry(
            db::LensedAutoCommitFetcher::new(db.clone()),
            schemas,
            db::DbTransactionRegistry::new(db.clone()),
        )
        .with_mutator(mutator.clone() as Arc<dyn DocMutator>);
        let executor = query::pooled::PooledExecutor::wrap(Arc::new(runner), db.pool());
        let mut ids = Vec::with_capacity(DOCUMENTS);
        for index in 0..DOCUMENTS {
            let response = executor
                .execute(QueryRequest::new(format!(
                    r#"mutation {{ add_User(input: {{name: "user-{index}", age: {}}}) {{ _docID }} }}"#,
                    18 + index % 80
                )))
                .await;
            assert!(response.errors.is_empty(), "seed: {:?}", response.errors);
            ids.push(
                response.data.unwrap()["add_User"][0]["_docID"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
        let response = executor
            .execute(QueryRequest::new(Shape::Chunks.query(0, 0, &[])))
            .await;
        assert!(
            response.errors.is_empty(),
            "chunk seed: {:?}",
            response.errors
        );
        assert_eq!(
            response.data.unwrap()[CHUNK_COLLECTION]
                .as_array()
                .map(Vec::len),
            Some(CHUNK_DOCUMENTS)
        );
        let router = defra_http::Server::from_arc(executor, edge)
            .with_pool(Some(pool.clone()))
            .router()
            .unwrap();
        Self {
            router,
            pool,
            store,
            ids: ids.into(),
            _directory: directory,
        }
    }

    fn pool_tasks(&self) -> u64 {
        self.pool
            .stats()
            .workers
            .iter()
            .map(|worker| worker.tasks)
            .sum()
    }
}

fn request(query: &str) -> Request<Body> {
    Request::post("/api/v0/graphql")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "query": query }).to_string(),
        ))
        .unwrap()
}

/// Sends `query` and checks the answer holds `rows` documents, returning how long
/// the router took to answer.
async fn read(router: Router, query: &str, collection: &str, rows: usize) -> Duration {
    let start = Instant::now();
    let response = router.oneshot(request(query)).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let elapsed = start.elapsed();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let answer: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(answer.get("errors").is_none(), "{answer}");
    assert_eq!(
        answer["data"][collection].as_array().map(Vec::len),
        Some(rows),
        "{answer}"
    );
    elapsed
}

async fn run(
    fixture: &Fixture,
    edge: &edge::Edge,
    shape: Shape,
    readers: usize,
    operations: usize,
) -> Measurement {
    let operations = shape.operations(operations);
    let stats = fixture.store.transaction_stats_handle().unwrap();
    let off_pool = stats.snapshot().off_pool_calls;
    let tasks = fixture.pool_tasks();
    let start = Instant::now();
    let readers_running: Vec<_> = (0..readers)
        .map(|reader| {
            let (router, ids) = (fixture.router.clone(), fixture.ids.clone());
            edge.spawn(async move {
                let mut latencies = Vec::with_capacity(operations);
                for operation in 0..operations {
                    let query = shape.query(reader, operation, &ids);
                    latencies
                        .push(read(router.clone(), &query, shape.collection(), shape.rows()).await);
                }
                latencies
            })
        })
        .collect();
    let mut latencies = Vec::with_capacity(readers * operations);
    for task in readers_running {
        latencies.extend(task.await.unwrap());
    }
    let elapsed = start.elapsed();
    assert_eq!(
        stats.snapshot().off_pool_calls,
        off_pool,
        "every read must run on the pool"
    );
    Measurement {
        elapsed,
        pool_tasks: fixture.pool_tasks() - tasks,
        latencies,
    }
}

fn metrics(sample: &Measurement) -> [(&'static str, &'static str, bool, f64); 4] {
    let reads = sample.latencies.len() as f64;
    [
        (
            "reads",
            "reads/s",
            false,
            reads / sample.elapsed.as_secs_f64(),
        ),
        (
            "latency p50",
            "ms",
            true,
            percentile_ms(&sample.latencies, 50),
        ),
        (
            "latency p99",
            "ms",
            true,
            percentile_ms(&sample.latencies, 99),
        ),
        (
            "pool tasks",
            "tasks/read",
            true,
            sample.pool_tasks as f64 / reads,
        ),
    ]
}

fn main() {
    let readers = counts("DEFRA_BASELINE_READERS", "1,4,16,64");
    let operations = positive("DEFRA_BASELINE_OPERATIONS", 1024);
    let repetitions = positive("DEFRA_BASELINE_REPETITIONS", 3);
    let guard = common::load_guard();
    println!(
        "{}",
        serde_json::json!({
            "baseline_run": {
                "revision": git(&["rev-parse", "HEAD"]),
                "dirty": !git(&["--no-optional-locks", "status", "--porcelain"]).is_empty(),
                "host": defra_perf::run_meta::host(),
                "toolchain": defra_perf::run_meta::toolchain(),
                "profile": std::env::var("DEFRA_BASELINE_PROFILE").unwrap_or_else(|_| "unspecified".into()),
                "store": "disk", "documents": DOCUMENTS, "readers": readers,
                "operations_per_reader": operations, "repetitions": repetitions,
                "load_guard": guard,
            }
        })
    );
    let placements = [
        ("read_baseline", "", workers::Placement::default()),
        (
            "read_baseline_auto",
            ", auto placement",
            workers::Placement::Auto,
        ),
    ];
    for (prefix, label, placement) in placements {
        measure(
            prefix,
            label,
            placement,
            &readers,
            operations,
            repetitions,
            guard.passed,
        );
    }
}

/// Every workload at every reader count, with the pool and the network
/// runtime placed as `placement`, emitted as `<prefix>_<workload>`. Both are
/// stopped, and their CPUs given back, before it returns.
fn measure(
    prefix: &str,
    label: &str,
    placement: workers::Placement,
    readers: &[usize],
    operations: usize,
    repetitions: usize,
    quiet: bool,
) {
    let server = common::server_edge(placement.clone());
    let edge = server.edge().clone();
    let fixture = edge
        .block_on(Fixture::new(edge.clone(), placement.clone()))
        .unwrap();
    for shape in Shape::selected() {
        edge.block_on(run(&fixture, &edge, shape, 1, shape.warmup_requests()))
            .unwrap();
        let mut groups: Vec<Group> = Vec::new();
        for &count in readers {
            let mut values: Vec<Vec<f64>> = Vec::new();
            for repetition in 0..repetitions {
                let sample = edge
                    .block_on(run(&fixture, &edge, shape, count, operations))
                    .unwrap();
                let metrics = metrics(&sample);
                if groups.is_empty() {
                    groups = metrics
                        .iter()
                        .map(|(name, unit, lower, _)| {
                            if *lower {
                                Group::lower_better(*name, *unit)
                            } else {
                                Group::higher_better(*name, *unit)
                            }
                            .over("readers")
                        })
                        .collect();
                }
                values.resize_with(metrics.len(), Vec::new);
                println!(
                    "{}",
                    serde_json::json!({
                        "baseline_sample": {
                            "workload": shape.name(), "placement": format!("{placement:?}"),
                            "readers": count, "repetition": repetition,
                            "requests": sample.latencies.len(),
                            "elapsed_seconds": sample.elapsed.as_secs_f64(),
                            "metrics": metrics.iter().map(|(name, _, _, value)| (*name, *value)).collect::<std::collections::BTreeMap<_, _>>(),
                        }
                    })
                );
                for (samples, (_, _, _, value)) in values.iter_mut().zip(metrics) {
                    samples.push(value);
                }
            }
            for (group, mut samples) in groups.iter_mut().zip(values) {
                let (lo, hi) = min_max(&samples);
                group.rows.push(
                    Row::new(count.to_string(), median(&mut samples))
                        .range(lo, hi)
                        .at(count as f64),
                );
            }
        }
        let mut family = Family::new(
            format!("Concurrent reads: {}{label}", shape.name()),
            format!("On-disk store on the worker pool, {DOCUMENTS} user documents and {CHUNK_DOCUMENTS} chunk documents, warmed; up to {operations} requests per reader; {repetitions} repetitions; the pool and the network runtime placed as {placement:?}. Requests go through the HTTP router as a server builds it, without sockets, signing or ACP. Pool tasks count every task the pool started per read."),
        )
        .trust(if quiet { Trust::Clean } else { Trust::Contaminated });
        for group in groups {
            family = family.group(group);
        }
        family.emit(&format!("{prefix}_{}", shape.name()));
    }
    edge.block_on(fixture.store.close()).unwrap().unwrap();
    fixture.pool.shutdown_blocking().unwrap();
    server.shutdown().unwrap();
}
