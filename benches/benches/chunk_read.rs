//! End-to-end chunk read latency (p50 and p99) over reused and fresh
//! `QueryRunner` instances (#3594).
//!
//! ```text
//! cargo bench -p benches --bench chunk_read --profile release-fast
//! ```
//!
//! Measures both read paths that verify a chunk against its parent's current
//! text (`ChunkGate` for `Article__body_chunk` and `chunk_readable` for
//! `_commits`):
//!
//! - `chunks_reused_runner`: repeated `Article__body_chunk { hash }` on one
//!   `QueryRunner` after one untimed warmup query;
//! - `chunks_fresh_runner`: `Article__body_chunk { hash }` on a fresh
//!   `QueryRunner` per call;
//! - `commits_reused_runner`: repeated `_commits(docID: …) { cid }` on one
//!   `QueryRunner` after one untimed warmup query;
//! - `commits_fresh_runner`: `_commits(docID: …) { cid }` on a fresh
//!   `QueryRunner` per call.
//!
//! Per-query `ChunkGate` and `ChunkReads` decision maps live for a single
//! execution, so on a tree without a runner-scoped cut cache both runner modes
//! cut the parent text on every query (the baseline). Against a tree with a
//! runner-scoped cut cache (#3594), the reused-runner rows measure cross-query
//! reuse and the fresh-runner rows measure cold-runner miss overhead.
//!
//! Override sizes and counts with `DEFRA_CHUNK_READ_PARAGRAPHS`
//! (comma-separated, default `40,640` for ~4 KiB and ~64 KiB at
//! `maxChars: 512`), `DEFRA_CHUNK_READ_RUNS` (default `200`) and
//! `DEFRA_CHUNK_READ_REPETITIONS` (default `3`). Pass `--test` for a single
//! smoke iteration over all four shapes.

use std::collections::BTreeMap;
use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use defra_perf::emit::{Family, Group, Row, Trust};
use defra_perf::measure::{median, min_max, percentile_ms};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde_json::Value;
use storage::RegolithStore;

mod common;

const CHUNK_COLLECTION: &str = "Article__body_chunk";
const SDL: &str = r#"
    type Article {
        title: String
        body: String @chunk(maxChars: 512)
    }
"#;

type Runner =
    QueryRunner<LensedAutoCommitFetcher<RegolithStore>, DbTransactionRegistry<RegolithStore>>;

#[derive(Clone, Copy)]
enum Shape {
    ChunksReused,
    ChunksFresh,
    CommitsReused,
    CommitsFresh,
}

impl Shape {
    const ALL: [Self; 4] = [
        Self::ChunksReused,
        Self::ChunksFresh,
        Self::CommitsReused,
        Self::CommitsFresh,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::ChunksReused => "chunks_reused_runner",
            Self::ChunksFresh => "chunks_fresh_runner",
            Self::CommitsReused => "commits_reused_runner",
            Self::CommitsFresh => "commits_fresh_runner",
        }
    }

    fn uses_fresh_runner(self) -> bool {
        matches!(self, Self::ChunksFresh | Self::CommitsFresh)
    }
}

struct Fixture {
    db: Arc<DB<RegolithStore>>,
    body_bytes: usize,
    chunk_count: usize,
    chunk_query: String,
    commits_query: String,
    commit_count: usize,
}

impl Fixture {
    fn new_runner(&self) -> Runner {
        QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(Arc::clone(&self.db)),
            DbCollectionProvider::new_arc(Arc::clone(&self.db)),
            Arc::new(DbTransactionRegistry::new(Arc::clone(&self.db))),
        )
    }

    fn query(&self, shape: Shape) -> &str {
        match shape {
            Shape::ChunksReused | Shape::ChunksFresh => &self.chunk_query,
            Shape::CommitsReused | Shape::CommitsFresh => &self.commits_query,
        }
    }

    fn expected_rows(&self, shape: Shape) -> (&'static str, usize) {
        match shape {
            Shape::ChunksReused | Shape::ChunksFresh => (CHUNK_COLLECTION, self.chunk_count),
            Shape::CommitsReused | Shape::CommitsFresh => ("_commits", self.commit_count),
        }
    }
}

