//! Comprehensive 7-suite `--release` embeddability evaluation: Volcano vs `sagax`.
//!
//! Run with:
//! `cargo bench -p benches --bench sagax_embed_eval`

use std::alloc::{GlobalAlloc, Layout};
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crdt::stored::document_from_storage;
use crdt::Crdts;
use db::DB;
use defra_core::RequestContext;
use document::{Document, NormalValue};
use mimalloc::MiMalloc;
use query::document::documents_to_plan_docs;
use query::fetcher::DocFetcher;
use query::mutator::DocMutator;
use query::DocumentMapping;
use query::sagax_bridge::exec::{compile_collection_filter, eval_single_doc_raw};
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{parse_query, QueryExecutor, QueryRequest, QueryRunner};
use sagax::{BinaryOp, DataType, Expr, ScalarValue};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use storage::RegolithStore;

struct CountingMiMalloc;

static ALLOC_TRACK: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingMiMalloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ALLOC_TRACK.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        unsafe { MiMalloc.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { MiMalloc.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ALLOC_TRACK.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        unsafe { MiMalloc.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ALLOC_TRACK.load(Ordering::Relaxed) && new_size > layout.size() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add((new_size - layout.size()) as u64, Ordering::Relaxed);
        }
        unsafe { MiMalloc.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingMiMalloc = CountingMiMalloc;

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (R, u64, u64) {
    ALLOC_COUNT.store(0, Ordering::Release);
    ALLOC_BYTES.store(0, Ordering::Release);
    ALLOC_TRACK.store(true, Ordering::Release);
    let out = f();
    ALLOC_TRACK.store(false, Ordering::Release);
    (
        out,
        ALLOC_COUNT.load(Ordering::Acquire),
        ALLOC_BYTES.load(Ordering::Acquire),
    )
}

const USER_SDL: &str = "type User { name: String city: String age: Int }";
const USER_INDEXED_SDL: &str =
    r#"type User { name: String city: String @index(name: "city_idx") age: Int @index(name: "age_idx") }"#;
const WIDE_SDL: &str = r#"
    type WideItem {
        tag: String
        rank: Int
        payload: String
        f01: String f02: String f03: String f04: String f05: String
        f06: String f07: String f08: String f09: String f10: String
        f11: Int f12: Int f13: Int f14: Int f15: Int
        f16: Float f17: Float f18: Boolean f19: Boolean f20: String
    }
"#;

const CORPUS: [usize; 3] = [100, 1_000, 5_000];

const E2E_SHAPES: [(&str, &str, bool); 7] = [
    ("scan_all", "query { User { name city age } }", false),
    ("count_all", "query { COUNT(User: {}) }", true),
    (
        "filter_eq",
        r#"query { User(filter: {city: {_eq: "city-3"}}) { name age } }"#,
        false,
    ),
    (
        "filter_range",
        "query { User(filter: {age: {_gt: 40, _lt: 60}}) { name age } }",
        false,
    ),
    (
        "order_limit",
        "query { User(order: {age: DESC}, limit: 20) { name age } }",
        true,
    ),
    (
        "filter_order_limit",
        r#"query { User(filter: {city: {_eq: "city-3"}}, order: {age: ASC}, limit: 10) { name age } }"#,
        true,
    ),
    (
        "offset_page",
        "query { User(order: {age: ASC}, limit: 25, offset: 50) { name age } }",
        true,
    ),
];

fn canonicalize_unordered(val: &JsonValue) -> JsonValue {
    match val {
        JsonValue::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), canonicalize_unordered(v));
            }
            JsonValue::Object(out)
        }
        JsonValue::Array(arr) => {
            let mut items: Vec<String> = arr
                .iter()
                .map(|x| serde_json::to_string(&canonicalize_unordered(x)).unwrap())
                .collect();
            items.sort();
            JsonValue::Array(
                items
                    .into_iter()
                    .map(|s| serde_json::from_str(&s).unwrap())
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

async fn setup_user_db(
    count: usize,
    indexed: bool,
) -> (
    Arc<DB<RegolithStore>>,
    CollectionVersion,
    QueryRunner<db::AutoCommitFetcher<RegolithStore>>,
    QueryRunner<db::AutoCommitFetcher<RegolithStore>>,
) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    let sdl = if indexed { USER_INDEXED_SDL } else { USER_SDL };
    let version = db
        .add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap()
        .remove(0);
    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
    for seq in 0..count {
        let mut doc = Document::new(version.clone());
        doc.set("name", NormalValue::String(format!("person-{seq}")))
            .unwrap();
        doc.set("city", NormalValue::String(format!("city-{}", seq % 10)))
            .unwrap();
        doc.set("age", NormalValue::Int((seq % 80) as i64 + 18))
            .unwrap();
        mutator.create("User", doc).await.unwrap();
    }
    let rt = Arc::new(SagaxRuntime::new(SagaxConfig {
        compile_threshold_ns: 1,
        force_jit_multi_filter: true,
        ..SagaxConfig::default()
    }));
    let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()]);
    let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()])
        .with_sagax(rt);
    (db, version, volcano, sagax)
}

async fn setup_wide_db(
    count: usize,
) -> (
    Arc<DB<RegolithStore>>,
    CollectionVersion,
    QueryRunner<db::AutoCommitFetcher<RegolithStore>>,
    QueryRunner<db::AutoCommitFetcher<RegolithStore>>,
) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    let version = db
        .add_collection(&RequestContext::ambient(), WIDE_SDL)
        .await
        .unwrap()
        .remove(0);
    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
    for i in 0..count as i64 {
        let mut doc = Document::new(version.clone());
        doc.set("tag", NormalValue::String(format!("tag-{}", i % 10)))
            .unwrap();
        doc.set("rank", NormalValue::Int(i % 200)).unwrap();
        doc.set("payload", NormalValue::String(format!("payload-val-{i}")))
            .unwrap();
        for j in 1..=10 {
            doc.set(&format!("f{j:02}"), NormalValue::String(format!("wide-col-{j}-row-{i}")))
                .unwrap();
        }
        for j in 11..=15 {
            doc.set(&format!("f{j:02}"), NormalValue::Int(i + j)).unwrap();
        }
        doc.set("f16", NormalValue::Float64(i as f64 * 0.25))
            .unwrap();
        doc.set("f17", NormalValue::Float64(i as f64 * 1.75))
            .unwrap();
        doc.set("f18", NormalValue::Bool(i % 2 == 0)).unwrap();
        doc.set("f19", NormalValue::Bool(i % 3 == 0)).unwrap();
        doc.set("f20", NormalValue::String(format!("tail-wide-{i}")))
            .unwrap();
        mutator.create("WideItem", doc).await.unwrap();
    }
    let rt = Arc::new(SagaxRuntime::new(SagaxConfig {
        compile_threshold_ns: 1,
        force_jit_multi_filter: true,
        ..SagaxConfig::default()
    }));
    let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()]);
    let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()])
        .with_sagax(rt);
    (db, version, volcano, sagax)
}

#[derive(Clone, Copy)]
struct Stats {
    p50_us: f64,
    p95_us: f64,
}

fn compute_stats(mut samples_ns: Vec<u128>) -> Stats {
    samples_ns.sort_unstable();
    let n = samples_ns.len();
    let p50 = samples_ns[n / 2] as f64 / 1000.0;
    let p95 = samples_ns[(n * 95) / 100] as f64 / 1000.0;
    Stats {
        p50_us: p50,
        p95_us: p95,
    }
}

fn verify_and_bench(
    volcano: &QueryRunner<db::AutoCommitFetcher<RegolithStore>>,
    sagax: &QueryRunner<db::AutoCommitFetcher<RegolithStore>>,
    gql: &str,
    ordered: bool,
    iters: usize,
) -> (Stats, Stats) {
    workers::block_on(async {
        let v_res = volcano.execute(QueryRequest::new(gql)).await;
        assert!(!v_res.has_errors(), "volcano `{gql}` err: {:?}", v_res.errors);
        let s_res = sagax.execute(QueryRequest::new(gql)).await;
        assert!(!s_res.has_errors(), "sagax `{gql}` err: {:?}", s_res.errors);
        if ordered {
            assert_eq!(v_res.data, s_res.data, "ordered parity mismatch `{gql}`");
        } else {
            assert_eq!(
                canonicalize_unordered(v_res.data.as_ref().unwrap()),
                canonicalize_unordered(s_res.data.as_ref().unwrap()),
                "unordered parity mismatch `{gql}`"
            );
        }
        if let Some(rt) = sagax.sagax_runtime() {
            rt.drain_all_jobs();
        }
        // Warmup runs so GraphQL cache + native JIT are hot.
        for _ in 0..3 {
            let _ = volcano.execute(QueryRequest::new(gql)).await;
            let _ = sagax.execute(QueryRequest::new(gql)).await;
            if let Some(rt) = sagax.sagax_runtime() {
                rt.drain_all_jobs();
            }
        }

        let mut v_samples = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = Instant::now();
            let resp = volcano.execute(QueryRequest::new(gql)).await;
            let dt = t0.elapsed();
            black_box(resp);
            v_samples.push(dt.as_nanos());
        }

        let mut s_samples = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = Instant::now();
            let resp = sagax.execute(QueryRequest::new(gql)).await;
            let dt = t0.elapsed();
            black_box(resp);
            s_samples.push(dt.as_nanos());
        }

        (compute_stats(v_samples), compute_stats(s_samples))
    })
    .unwrap()
}