fn body_text(paragraphs: usize) -> String {
    (0..paragraphs)
        .map(|index| {
            format!(
                "Article paragraph {index:04}: the chunk splitter fences paragraphs and packs whole sentences up to maxChars."
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

async fn run_checked(runner: &Runner, query: &str, field: &str, expected: Option<usize>) -> Value {
    let response = runner.execute(QueryRequest::new(query)).await;
    assert!(
        response.errors.is_empty(),
        "query failed: {:?}",
        response.errors
    );
    let data = response.data.expect("response data");
    let len = data[field]
        .as_array()
        .unwrap_or_else(|| panic!("missing array field {field} in {data}"))
        .len();
    if let Some(expected) = expected {
        assert_eq!(len, expected, "unexpected row count for {field}");
    } else {
        assert!(len > 0, "expected non-empty rows for {field}");
    }
    data
}

async fn fixture(paragraphs: usize) -> Fixture {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let db = Arc::new(DB::open_from_arc(store).await.expect("a database"));
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .expect("the chunked collection to register");

    let body = body_text(paragraphs);
    let body_bytes = body.len();
    let article_schema = db
        .get_collection("Article")
        .expect("the Article collection to read")
        .expect("the Article collection to exist")
        .schema_arc();
    let mut article = Document::new(article_schema);
    article
        .set("title", NormalValue::String("bench-article".into()))
        .unwrap();
    article.set("body", NormalValue::String(body)).unwrap();
    let mutator = AutoCommitMutator::new(Arc::clone(&db));
    mutator
        .create("Article", article)
        .await
        .expect("the seed Article create to succeed");

    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&db)),
        DbCollectionProvider::new_arc(Arc::clone(&db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(&db))),
    );
    let chunk_data = run_checked(
        &runner,
        "query { Article__body_chunk { _docID hash } }",
        CHUNK_COLLECTION,
        None,
    )
    .await;
    let chunks = chunk_data[CHUNK_COLLECTION].as_array().unwrap();
    let chunk_count = chunks.len();
    let first_chunk_id = chunks[0]["_docID"]
        .as_str()
        .expect("first chunk docID")
        .to_owned();

    let chunk_query = format!("query {{ {CHUNK_COLLECTION} {{ hash }} }}");
    let commits_query = format!(r#"query {{ _commits(docID: "{first_chunk_id}") {{ cid }} }}"#);
    let commits_data = run_checked(&runner, &commits_query, "_commits", None).await;
    let commit_count = commits_data["_commits"].as_array().unwrap().len();

    Fixture {
        db,
        body_bytes,
        chunk_count,
        chunk_query,
        commits_query,
        commit_count,
    }
}

struct Sample {
    elapsed: Duration,
    latencies: Vec<Duration>,
}

async fn measure(fixture: &Fixture, shape: Shape, runs: usize) -> Sample {
    let query = fixture.query(shape);
    let (field, expected) = fixture.expected_rows(shape);
    let mut latencies = Vec::with_capacity(runs);

    if shape.uses_fresh_runner() {
        let mut total = Duration::ZERO;
        for _ in 0..runs {
            // Fresh runner per call so any runner-scoped state starts empty;
            // construction stays outside the timed window.
            let runner = fixture.new_runner();
            let start = Instant::now();
            let data = run_checked(&runner, black_box(query), field, Some(expected)).await;
            let dt = start.elapsed();
            black_box(data);
            total += dt;
            latencies.push(dt);
        }
        Sample {
            elapsed: total,
            latencies,
        }
    } else {
        let runner = fixture.new_runner();
        // One untimed warmup query on the reused runner so runner-scoped state
        // (such as #3594's `ChunkCutCache`) is primed before timing.
        black_box(run_checked(&runner, query, field, Some(expected)).await);
        let mut total = Duration::ZERO;
        for _ in 0..runs {
            let call = Instant::now();
            let data = run_checked(&runner, black_box(query), field, Some(expected)).await;
            let dt = call.elapsed();
            black_box(data);
            total += dt;
            latencies.push(dt);
        }
        Sample {
            elapsed: total,
            latencies,
        }
    }
}

fn metrics(sample: &Sample) -> [(&'static str, &'static str, bool, f64); 3] {
    let queries = sample.latencies.len() as f64;
    [
        (
            "queries",
            "queries/s",
            false,
            queries / sample.elapsed.as_secs_f64(),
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
    ]
}

fn main() {
    let smoke = std::env::args().any(|arg| arg == "--test");
    let sizes = if smoke {
        vec![40]
    } else {
        common::counts("DEFRA_CHUNK_READ_PARAGRAPHS", "40,640")
    };
    let runs = if smoke {
        1
    } else {
        common::positive("DEFRA_CHUNK_READ_RUNS", 200)
    };
    let repetitions = if smoke {
        1
    } else {
        common::positive("DEFRA_CHUNK_READ_REPETITIONS", 3)
    };
    let guard = common::load_guard();
    let rt = common::owned_runtime();

    if !smoke {
        println!(
            "{}",
            serde_json::json!({
                "chunk_read_run": {
                    "revision": common::git(&["rev-parse", "HEAD"]),
                    "dirty": !common::git(&["--no-optional-locks", "status", "--porcelain"]).is_empty(),
                    "host": defra_perf::run_meta::host(),
                    "toolchain": defra_perf::run_meta::toolchain(),
                    "paragraphs": sizes,
                    "runs": runs,
                    "repetitions": repetitions,
                    "load_guard": guard,
                }
            })
        );
    }

    let mut groups: Vec<[Group; 3]> = Shape::ALL
        .iter()
        .map(|shape| {
            [
                Group::higher_better(format!("{} throughput", shape.name()), "queries/s")
                    .over("paragraphs"),
                Group::lower_better(format!("{} latency p50", shape.name()), "ms")
                    .over("paragraphs"),
                Group::lower_better(format!("{} latency p99", shape.name()), "ms")
                    .over("paragraphs"),
            ]
        })
        .collect();

    for &paragraphs in &sizes {
        let fixture = rt.block_on(fixture(paragraphs));
        for (shape_index, &shape) in Shape::ALL.iter().enumerate() {
            let mut values = [Vec::new(), Vec::new(), Vec::new()];
            for repetition in 0..repetitions {
                let sample = rt.block_on(measure(&fixture, shape, runs));
                let measured = metrics(&sample);
                if !smoke {
                    let map: BTreeMap<_, _> = measured
                        .iter()
                        .map(|(name, _, _, value)| (*name, *value))
                        .collect();
                    println!(
                        "{}",
                        serde_json::json!({
                            "chunk_read_sample": {
                                "shape": shape.name(),
                                "paragraphs": paragraphs,
                                "body_bytes": fixture.body_bytes,
                                "chunks": fixture.chunk_count,
                                "repetition": repetition,
                                "runs": sample.latencies.len(),
                                "metrics": map,
                            }
                        })
                    );
                }
                for (series, (_, _, _, value)) in values.iter_mut().zip(measured) {
                    series.push(value);
                }
            }
            for (group, mut samples) in groups[shape_index].iter_mut().zip(values) {
                let (lo, hi) = min_max(&samples);
                group.rows.push(
                    Row::new(paragraphs.to_string(), median(&mut samples))
                        .range(lo, hi)
                        .at(paragraphs as f64),
                );
            }
        }
    }

    if !smoke {
        let mut family = Family::new(
            "Chunk read latency",
            format!(
                "End-to-end Article__body_chunk and _commits queries through QueryRunner with LensedAutoCommitFetcher on an in-memory store; maxChars: 512; {runs} runs per repetition, {repetitions} repetitions."
            ),
        )
        .trust(if guard.passed {
            Trust::Clean
        } else {
            Trust::Contaminated
        });
        for group in groups.into_iter().flatten() {
            family = family.group(group);
        }
        family.emit("chunk_read");
    }
}