fn bench_suite_1() {
    println!("\n## Suite 1 — Canonical `query_e2e` Shapes (100 / 1,000 / 5,000 docs)");
    println!("| Corpus | Shape | Volcano p50 (µs) | Sagax p50 (µs) | Speedup (p50) | Volcano p95 (µs) | Sagax p95 (µs) |");
    println!("|---:|---|---:|---:|---:|---:|---:|");
    for &n in &CORPUS {
        let (_, _, volcano, sagax) = workers::block_on(setup_user_db(n, false)).unwrap();
        let iters = if n >= 5_000 { 15 } else if n >= 1_000 { 25 } else { 50 };
        for &(name, gql, ordered) in &E2E_SHAPES {
            let (vs, ss) = verify_and_bench(&volcano, &sagax, gql, ordered, iters);
            let speedup = vs.p50_us / ss.p50_us.max(0.001);
            println!(
                "| {n} | `{name}` | {:.1} | {:.1} | **{:.2}x** | {:.1} | {:.1} |",
                vs.p50_us, ss.p50_us, speedup, vs.p95_us, ss.p95_us
            );
        }
    }
}

fn bench_suite_2() {
    println!("\n## Suite 2 — Indexed Queries (`@index` on `city`, `age`)");
    println!("| Corpus | Shape | Volcano p50 (µs) | Sagax p50 (µs) | Speedup (p50) | Volcano p95 (µs) | Sagax p95 (µs) |");
    println!("|---:|---|---:|---:|---:|---:|---:|");
    let indexed_shapes: [(&str, &str, bool); 4] = [
        (
            "filter_eq_indexed",
            r#"query { User(filter: {city: {_eq: "city-3"}}) { name age } }"#,
            false,
        ),
        (
            "filter_range_indexed",
            "query { User(filter: {age: {_gt: 40, _lt: 55}}) { name age } }",
            false,
        ),
        (
            "order_limit_indexed",
            "query { User(order: {age: DESC}, limit: 20) { name age } }",
            true,
        ),
        (
            "filter_order_limit_indexed",
            r#"query { User(filter: {city: {_eq: "city-3"}}, order: {age: ASC}, limit: 10) { name age } }"#,
            true,
        ),
    ];
    for &n in &[1_000usize, 5_000usize] {
        let (_, _, volcano, sagax) = workers::block_on(setup_user_db(n, true)).unwrap();
        let iters = if n >= 5_000 { 20 } else { 30 };
        for &(name, gql, ordered) in &indexed_shapes {
            let (vs, ss) = verify_and_bench(&volcano, &sagax, gql, ordered, iters);
            let speedup = vs.p50_us / ss.p50_us.max(0.001);
            println!(
                "| {n} | `{name}` | {:.1} | {:.1} | **{:.2}x** | {:.1} | {:.1} |",
                vs.p50_us, ss.p50_us, speedup, vs.p95_us, ss.p95_us
            );
        }
    }
}

fn bench_suite_3() {
    println!("\n## Suite 3 — Wide 20-Field Documents (5,000 docs, staged column decode)");
    println!("| Corpus | Shape | Volcano p50 (µs) | Sagax p50 (µs) | Speedup (p50) | Volcano p95 (µs) | Sagax p95 (µs) |");
    println!("|---:|---|---:|---:|---:|---:|---:|");
    let (_, _, volcano, sagax) = workers::block_on(setup_wide_db(5_000)).unwrap();
    let shapes: [(&str, &str, bool); 2] = [
        (
            "wide_filter_2proj",
            r#"query { WideItem(filter: {tag: {_eq: "tag-3"}, rank: {_lt: 50}}) { tag payload } }"#,
            false,
        ),
        (
            "wide_order_limit",
            "query { WideItem(order: {rank: DESC}, limit: 20) { tag rank payload } }",
            true,
        ),
    ];
    for &(name, gql, ordered) in &shapes {
        let (vs, ss) = verify_and_bench(&volcano, &sagax, gql, ordered, 15);
        let speedup = vs.p50_us / ss.p50_us.max(0.001);
        println!(
            "| 5000 | `{name}` | {:.1} | {:.1} | **{:.2}x** | {:.1} | {:.1} |",
            vs.p50_us, ss.p50_us, speedup, vs.p95_us, ss.p95_us
        );
    }
}

fn bench_suite_4() {
    println!("\n## Suite 4 — `groupBy` & Top-Level Aggregations (1,000 / 5,000 docs)");
    println!("| Corpus | Shape | Volcano p50 (µs) | Sagax p50 (µs) | Speedup (p50) | Volcano p95 (µs) | Sagax p95 (µs) |");
    println!("|---:|---|---:|---:|---:|---:|---:|");
    let agg_shapes: [(&str, &str, bool); 7] = [
        (
            "groupby_count",
            "query { User(groupBy: [city]) { city c: COUNT(GROUP: {}) } }",
            false,
        ),
        (
            "groupby_sum_avg",
            "query { User(groupBy: [city]) { city s: SUM(GROUP: {field: age}) a: AVG(GROUP: {field: age}) } }",
            false,
        ),
        (
            "groupby_order_limit",
            "query { User(groupBy: [city], order: {city: ASC}, limit: 5) { city c: COUNT(GROUP: {}) } }",
            true,
        ),
        ("top_sum", "query { SUM(User: {field: age}) }", true),
        ("top_avg", "query { AVG(User: {field: age}) }", true),
        ("top_min", "query { MIN(User: {field: age}) }", true),
        ("top_max", "query { MAX(User: {field: age}) }", true),
    ];
    for &n in &[1_000usize, 5_000usize] {
        let (_, _, volcano, sagax) = workers::block_on(setup_user_db(n, false)).unwrap();
        let iters = if n >= 5_000 { 15 } else { 25 };
        for &(name, gql, ordered) in &agg_shapes {
            let (vs, ss) = verify_and_bench(&volcano, &sagax, gql, ordered, iters);
            let speedup = vs.p50_us / ss.p50_us.max(0.001);
            println!(
                "| {n} | `{name}` | {:.1} | {:.1} | **{:.2}x** | {:.1} | {:.1} |",
                vs.p50_us, ss.p50_us, speedup, vs.p95_us, ss.p95_us
            );
        }
    }
}

fn bench_suite_5() {
    println!("\n## Suite 5 — Subscription / Single-Doc Event Evaluation (`DFV\\x01` raw vs CRDT materialize)");
    let (db, version, _, _) = workers::block_on(setup_user_db(100, false)).unwrap();
    let ver_arc = Arc::new(version.clone());
    let fetcher = db::AutoCommitFetcher::new(db);
    let raw_docs = workers::block_on(async {
        let mut stream = fetcher
            .open_raw_collection_stream("User", false, false, None)
            .await
            .unwrap()
            .unwrap();
        let mut all = Vec::new();
        loop {
            let page = stream
                .next_page(
                    query::fetcher::RAW_PAGE_MAX_DOCS,
                    query::fetcher::RAW_PAGE_MAX_BYTES,
                )
                .await
                .unwrap();
            if page.is_empty() {
                break;
            }
            all.extend(page);
        }
        stream.close().await.unwrap();
        all
    })
    .unwrap();

    // Volcano path setup
    let selects = parse_query(r#"query { User(filter: {age: {_gt: 45}}) { name } }"#).unwrap();
    let select = &selects[0];
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "age");
    let filter = select.filter.clone().unwrap();
    let crdts = Crdts::default();

    // Sagax raw single-doc filter setup
    let rt = SagaxRuntime::new(SagaxConfig {
        compile_threshold_ns: 1,
        force_jit_multi_filter: true,
        ..SagaxConfig::default()
    });
    let plan_bytes = compile_collection_filter(
        &rt,
        &ver_arc,
        &["age"],
        Expr::Binary {
            op: BinaryOp::Gt,
            left: Box::new(Expr::Column(0)),
            right: Box::new(Expr::Param(0)),
        },
        vec![DataType::Int64],
    )
    .unwrap();
    let params = [ScalarValue::Int64(45)];
    let col_engine = rt.collection_engine(&ver_arc).unwrap();
    // Warm & trigger JIT compile
    for entry in &raw_docs {
        let _ = eval_single_doc_raw(&rt, &ver_arc, &plan_bytes, &params, &entry.raw_bytes, None).unwrap();
    }
    col_engine.drain_background_jobs();

    // Verify exact boolean parity on every document
    let age_idx = mapping.first_index_of_name("age").unwrap();
    for entry in &raw_docs {
        let doc = document_from_storage(&entry.raw_bytes, ver_arc.clone(), &crdts).unwrap();
        let fields = vec![doc
            .get("age")
            .map(|nv| query::json_convert::normal_value_to_json(nv).unwrap())];
        let mut pfields = vec![None; mapping.next_index()];
        pfields[age_idx] = fields[0].clone();
        let v_match = filter.matches(&pfields, &mapping).unwrap();
        let s_match =
            eval_single_doc_raw(&rt, &ver_arc, &plan_bytes, &params, &entry.raw_bytes, None).unwrap();
        assert_eq!(v_match, s_match);
    }

    let rounds = 200;
    let t0 = Instant::now();
    let mut v_hits = 0usize;
    for _ in 0..rounds {
        for entry in &raw_docs {
            let doc = document_from_storage(&entry.raw_bytes, ver_arc.clone(), &crdts).unwrap();
            let pdocs = documents_to_plan_docs(&[doc], &mapping).unwrap();
            let fields: Vec<Option<JsonValue>> = (0..mapping.next_index())
                .map(|i| pdocs[0].get(i).cloned())
                .collect();
            if filter.matches(&fields, &mapping).unwrap() {
                v_hits += 1;
            }
        }
    }
    let v_ns_per_ev = t0.elapsed().as_nanos() as f64 / (rounds * raw_docs.len()) as f64;

    let t1 = Instant::now();
    let mut s_hits = 0usize;
    for _ in 0..rounds {
        for entry in &raw_docs {
            if eval_single_doc_raw(&rt, &ver_arc, &plan_bytes, &params, &entry.raw_bytes, None).unwrap() {
                s_hits += 1;
            }
        }
    }
    let s_ns_per_ev = t1.elapsed().as_nanos() as f64 / (rounds * raw_docs.len()) as f64;
    assert_eq!(v_hits, s_hits);
    println!("| Metric | Volcano (ns/event) | Sagax Raw (ns/event) | Speedup |");
    println!("|---|---:|---:|---:|");
    println!(
        "| `single_doc_filter` | {:.1} ns ({:.2} µs) | {:.1} ns ({:.2} µs) | **{:.2}x** |",
        v_ns_per_ev,
        v_ns_per_ev / 1000.0,
        s_ns_per_ev,
        s_ns_per_ev / 1000.0,
        v_ns_per_ev / s_ns_per_ev.max(0.1)
    );
}

fn bench_suite_6() {
    println!("\n## Suite 6 — Cold Compile, Cache Hit & PINC Dissemination Overhead");
    let (db, version, _, _) = workers::block_on(setup_user_db(100, false)).unwrap();
    let ver_arc = Arc::new(version.clone());
    let gql = r#"query { User(filter: {age: {_gt: 35}}, order: {age: ASC}) { name age } }"#;

    let rt_a = Arc::new(SagaxRuntime::new(SagaxConfig {
        compile_threshold_ns: 1,
        force_jit_multi_filter: true,
        ..SagaxConfig::default()
    }));
    let rt_b = Arc::new(SagaxRuntime::new(SagaxConfig::default()));

    let t_lower = Instant::now();
    let plan_bytes = rt_a
        .lower_query_plan_bytes(gql, &ver_arc)
        .unwrap()
        .expect("lowerable");
    let lower_us = t_lower.elapsed().as_nanos() as f64 / 1000.0;

    let runner_a = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version])
        .with_sagax(rt_a.clone());

    let t_cold = Instant::now();
    let _ = workers::block_on(runner_a.execute(QueryRequest::new(gql))).unwrap();
    rt_a.drain_all_jobs();
    let cold_exec_us = t_cold.elapsed().as_nanos() as f64 / 1000.0;

    let t_export = Instant::now();
    let wire = rt_a
        .export_plan_artifact(&ver_arc, &plan_bytes, false)
        .unwrap()
        .expect("artifact");
    let export_us = t_export.elapsed().as_nanos() as f64 / 1000.0;

    let t_import = Instant::now();
    let _ = rt_b.import_plan_artifact(&ver_arc, &wire).unwrap();
    let import_us = t_import.elapsed().as_nanos() as f64 / 1000.0;

    let mut warm_ns = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let resp = workers::block_on(runner_a.execute(QueryRequest::new(gql))).unwrap();
        let dt = t0.elapsed();
        black_box(resp);
        warm_ns.push(dt.as_nanos());
    }
    let warm = compute_stats(warm_ns);

    println!("| Metric | Value |");
    println!("|---|---:|");
    println!("| Parse + lower to `PlanBytes` | {:.1} µs ({} bytes) |", lower_us, plan_bytes.len());
    println!("| Cold first run + JIT background compile | {:.1} µs |", cold_exec_us);
    println!("| Warm GraphQL-cached query p50 | {:.1} µs |", warm.p50_us);
    println!("| PINC `export_plan_artifact` | {:.1} µs ({} bytes wire) |", export_us, wire.len());
    println!("| PINC `import_plan_artifact` (Peer B validate+lower+verify) | {:.1} µs |", import_us);
}

fn bench_suite_7() {
    println!("\n## Suite 7 — Heap Allocation Audit (5,000 docs, per-query exact MiMalloc count)");
    println!("| Shape | Volcano Allocs | Sagax Allocs | Alloc Reduction | Volcano Bytes | Sagax Bytes | Byte Reduction |");
    println!("|---|---:|---:|---:|---:|---:|---:|");
    let (_, _, volcano, sagax) = workers::block_on(setup_user_db(5_000, false)).unwrap();
    let (_, _, w_volcano, w_sagax) = workers::block_on(setup_wide_db(5_000)).unwrap();

    let audit_cases: [(&str, &QueryRunner<db::AutoCommitFetcher<RegolithStore>>, &QueryRunner<db::AutoCommitFetcher<RegolithStore>>, &str); 5] = [
        ("count_all", &volcano, &sagax, "query { COUNT(User: {}) }"),
        ("filter_eq", &volcano, &sagax, r#"query { User(filter: {city: {_eq: "city-3"}}) { name age } }"#),
        ("order_limit", &volcano, &sagax, "query { User(order: {age: DESC}, limit: 20) { name age } }"),
        ("groupby_count", &volcano, &sagax, "query { User(groupBy: [city]) { city c: COUNT(GROUP: {}) } }"),
        ("wide_filter", &w_volcano, &w_sagax, r#"query { WideItem(filter: {tag: {_eq: "tag-3"}, rank: {_lt: 50}}) { tag payload } }"#),
    ];

    for (name, v_r, s_r, gql) in audit_cases {
        // Warm caches first outside measurement
        workers::block_on(async {
            let _ = v_r.execute(QueryRequest::new(gql)).await;
            let _ = s_r.execute(QueryRequest::new(gql)).await;
            if let Some(rt) = s_r.sagax_runtime() {
                rt.drain_all_jobs();
            }
        })
        .unwrap();

        let (v_res, v_allocs, v_bytes) = measure_allocs(|| workers::block_on(v_r.execute(QueryRequest::new(gql))).unwrap());
        let (s_res, s_allocs, s_bytes) = measure_allocs(|| workers::block_on(s_r.execute(QueryRequest::new(gql))).unwrap());
        black_box((v_res, s_res));
        let alloc_red = v_allocs as f64 / s_allocs.max(1) as f64;
        let byte_red = v_bytes as f64 / s_bytes.max(1) as f64;
        println!(
            "| `{name}` | {v_allocs} | {s_allocs} | **{alloc_red:.1}x fewer** | {v_bytes} | {s_bytes} | **{byte_red:.1}x less** |"
        );
    }
}

fn main() {
    let start = Instant::now();
    println!("# Sagax Embedded Evaluation Benchmark (`--release`)");
    bench_suite_1();
    bench_suite_2();
    bench_suite_3();
    bench_suite_4();
    bench_suite_5();
    bench_suite_6();
    bench_suite_7();
    let total = start.elapsed();
    println!("\nCompleted all 7 suites in {:.2}s (zero failures).", total.as_secs_f64());
}
