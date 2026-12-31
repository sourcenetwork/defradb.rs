//! End-to-end parity, concurrency, PINC dissemination, and proptest PBT suite
//! comparing Volcano vs embedded `sagax` execution on real `db::DB`.

use std::sync::Arc;

use db::DB;
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use proptest::prelude::*;
use query::mutator::DocMutator;
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use storage::RegolithStore;

const USER_SDL: &str = r#"
    type User {
        name: String
        city: String
        age: Int
        score: Float
        active: Boolean
    }
"#;

const USER_INDEXED_SDL: &str = r#"
    type User {
        name: String
        city: String @index(name: "city_idx")
        age: Int @index(name: "age_idx")
    }
"#;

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

/// A query the compiled engine fails on is answered by the usual path, so a
/// parity test proves nothing about the compiled engine unless none failed.
fn assert_no_compiled_failure(runner: &QueryRunner) {
    let failed = runner
        .sagax_runtime()
        .map_or(0, |runtime| runtime.stats().failed);
    assert_eq!(failed, 0, "compiled runs failed and fell back");
}

async fn run_json(runner: &QueryRunner, gql: &str) -> JsonValue {
    let resp = runner.execute(QueryRequest::new(gql)).await;
    assert_no_compiled_failure(runner);
    assert!(
        !resp.has_errors(),
        "query `{gql}` errored: {:?}",
        resp.errors
    );
    resp.data.expect("response data")
}

async fn setup_users(
    count: usize,
    indexed: bool,
    with_nulls: bool,
) -> (
    Arc<DB>,
    CollectionVersion,
    Arc<db::write::autocommit::AutoCommitMutator>,
    Vec<DocID>,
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
    let mut ids = Vec::with_capacity(count);
    for seq in 0..count {
        let mut doc = Document::new(version.clone());
        doc.set("name", NormalValue::String(format!("person-{seq}")))
            .unwrap();
        if with_nulls && seq % 5 == 0 {
            doc.set("city", NormalValue::Null).unwrap();
        } else {
            doc.set("city", NormalValue::String(format!("city-{}", seq % 7)))
                .unwrap();
        }
        if with_nulls && seq % 7 == 0 {
            doc.set("age", NormalValue::Null).unwrap();
        } else {
            doc.set("age", NormalValue::Int((seq % 60) as i64 + 18))
                .unwrap();
        }
        if !indexed {
            if with_nulls && seq % 4 == 0 {
                doc.set("score", NormalValue::Null).unwrap();
            } else {
                doc.set("score", NormalValue::Float64((seq as f64) * 1.25))
                    .unwrap();
            }
            doc.set("active", NormalValue::Bool(seq % 2 == 0)).unwrap();
        }
        let created = mutator.create("User", doc).await.unwrap();
        ids.push(created.doc_id);
    }
    (db, version, mutator, ids)
}

#[test]
fn sagax_parity_all_core_shapes_nulls_aggs_groupby_docid_deletes() {
    workers::block_on(async {
        let (db, version, mutator, ids) = setup_users(120, false, true).await;
        // Soft-delete every 11th document to verify tombstone filtering parity.
        for (i, id) in ids.iter().enumerate() {
            if i % 11 == 0 {
                mutator.delete("User", id).await.unwrap();
            }
        }

        let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()]);
        let sagax_rt = Arc::new(SagaxRuntime::new(SagaxConfig {
            compile_policy: sagax::CompilePolicy::FirstRun,
            force_jit_multi_filter: true,
            ..SagaxConfig::default()
        }).unwrap());
        let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()])
            .with_sagax(sagax_rt);

        let ordered_queries = [
            "query { User(order: [{age: ASC}, {name: ASC}]) { name age score active } }",
            "query { User(order: [{age: DESC}, {name: ASC}], limit: 15) { name city age } }",
            r#"query { User(filter: {city: {_eq: "city-3"}}, order: [{age: ASC}, {name: ASC}], limit: 10) { name age } }"#,
            "query { User(order: [{age: ASC}, {name: DESC}], limit: 12, offset: 5) { name age } }",
            "query { User(order: {_docID: ASC}, limit: 8) { _docID name } }",
            "query { User(order: [{age: DESC}, {_docID: ASC}], limit: 10) { _docID name age } }",
            "query { COUNT(User: {}) }",
            r#"query { COUNT(User: {filter: {city: {_eq: "city-2"}}}) }"#,
            "query { SUM(User: {field: age}) }",
            "query { AVG(User: {field: age}) }",
            "query { MIN(User: {field: age}) }",
            "query { MAX(User: {field: age}) }",
            "query { SUM(User: {field: score, filter: {age: {_gt: 99999}}}) }",
            "query { AVG(User: {field: score, filter: {age: {_gt: 99999}}}) }",
            "query { MIN(User: {field: age, filter: {age: {_gt: 99999}}}) }",
            "query { MAX(User: {field: age, filter: {age: {_gt: 99999}}}) }",
        ];

        for q in &ordered_queries {
            let v = run_json(&volcano, q).await;
            let answered = sagax.sagax_runtime().unwrap().stats().answered;
            let s_cold = run_json(&sagax, q).await;
            assert_eq!(v, s_cold, "cold mismatch for ordered query `{q}`");
            sagax.sagax_runtime().unwrap().drain_all_jobs();
            let s_warm = run_json(&sagax, q).await;
            assert_eq!(v, s_warm, "warm mismatch for ordered query `{q}`");
            assert_eq!(
                sagax.sagax_runtime().unwrap().stats().answered,
                answered + 2,
                "`{q}` was not answered by the compiled path"
            );
        }

        let unordered_queries = [
            "query { User { _docID name city age score active } }",
            "query { User(filter: {city: {_eq: null}}) { name age } }",
            "query { User(filter: {city: {_neq: null}}) { name city } }",
            "query { User(filter: {age: {_gt: null}}) { name age } }",
            "query { User(filter: {age: {_geq: null}}) { name } }",
            "query { User(filter: {age: {_lt: null}}) { name } }",
            "query { User(filter: {age: {_leq: null}}) { name age } }",
            r#"query { User(filter: {_and: [{age: {_gt: 30}}, {_not: {city: {_eq: "city-1"}}}]}) { name city age } }"#,
            r#"query { User(filter: {city: {_in: ["city-0", "city-4", null]}}) { name city } }"#,
            r#"query { User(filter: {city: {_nin: ["city-0", "city-4"]}}) { name city } }"#,
            r#"query { User(filter: {name: {_like: "person-1%"}}) { name } }"#,
            r#"query { User(groupBy: [city]) { city cnt: COUNT(GROUP: {}) total_age: SUM(GROUP: {field: age}) avg_age: AVG(GROUP: {field: age}) min_age: MIN(GROUP: {field: age}) max_age: MAX(GROUP: {field: age}) } }"#,
            // Nested `GROUP` subselect triggers clean fallback to Volcano.
            "query { User(groupBy: [city]) { city GROUP { name } } }",
            // `_docID` filter query (eager doc_id path).
            &format!(r#"query {{ User(filter: {{_docID: {{_eq: "{}"}}}}) {{ _docID name }} }}"#, ids[3]),
        ];

        for q in &unordered_queries {
            let v = canonicalize_unordered(&run_json(&volcano, q).await);
            let s_cold = canonicalize_unordered(&run_json(&sagax, q).await);
            assert_eq!(v, s_cold, "cold mismatch for unordered query `{q}`");
            sagax.sagax_runtime().unwrap().drain_all_jobs();
            let s_warm = canonicalize_unordered(&run_json(&sagax, q).await);
            assert_eq!(v, s_warm, "warm mismatch for unordered query `{q}`");
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.sum.signed_boundary")]
fn top_level_sum_keeps_the_signed_boundary_in_both_executors() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let version = db
            .add_collection(
                &RequestContext::ambient(),
                "type Value { amount: Float integer: Int payload: JSON }",
            )
            .await
            .unwrap()
            .remove(0);
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        let mut doc = Document::new(version.clone());
        doc.set("amount", NormalValue::Float64(2f64.powi(63)))
            .unwrap();
        doc.set("integer", NormalValue::Int(i64::MAX)).unwrap();
        doc.set("payload", NormalValue::Json(serde_json::json!(3.75)))
            .unwrap();
        mutator.create("Value", doc).await.unwrap();
        for integer in [1, 2] {
            let mut doc = Document::new(version.clone());
            doc.set("amount", NormalValue::Float64(1.0)).unwrap();
            doc.set("integer", NormalValue::Int(integer)).unwrap();
            mutator.create("Value", doc).await.unwrap();
        }

        let volcano = QueryRunner::new(
            db::AutoCommitFetcher::new(db.clone()),
            vec![version.clone()],
        );
        let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version])
            .with_default_sagax()
            .unwrap();
        for runner in [&volcano, &sagax] {
            let float = run_json(
                runner,
                "query { SUM(Value: {field: amount, filter: {integer: {_gt: 2}}}) }",
            )
            .await;
            assert!(float["SUM"].is_f64(), "boundary must not saturate: {float}");
            assert_eq!(float["SUM"].as_f64(), Some(2f64.powi(63)));
            let integer = run_json(
                runner,
                "query { SUM(Value: {field: integer, filter: {integer: {_gt: 2}}}) }",
            )
            .await;
            assert_eq!(integer["SUM"].as_i64(), Some(i64::MAX));
            let whole = run_json(
                runner,
                "query { SUM(Value: {field: amount, filter: {integer: {_lt: 3}}}) }",
            )
            .await;
            assert_eq!(whole["SUM"], serde_json::json!(2));
            let empty = run_json(
                runner,
                "query { SUM(Value: {field: amount, filter: {integer: {_lt: 0}}}) }",
            )
            .await;
            assert_eq!(empty["SUM"], serde_json::json!(0));
            let json = run_json(runner, "query { SUM(Value: {field: payload}) }").await;
            assert_eq!(json["SUM"], serde_json::json!(3.75));
        }
    })
    .unwrap();
}

#[test]
fn sagax_parity_indexed_and_wide_collections_and_empty_collection() {
    workers::block_on(async {
        let (db, version, mutator, ids) = setup_users(150, true, false).await;
        // Soft-delete two documents matching index filters to confirm index tombstones match.
        mutator.delete("User", &ids[3]).await.unwrap();
        mutator.delete("User", &ids[13]).await.unwrap();

        let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()]);
        let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()])
            .with_default_sagax()
            .unwrap();

        let indexed_queries = [
            (r#"query { User(filter: {city: {_eq: "city-3"}}) { name age } }"#, false),
            ("query { User(filter: {age: {_gt: 40, _lt: 55}}) { name age } }", false),
            ("query { User(order: {age: DESC}, limit: 20) { name age } }", true),
            ("query { User(order: {age: ASC}, limit: 10, offset: 5) { name age } }", true),
            (r#"query { User(filter: {city: {_eq: "city-3"}}, order: {age: ASC}, limit: 10) { name age } }"#, true),
        ];

        for &(q, ordered) in &indexed_queries {
            let v = run_json(&volcano, q).await;
            let s = run_json(&sagax, q).await;
            if ordered {
                assert_eq!(v, s, "indexed ordered mismatch `{q}`");
            } else {
                assert_eq!(canonicalize_unordered(&v), canonicalize_unordered(&s), "indexed unordered mismatch `{q}`");
            }
            sagax.sagax_runtime().unwrap().drain_all_jobs();
            let s2 = run_json(&sagax, q).await;
            if ordered {
                assert_eq!(v, s2, "indexed warm mismatch `{q}`");
            } else {
                assert_eq!(canonicalize_unordered(&v), canonicalize_unordered(&s2), "indexed warm mismatch `{q}`");
            }
        }

        // Wide 20-field collection + empty collection aggregates.
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let wdb = Arc::new(DB::open_from_arc(store).await.unwrap());
        let wver = wdb
            .add_collection(&RequestContext::ambient(), WIDE_SDL)
            .await
            .unwrap()
            .remove(0);
        let wmut = Arc::new(db::write::autocommit::AutoCommitMutator::new(wdb.clone()));
        let v_empty = QueryRunner::new(db::AutoCommitFetcher::new(wdb.clone()), vec![wver.clone()]);
        let s_empty = QueryRunner::new(db::AutoCommitFetcher::new(wdb.clone()), vec![wver.clone()])
            .with_default_sagax()
            .unwrap();
        for q in [
            "query { COUNT(WideItem: {}) }",
            "query { SUM(WideItem: {field: rank}) }",
            "query { AVG(WideItem: {field: rank}) }",
            "query { MIN(WideItem: {field: rank}) }",
            "query { MAX(WideItem: {field: rank}) }",
        ] {
            assert_eq!(run_json(&v_empty, q).await, run_json(&s_empty, q).await, "empty agg `{q}`");
        }

        for i in 0..80i64 {
            let mut doc = Document::new(wver.clone());
            doc.set("tag", NormalValue::String(format!("t-{}", i % 8))).unwrap();
            doc.set("rank", NormalValue::Int(i)).unwrap();
            doc.set("payload", NormalValue::String(format!("payload-{i}"))).unwrap();
            for j in 1..=10 {
                doc.set(format!("f{j:02}"), NormalValue::String(format!("s{j}-{i}"))).unwrap();
            }
            for j in 11..=15 {
                doc.set(format!("f{j:02}"), NormalValue::Int(i + j)).unwrap();
            }
            doc.set("f16", NormalValue::Float64(i as f64 * 0.5)).unwrap();
            doc.set("f17", NormalValue::Float64(i as f64 * 1.5)).unwrap();
            doc.set("f18", NormalValue::Bool(i % 2 == 0)).unwrap();
            doc.set("f19", NormalValue::Bool(i % 3 == 0)).unwrap();
            doc.set("f20", NormalValue::String(format!("tail-{i}"))).unwrap();
            wmut.create("WideItem", doc).await.unwrap();
        }
        let wq = r#"query { WideItem(filter: {tag: {_eq: "t-3"}, rank: {_lt: 50}}, order: {rank: DESC}) { tag payload } }"#;
        assert_eq!(run_json(&v_empty, wq).await, run_json(&s_empty, wq).await);
    })
    .unwrap();
}

#[test]
fn sagax_pinc_dissemination_and_concurrent_single_compile_in_defradb() {
    workers::block_on(async {
        let (db, version, _, _) = setup_users(64, false, false).await;
        let ver_arc = Arc::new(version.clone());

        let rt_a = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: sagax::CompilePolicy::FirstRun,
                force_jit_multi_filter: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let rt_b = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: sagax::CompilePolicy::FirstRun,
                force_jit_multi_filter: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );

        let gql = r#"query { User(filter: {age: {_gt: 35}}, order: {age: ASC}) { name age } }"#;
        let plan_bytes = rt_a
            .lower_query_plan_bytes(gql, &ver_arc)
            .unwrap()
            .expect("lowerable");
        let volcano = QueryRunner::new(
            db::AutoCommitFetcher::new(db.clone()),
            vec![version.clone()],
        );
        let expected = run_json(&volcano, gql).await;

        // Concurrent worker threads execute exact same cold query -> exactly one compile.
        let mut handles = Vec::new();
        for _ in 0..8 {
            let db_c = db.clone();
            let v_c = version.clone();
            let rt_c = rt_a.clone();
            let g_c = gql.to_owned();
            handles.push(std::thread::spawn(move || {
                workers::block_on(async {
                    let r = QueryRunner::new(db::AutoCommitFetcher::new(db_c), vec![v_c])
                        .with_sagax(rt_c);
                    run_json(&r, &g_c).await
                })
                .unwrap()
            }));
        }
        for h in handles {
            assert_eq!(h.join().unwrap(), expected);
        }
        rt_a.drain_all_jobs();
        let m_a = rt_a.metrics();
        assert_eq!(
            m_a.cache.compiles, 1,
            "expected one compile across concurrent QueryRunner threads"
        );

        // Export portable PlanArtifact from Peer A and import into Peer B via PINC hook path.
        let wire = rt_a
            .export_plan_artifact(&ver_arc, &plan_bytes, false)
            .unwrap()
            .expect("artifact exported");
        rt_b.import_plan_artifact(&ver_arc, &wire).unwrap();
        assert!(rt_b.disseminator().stats().imported_count >= 1);

        let runner_b = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version])
            .with_sagax(rt_b.clone());
        assert_eq!(run_json(&runner_b, gql).await, expected);
    })
    .unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn proptest_volcano_vs_sagax_random_corpus_and_queries(
        rows in prop::collection::vec(
            (0..5u8, prop::option::of(-50..150i64), prop::bool::ANY),
            5..45
        ),
        city_sel in 0..5u8,
        age_cut in -20..100i64,
        desc in prop::bool::ANY,
        lim in 1..20usize,
        off in 0..6usize,
    ) {
        workers::block_on(async move {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let db = Arc::new(DB::open_from_arc(store).await.unwrap());
            let version = db
                .add_collection(&RequestContext::ambient(), USER_SDL)
                .await
                .unwrap()
                .remove(0);
            let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
            for (idx, (c, age_opt, act)) in rows.into_iter().enumerate() {
                let mut doc = Document::new(version.clone());
                doc.set("name", NormalValue::String(format!("p{idx:03}"))).unwrap();
                doc.set("city", NormalValue::String(format!("c{c}"))).unwrap();
                match age_opt {
                    Some(a) => doc.set("age", NormalValue::Int(a)).unwrap(),
                    None => doc.set("age", NormalValue::Null).unwrap(),
                }
                doc.set("score", NormalValue::Float64(idx as f64 * 0.5)).unwrap();
                doc.set("active", NormalValue::Bool(act)).unwrap();
                mutator.create("User", doc).await.unwrap();
            }

            let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()]);
            let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version])
                .with_default_sagax()
            .unwrap();

            let dir = if desc { "DESC" } else { "ASC" };
            let q_ord = format!(
                r#"query {{ User(filter: {{city: {{_eq: "c{city_sel}"}}, age: {{_gt: {age_cut}}}}}, order: [{{age: {dir}}}, {{name: ASC}}], limit: {lim}, offset: {off}) {{ name age score active }} }}"#
            );
            let q_gb = "query { User(groupBy: [city]) { city c: COUNT(GROUP: {}) s: SUM(GROUP: {field: age}) } }";
            let q_agg = format!("query {{ SUM(User: {{field: age, filter: {{age: {{_gte: {age_cut}}}}}}}) }}");

            prop_assert_eq!(run_json(&volcano, &q_ord).await, run_json(&sagax, &q_ord).await);
            prop_assert_eq!(
                canonicalize_unordered(&run_json(&volcano, q_gb).await),
                canonicalize_unordered(&run_json(&sagax, q_gb).await)
            );
            prop_assert_eq!(run_json(&volcano, &q_agg).await, run_json(&sagax, &q_agg).await);
            Ok::<(), TestCaseError>(())
        }).unwrap()?;
    }
}

#[test]
fn sagax_show_deleted_preserves_live_and_deleted_flags() {
    workers::block_on(async {
        let (db, version, mutator, ids) = setup_users(12, false, false).await;
        for id in ids.iter().step_by(3) {
            mutator.delete("User", id).await.unwrap();
        }

        let volcano = QueryRunner::new(
            db::AutoCommitFetcher::new(db.clone()),
            vec![version.clone()],
        );
        let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db), vec![version])
            .with_default_sagax()
            .unwrap();

        for q in [
            "query { User { name _deleted } }",
            "query { User(showDeleted: true) { name _deleted } }",
            "query { User(showDeleted: true) { _docID name _deleted } }",
            "query { User(showDeleted: true, order: [{name: ASC}]) { _deleted name age } }",
        ] {
            let v = canonicalize_unordered(&run_json(&volcano, q).await);
            let s = canonicalize_unordered(&run_json(&sagax, q).await);
            assert_eq!(v, s, "showDeleted mismatch for {q}");
        }

        // Explicitly confirm live records stay `_deleted: false` even without `_docID`.
        let sagax_only = run_json(
            &sagax,
            "query { User(showDeleted: true) { name _deleted } }",
        )
        .await;
        let rows = sagax_only["User"].as_array().unwrap();
        assert_eq!(rows.len(), 12);
        let deleted_count = rows.iter().filter(|r| r["_deleted"] == true).count();
        let live_count = rows.iter().filter(|r| r["_deleted"] == false).count();
        assert_eq!(deleted_count, 4);
        assert_eq!(live_count, 8);
    })
    .unwrap();
}

#[test]
fn sagax_streaming_multi_page_collection_and_index() {
    workers::block_on(async {
        // Exceed RAW_PAGE_MAX_DOCS (256) to force multi-page streaming + worker yields.
        let count = 320;

        // 1. Unindexed multi-page streaming (collection scan + filter + sort/limit + late _docID)
        let (db_flat, ver_flat, _, _) = setup_users(count, false, true).await;
        let v_flat = QueryRunner::new(
            db::AutoCommitFetcher::new(db_flat.clone()),
            vec![ver_flat.clone()],
        );
        let s_flat = QueryRunner::new(db::AutoCommitFetcher::new(db_flat), vec![ver_flat])
            .with_default_sagax()
            .unwrap();

        for q in [
            "query { User { _docID name age } }",
            "query { User(filter: {age: {_gt: 50}}) { name age score } }",
            "query { User(order: [{name: DESC}], limit: 15, offset: 5) { _docID name } }",
            "query { User(groupBy: [city]) { city cnt: COUNT(GROUP: {}) } }",
        ] {
            assert_eq!(
                canonicalize_unordered(&run_json(&v_flat, q).await),
                canonicalize_unordered(&run_json(&s_flat, q).await),
                "multi-page flat parity mismatch for {q}"
            );
        }

        // 2. Indexed multi-page streaming + early limit cutoff
        let (db_idx, ver_idx, _, _) = setup_users(count, true, true).await;
        let v_idx =
            QueryRunner::new(db::AutoCommitFetcher::new(db_idx.clone()), vec![ver_idx.clone()]);
        let s_idx = QueryRunner::new(db::AutoCommitFetcher::new(db_idx), vec![ver_idx])
            .with_default_sagax()
            .unwrap();

        for q in [
            r#"query { User(filter: {city: {_eq: "city-2"}}) { _docID name city } }"#,
            "query { User(filter: {age: {_gte: 30}}, order: [{age: ASC}, {name: ASC}], limit: 270) { _docID name age } }",
            "query { User(order: [{age: DESC}], limit: 12) { _docID name age } }",
        ] {
            assert_eq!(
                run_json(&v_idx, q).await,
                run_json(&s_idx, q).await,
                "multi-page indexed parity mismatch for {q}"
            );
        }
    })
    .unwrap();
}

#[test]
fn sagax_multi_operation_graphql_cache_respects_operation_name() {
    workers::block_on(async {
        let (db, version, _, _) = setup_users(10, false, false).await;
        let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db), vec![version])
            .with_default_sagax()
            .unwrap();
        let doc = r#"
            query Young { User(filter: {age: {_lt: 22}}, order: [{name: ASC}]) { name age } }
            query Old { User(filter: {age: {_gte: 22}}, order: [{name: ASC}]) { name age } }
        "#;

        let mut req_young = QueryRequest::new(doc);
        req_young.operation_name = Some("Young".to_owned());
        let resp_young = sagax.execute(req_young).await;
        assert!(!resp_young.has_errors(), "{:?}", resp_young.errors);
        let young_rows = resp_young.data.unwrap()["User"].as_array().unwrap().clone();

        let mut req_old = QueryRequest::new(doc);
        req_old.operation_name = Some("Old".to_owned());
        let resp_old = sagax.execute(req_old).await;
        assert!(!resp_old.has_errors(), "{:?}", resp_old.errors);
        let old_rows = resp_old.data.unwrap()["User"].as_array().unwrap().clone();

        assert_eq!(young_rows.len() + old_rows.len(), 10);
        assert_ne!(young_rows, old_rows);
        assert_no_compiled_failure(&sagax);
    })
    .unwrap();
}

#[test]
fn sagax_pinc_disseminator_event_queue_is_bounded() {
    workers::block_on(async {
        let (db, version, _, _) = setup_users(5, false, false).await;
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner =
            QueryRunner::new(db::AutoCommitFetcher::new(db), vec![version]).with_sagax(rt.clone());

        let fields = ["name", "city", "age", "score", "active", "_docID"];
        for ordered in [false, true] {
            for mask in 1..40u8 {
                let mut selected = Vec::new();
                for (bit, field) in fields.iter().enumerate() {
                    if (mask & (1u8 << bit)) != 0 {
                        selected.push(*field);
                    }
                }
                let order_arg = if ordered {
                    "(order: [{name: ASC}])"
                } else {
                    ""
                };
                let gql = format!("query {{ User{order_arg} {{ {} }} }}", selected.join(" "));
                let _ = run_json(&runner, &gql).await;
            }
        }
        rt.drain_all_jobs();

        let stats = rt.disseminator().stats();
        assert!(
            stats.lowered_count > query::sagax_bridge::MAX_PINC_EVENT_QUEUE_ITEMS as u64,
            "expected > {} lowered plans, got {}",
            query::sagax_bridge::MAX_PINC_EVENT_QUEUE_ITEMS,
            stats.lowered_count
        );
        assert!(stats.dropped_events > 0);
        assert!(
            rt.disseminator().buffered_bytes() <= query::sagax_bridge::MAX_PINC_EVENT_QUEUE_BYTES
        );
        let drained = rt.disseminator().drain_events();
        assert!(drained.len() <= query::sagax_bridge::MAX_PINC_EVENT_QUEUE_ITEMS);
        assert_eq!(rt.disseminator().buffered_bytes(), 0);
    })
    .unwrap();
}

const PET_SDL: &str = r#"
    type Pet {
        title: String
        weight: Float
        legs: Int
    }
"#;

async fn open_versions(sdl: &str) -> (Arc<DB>, Vec<CollectionVersion>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    let versions = db
        .add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    (db, versions)
}

#[test]
fn sagax_one_engine_serves_two_collections() {
    workers::block_on(async {
        let (db, versions) = open_versions(&format!("{USER_SDL}{PET_SDL}")).await;
        let user = versions.iter().find(|v| v.name == "User").unwrap().clone();
        let pet = versions.iter().find(|v| v.name == "Pet").unwrap().clone();
        let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
        for seq in 0..20i64 {
            let mut u = Document::new(user.clone());
            u.set("name", NormalValue::String(format!("person-{seq}"))).unwrap();
            u.set("age", NormalValue::Int(seq + 18)).unwrap();
            mutator.create("User", u).await.unwrap();
            let mut p = Document::new(pet.clone());
            p.set("title", NormalValue::String(format!("pet-{seq}"))).unwrap();
            p.set("legs", NormalValue::Int(seq % 5)).unwrap();
            p.set("weight", NormalValue::Float64(seq as f64 * 0.75)).unwrap();
            mutator.create("Pet", p).await.unwrap();
        }

        let rt = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: sagax::CompilePolicy::FirstRun,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.clone());
        let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.clone()).with_sagax(rt.clone());

        for q in [
            "query { User(filter: {age: {_gt: 25}}, order: [{age: DESC}], limit: 9) { name age } }",
            "query { Pet(filter: {legs: {_lt: 3}}, order: [{weight: ASC}], limit: 9) { title weight } }",
        ] {
            assert_eq!(run_json(&volcano, q).await, run_json(&sagax, q).await, "{q}");
        }
        // Registering a collection changes the layout digest, so the first plan is prepared again.
        for q in [
            "query { User(filter: {age: {_gt: 25}}, order: [{age: DESC}], limit: 9) { name age } }",
            "query { Pet(filter: {legs: {_lt: 3}}, order: [{weight: ASC}], limit: 9) { title weight } }",
        ] {
            assert_eq!(run_json(&volcano, q).await, run_json(&sagax, q).await, "{q}");
        }
        rt.drain_all_jobs();

        let user_id = rt.collection_id(&Arc::new(user)).unwrap();
        let pet_id = rt.collection_id(&Arc::new(pet)).unwrap();
        assert_ne!(user_id, pet_id);
        assert!(rt.metrics().cache.index_len >= 2);
        assert!(rt.disseminator().stats().lowered_count >= 2);
    })
    .unwrap();
}

#[test]
fn sagax_concurrent_registration_converges() {
    workers::block_on(async {
        let sdl: String = (0..8)
            .map(|i| format!("type Col{i} {{ name: String rank: Int extra{i}: Float }}\n"))
            .collect();
        let (_db, versions) = open_versions(&sdl).await;
        assert_eq!(versions.len(), 8);
        let versions: Vec<Arc<CollectionVersion>> = versions.into_iter().map(Arc::new).collect();
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());

        let handles: Vec<_> = versions
            .iter()
            .map(|v| {
                let rt = rt.clone();
                let v = v.clone();
                std::thread::spawn(move || rt.collection_id(&v).unwrap())
            })
            .collect();
        let mut ids: Vec<u32> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 8);

        for v in &versions {
            let gql = format!(
                "query {{ {}(filter: {{rank: {{_gt: 3}}}}, order: {{rank: ASC}}) {{ name rank }} }}",
                v.name
            );
            assert!(
                rt.lower_query_plan_bytes(&gql, v).unwrap().is_some(),
                "{} did not lower",
                v.name
            );
        }
    })
    .unwrap();
}

fn dir_stats(dir: &std::path::Path) -> (usize, u64) {
    let mut sgax = 0;
    let mut total = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        total += entry.metadata().unwrap().len();
        if entry.path().extension().is_some_and(|e| e == "sgax") {
            sgax += 1;
        }
    }
    (sgax, total)
}

#[test]
fn sagax_disk_cache_survives_reopen_and_respects_cap() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let cap = 16 * 1024 * 1024u64;
        let config = || SagaxConfig {
            cache_dir: Some(dir.path().to_path_buf()),
            max_disk_bytes: cap,
            compile_policy: sagax::CompilePolicy::FirstRun,
            force_jit_multi_filter: true,
            ..SagaxConfig::default()
        };
        let (db, version, _, _) = setup_users(40, false, false).await;
        let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()]);
        let queries = [
            "query { User(filter: {age: {_gt: 30}}, order: [{age: ASC}, {name: ASC}]) { name age } }",
            "query { User(order: [{name: DESC}], limit: 7) { name city } }",
            "query { COUNT(User: {filter: {active: {_eq: true}}}) }",
        ];

        {
            let rt = Arc::new(SagaxRuntime::new(config()).unwrap());
            let runner = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()])
                .with_sagax(rt.clone());
            for q in queries {
                assert_eq!(run_json(&volcano, q).await, run_json(&runner, q).await, "{q}");
            }
            rt.drain_all_jobs();
            }
        let (files, total) = dir_stats(dir.path());
        assert!(files >= 1, "no .sgax file written");
        assert!(total <= cap, "cache dir is {total} bytes, cap {cap}");

        let rt = Arc::new(SagaxRuntime::new(config()).unwrap());
        // Recovery matches stored plans against the registered collections, so register first.
        rt.collection_id(&Arc::new(version.clone())).unwrap();
        rt.drain_all_jobs();
        let runner = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()])
            .with_sagax(rt.clone());
        for q in queries {
            assert_eq!(run_json(&volcano, q).await, run_json(&runner, q).await, "{q}");
        }
        rt.drain_all_jobs();
        assert!(
            rt.disseminator().stats().loaded_count >= 1,
            "no plan was loaded from disk"
        );
        let (_, total) = dir_stats(dir.path());
        assert!(total <= cap);
    })
    .unwrap();
}

#[test]
fn sagax_binding_ids_are_stable_and_distinct() {
    workers::block_on(async {
        let sdl: String = (0..12)
            .map(|i| format!("type Item{i} {{ name: String n{i}: Int }}\n"))
            .collect();
        let (_db, versions) = open_versions(&sdl).await;
        let versions: Vec<Arc<CollectionVersion>> = versions.into_iter().map(Arc::new).collect();
        let forward = SagaxRuntime::new(SagaxConfig::default()).unwrap();
        let backward = SagaxRuntime::new(SagaxConfig::default()).unwrap();

        let ids_fwd: Vec<u32> = versions
            .iter()
            .map(|v| forward.collection_id(v).unwrap())
            .collect();
        let mut ids_bwd: Vec<u32> = versions
            .iter()
            .rev()
            .map(|v| backward.collection_id(v).unwrap())
            .collect();
        ids_bwd.reverse();

        for ids in [&ids_fwd, &ids_bwd] {
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), versions.len());
        }
        // Order only changes an id when two versions hash to the same start slot.
        assert_eq!(ids_fwd, ids_bwd);
        assert_eq!(forward.collection_id(&versions[0]).unwrap(), ids_fwd[0]);
    })
    .unwrap();
}

#[test]
fn sagax_index_reads_match_plain_runner_with_and_without_deletions() {
    workers::block_on(async {
        let (db, version, mutator, ids) = setup_users(150, true, false).await;
        let volcano = QueryRunner::new(
            db::LensedAutoCommitFetcher::new(db.clone()),
            vec![version.clone()],
        );
        let sagax = QueryRunner::new(
            db::LensedAutoCommitFetcher::new(db.clone()),
            vec![version.clone()],
        )
        .with_default_sagax()
        .unwrap();
        let runtime = sagax.sagax_runtime().unwrap();

        let queries = [
            r#"query { User(filter: {city: {_eq: "city-3"}}) { name age } }"#,
            "query { User(filter: {age: {_gt: 40, _lt: 55}}) { name age } }",
            "query { User(order: {age: DESC}, limit: 20) { name age } }",
            r#"query { User(filter: {city: {_eq: "none"}}) { name age } }"#,
            r#"query { User(showDeleted: true, filter: {city: {_eq: "city-3"}}) { name _deleted } }"#,
        ];

        for phase in 0..2 {
            if phase == 1 {
                for id in ids.iter().step_by(3) {
                    mutator.delete("User", id).await.unwrap();
                }
            }
            for q in queries {
                let before = runtime.stats().answered;
                let s = run_json(&sagax, q).await;
                runtime.drain_all_jobs();
                let s = if runtime.stats().answered > before { s } else { run_json(&sagax, q).await };
                assert!(
                    runtime.stats().answered > before,
                    "compiled runner did not answer `{q}` in phase {phase}"
                );
                let v = run_json(&volcano, q).await;
                assert_eq!(
                    canonicalize_unordered(&v),
                    canonicalize_unordered(&s),
                    "index mismatch `{q}` in phase {phase}"
                );
            }
        }
    })
    .unwrap();
}

const AGGREGATES: [&str; 4] = ["SUM", "AVG", "MIN", "MAX"];

async fn assert_same_answers(scores: &[f64], queries: &[String]) {
    let (db, versions) = open_versions(USER_SDL).await;
    let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
    for (index, score) in scores.iter().enumerate() {
        let mut doc = Document::new(versions[0].clone());
        doc.set("name", NormalValue::String(format!("u{index}")))
            .unwrap();
        doc.set("city", NormalValue::String("same".into())).unwrap();
        doc.set("age", NormalValue::Int(index as i64 + 1)).unwrap();
        doc.set("score", NormalValue::Float64(*score)).unwrap();
        mutator.create("User", doc).await.unwrap();
    }
    let plain = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.clone());
    let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
    runtime.register(versions.iter().cloned().map(Arc::new));
    let compiled = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.clone())
        .with_sagax(runtime.clone());
    let messages = |r: &query::QueryResponse| -> Vec<String> {
        r.errors.iter().map(|e| e.message.clone()).collect()
    };
    for q in queries {
        let want = plain.execute(QueryRequest::new(q.as_str())).await;
        let got = compiled.execute(QueryRequest::new(q.as_str())).await;
        assert_eq!(messages(&got), messages(&want), "{q} over {scores:?}");
        assert_eq!(got.data, want.data, "{q} over {scores:?}");
    }
    assert_no_compiled_failure(&compiled);
}

fn top_level(field: &str) -> Vec<String> {
    AGGREGATES
        .iter()
        .map(|agg| format!("query {{ {agg}(User: {{field: {field}}}) }}"))
        .collect()
}

fn grouped() -> Vec<String> {
    AGGREGATES
        .iter()
        .map(|agg| {
            format!(
                "query {{ User(groupBy: [city]) {{ city v: {agg}(GROUP: {{field: score}}) }} }}"
            )
        })
        .collect()
}

#[test]
fn sagax_grouped_sum_at_signed_boundary_matches_volcano() {
    workers::block_on(async {
        let (db, versions) = open_versions(USER_SDL).await;
        let boundary = (1_u64 << 63) as f64;
        let cases = [
            ("direct", &[boundary][..], serde_json::json!(boundary)),
            (
                "computed",
                &[boundary / 2.0, boundary / 2.0][..],
                serde_json::json!(boundary),
            ),
            (
                "rounded",
                &[boundary / 2.0, boundary / 2.0 - 512.0][..],
                serde_json::json!(boundary),
            ),
            (
                "inside",
                &[boundary, -boundary / 2.0][..],
                serde_json::json!(1_i64 << 62),
            ),
            ("fractional", &[1.25, 1.25][..], serde_json::json!(2.5)),
            ("minimum", &[-boundary][..], serde_json::json!(i64::MIN)),
            (
                "below",
                &[-boundary, -boundary / 2.0][..],
                serde_json::json!(-1.5 * boundary),
            ),
        ];
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        for (city, scores, _) in &cases {
            for (index, score) in scores.iter().enumerate() {
                let mut doc = Document::new(versions[0].clone());
                doc.set("name", NormalValue::String(format!("{city}-{index}")))
                    .unwrap();
                doc.set("city", NormalValue::String((*city).into()))
                    .unwrap();
                doc.set("score", NormalValue::Float64(*score)).unwrap();
                let age = if index == 0 { i64::MAX } else { 0 };
                doc.set("age", NormalValue::Int(age)).unwrap();
                mutator.create("User", doc).await.unwrap();
            }
        }

        let plain = QueryRunner::new(
            db::LensedAutoCommitFetcher::new(db.clone()),
            versions.clone(),
        );
        let compiled = QueryRunner::new(db::LensedAutoCommitFetcher::new(db), versions)
            .with_default_sagax()
            .unwrap();
        let runtime = compiled.sagax_runtime().unwrap();
        let query =
            "query { User(groupBy: [city]) { city f: SUM(GROUP: {field: score}) i: SUM(GROUP: {field: age}) } }";
        run_json(&compiled, query).await;
        runtime.drain_all_jobs();
        let before = runtime.stats().answered;
        let got = run_json(&compiled, query).await;
        assert!(runtime.stats().answered > before, "{query}");
        let want = run_json(&plain, query).await;
        assert_eq!(canonicalize_unordered(&got), canonicalize_unordered(&want));
        let shorthand = run_json(
            &plain,
            "query { User(groupBy: [city]) { city f: SUM(field: score) i: SUM(field: age) } }",
        )
        .await;
        assert_eq!(
            canonicalize_unordered(&shorthand),
            canonicalize_unordered(&want),
            "a grouped field shorthand reads the same typed values"
        );
        let rows = got["User"].as_array().unwrap();
        let nested = run_json(
            &plain,
            "query { User(groupBy: [city]) { city GROUP(groupBy: [city]) { f: SUM(GROUP: {field: score}) i: SUM(GROUP: {field: age}) } } }",
        )
        .await;
        let nested = nested["User"].as_array().unwrap();
        assert_eq!(rows.len(), cases.len());
        for (city, _, expected) in cases {
            let row = rows.iter().find(|row| row["city"] == city).unwrap();
            assert_eq!(row["f"], expected, "Float total for {city}");
            assert_eq!(row["i"].as_i64(), Some(i64::MAX), "Int total for {city}");
            let subgroups = nested.iter().find(|row| row["city"] == city).unwrap()["GROUP"]
                .as_array()
                .unwrap();
            assert_eq!(subgroups.len(), 1);
            assert_eq!(subgroups[0]["f"], expected, "nested Float total for {city}");
            assert_eq!(subgroups[0]["i"].as_i64(), Some(i64::MAX), "nested Int total for {city}");
        }
    })
    .unwrap();
}

#[test]
fn sagax_top_level_aggregate_over_a_non_finite_float_matches_the_volcano_engine() {
    workers::block_on(async {
        let cases: [&[f64]; 10] = [
            &[f64::INFINITY],
            &[f64::NEG_INFINITY],
            &[f64::NAN],
            &[1.0, f64::INFINITY],
            &[1.0, f64::NEG_INFINITY],
            &[1.0, f64::NAN],
            &[f64::MAX, f64::MAX],
            &[-f64::MAX, -f64::MAX],
            &[1.5, 2.5, 3.5],
            &[f64::MAX, f64::MAX, 1.0],
        ];
        for scores in cases {
            assert_same_answers(scores, &top_level("score")).await;
        }
    })
    .unwrap();
}

#[test]
fn sagax_grouped_aggregate_over_a_non_finite_float_matches_the_volcano_engine() {
    workers::block_on(async {
        let cases: [&[f64]; 6] = [
            &[f64::INFINITY],
            &[1.0, f64::NEG_INFINITY],
            &[1.0, f64::NAN],
            &[f64::MAX, f64::MAX],
            &[-f64::MAX, -f64::MAX],
            &[1.5, 2.5, 3.5],
        ];
        for scores in cases {
            assert_same_answers(scores, &grouped()).await;
        }
    })
    .unwrap();
}

#[test]
fn sagax_integer_min_and_max_are_still_answered_by_the_compiled_path() {
    workers::block_on(async {
        let (db, versions) = open_versions(USER_SDL).await;
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        for age in [3_i64, 9, 5] {
            let mut doc = Document::new(versions[0].clone());
            doc.set("name", NormalValue::String(format!("u{age}")))
                .unwrap();
            doc.set("age", NormalValue::Int(age)).unwrap();
            mutator.create("User", doc).await.unwrap();
        }
        let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        runtime.register(versions.iter().cloned().map(Arc::new));
        let compiled = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.clone())
            .with_sagax(runtime.clone());
        let mut answered = runtime.stats().answered;
        for (agg, want) in [("MIN", 3), ("MAX", 9)] {
            let got = compiled
                .execute(QueryRequest::new(format!(
                    "query {{ {agg}(User: {{field: age}}) }}"
                )))
                .await;
            assert_eq!(got.data.unwrap()[agg], want, "{agg}");
            assert!(
                runtime.stats().answered > answered,
                "{agg} was not compiled"
            );
            answered = runtime.stats().answered;
        }
    })
    .unwrap();
}

#[test]
fn sagax_index_scan_past_the_dedup_limit_goes_to_the_plain_engine() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let version = db
            .add_collection(
                &RequestContext::ambient(),
                r#"type Item @index(name: "grp_seq", includes: [{field: "grp"}, {field: "seq"}]) { grp: String seq: Int }"#,
            )
            .await
            .unwrap()
            .remove(0);
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        for seq in 0..40 {
            let mut doc = Document::new(version.clone());
            doc.set("grp", NormalValue::String("g".to_owned())).unwrap();
            doc.set("seq", NormalValue::Int(seq)).unwrap();
            mutator.create("Item", doc).await.unwrap();
        }
        let q = r#"query { Item(filter: {grp: {_eq: "g"}}, order: [{seq: ASC}]) { seq } }"#;
        let volcano = QueryRunner::new(
            db::LensedAutoCommitFetcher::new(db.clone()),
            vec![version.clone()],
        );
        let expected = run_json(&volcano, q).await;
        assert_eq!(expected["Item"].as_array().unwrap().len(), 40);

        let compiled = |limit: usize| {
            QueryRunner::new(
                db::LensedAutoCommitFetcher::new(db.clone()).with_index_dedup_limit(limit),
                vec![version.clone()],
            )
            .with_default_sagax()
            .unwrap()
        };

        let roomy = compiled(1_000);
        let rt = roomy.sagax_runtime().unwrap();
        let before = rt.stats().answered;
        let first = run_json(&roomy, q).await;
        rt.drain_all_jobs();
        let second = run_json(&roomy, q).await;
        assert_eq!(first, expected);
        assert_eq!(second, expected);
        assert!(rt.stats().answered > before, "compiled path did not answer");

        let tight = compiled(10);
        let rt = tight.sagax_runtime().unwrap();
        let before = rt.stats().answered;
        for _ in 0..3 {
            assert_eq!(run_json(&tight, q).await, expected);
            rt.drain_all_jobs();
        }
        assert_eq!(rt.stats().answered, before, "outgrown scan was answered by the compiled path");
    })
    .unwrap();
}

#[test]
fn sagax_float32_average_keeps_its_wide_result() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let version = db
            .add_collection(
                &RequestContext::ambient(),
                "type Reading { grp: String x: Float32 tag: Int }",
            )
            .await
            .unwrap()
            .remove(0);
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        for (tag, x) in [1.0f32, 3.0, 3.0].into_iter().enumerate() {
            let tag = tag as i64;
            let mut doc = Document::new(version.clone());
            doc.set("grp", NormalValue::String("a".to_owned())).unwrap();
            doc.set("x", NormalValue::Float32(x)).unwrap();
            doc.set("tag", NormalValue::Int(tag)).unwrap();
            mutator.create("Reading", doc).await.unwrap();
        }
        let volcano = QueryRunner::new(
            db::AutoCommitFetcher::new(db.clone()),
            vec![version.clone()],
        );
        let compiled = QueryRunner::new(db::AutoCommitFetcher::new(db), vec![version])
            .with_default_sagax()
            .unwrap();
        let rt = compiled.sagax_runtime().unwrap();
        for q in [
            "query { Reading(order: {x: ASC}) { x } }",
        ] {
            let before = rt.stats().answered;
            let c = run_json(&compiled, q).await;
            rt.drain_all_jobs();
            let c = if rt.stats().answered > before { c } else { run_json(&compiled, q).await };
            assert!(rt.stats().answered > before, "compiled path did not answer `{q}`");
            let v = run_json(&volcano, q).await;
            assert_eq!(v, c, "float32 mismatch for `{q}`");
        }
        let extremes =
            "query { Reading(groupBy: [grp]) { grp lo: MIN(GROUP: {field: x}) hi: MAX(GROUP: {field: x}) } }";
        assert_eq!(
            run_json(&volcano, extremes).await,
            run_json(&compiled, extremes).await
        );
    })
    .unwrap();
}

#[test]
fn sagax_remembered_text_checks_what_a_miss_checks() {
    workers::block_on(async {
        let (db, version, _, _) = setup_users(10, false, false).await;
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = |limits: query::limits::QueryLimits| {
            QueryRunner::new(
                db::AutoCommitFetcher::new(db.clone()),
                vec![version.clone()],
            )
            .with_sagax(rt.clone())
            .with_query_limits(limits)
        };
        let loose = runner(query::limits::QueryLimits::default());
        let strict = runner(query::limits::QueryLimits {
            max_query_width: 2,
            ..query::limits::QueryLimits::default()
        });
        let wide = "query { User(order: [{name: ASC}]) { name age city } }";

        let before = rt.stats().answered;
        let expected = run_json(&loose, wide).await;
        rt.drain_all_jobs();
        assert_eq!(run_json(&loose, wide).await, expected);
        assert!(
            rt.stats().answered > before,
            "the loose runner did not use the compiled path"
        );
        assert_eq!(
            rt.stats().repeated,
            1,
            "the loose runner did not answer a client's repeated text from memory"
        );
        for _ in 0..3 {
            let resp = strict.execute(QueryRequest::new(wide)).await;
            assert!(
                resp.has_errors(),
                "the strict runner accepted a cached wide query"
            );
        }

        let bad = "query { User { name nosuchfield } }";
        let first = loose.execute(QueryRequest::new(bad)).await;
        assert!(first.has_errors());
        for _ in 0..2 {
            let again = loose.execute(QueryRequest::new(bad)).await;
            assert_eq!(format!("{:?}", again.errors), format!("{:?}", first.errors));
        }
    })
    .unwrap();
}

type DocFields = Vec<(&'static str, NormalValue)>;

/// Runs each query on the existing engine and on the compiled runner (twice, with the compile
/// job drained between), asserts the same ordered answer, and returns whether the compiled
/// path answered the query.
async fn same_answer_and_path(
    sdl: &str,
    collection: &str,
    docs: Vec<DocFields>,
    queries: &[&str],
) -> Vec<bool> {
    let (db, versions) = open_versions(sdl).await;
    let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
    for fields in docs {
        let mut doc = Document::new(versions[0].clone());
        for (name, value) in fields {
            doc.set(name, value).unwrap();
        }
        mutator.create(collection, doc).await.unwrap();
    }
    let volcano = QueryRunner::new(
        db::LensedAutoCommitFetcher::new(db.clone()),
        versions.clone(),
    );
    let compiled = QueryRunner::new(db::LensedAutoCommitFetcher::new(db.clone()), versions)
        .with_default_sagax()
        .unwrap();
    let rt = compiled.sagax_runtime().unwrap();
    let mut answered = Vec::with_capacity(queries.len());
    for q in queries {
        let want = volcano.execute(QueryRequest::new(*q)).await;
        let first = compiled.execute(QueryRequest::new(*q)).await;
        rt.drain_all_jobs();
        let before = rt.stats().answered;
        let second = compiled.execute(QueryRequest::new(*q)).await;
        let messages = |r: &query::QueryResponse| -> Vec<String> {
            r.errors.iter().map(|e| e.message.clone()).collect()
        };
        for got in [&first, &second] {
            assert_eq!(messages(got), messages(&want), "{q}");
            assert_eq!(got.data, want.data, "{q}");
        }
        answered.push(rt.stats().answered > before);
    }
    assert_no_compiled_failure(&compiled);
    answered
}

fn text_docs(values: &[&str]) -> Vec<DocFields> {
    values
        .iter()
        .map(|v| vec![("name", NormalValue::String((*v).to_owned()))])
        .collect()
}

const DOC_SDL: &str = "type Doc { name: String }";

#[test]
fn sagax_like_patterns_keep_the_existing_wildcards() {
    workers::block_on(async {
        let docs = text_docs(&["abc", "a_c", "a%c", "ÉCOLE", "école", "a\\c", "\u{212A}"]);
        let cases: [(&str, bool); 13] = [
            (r#"_like: "a_c""#, false),
            (r#"_nlike: "a_c""#, false),
            (r#"_ilike: "A_C""#, false),
            (r#"_nilike: "A_C""#, false),
            (r#"_like: "a\\c""#, true),
            (r#"_ilike: "%é%""#, true),
            (r#"_ilike: "%É%""#, true),
            (r#"_like: "a%c""#, true),
            (r#"_nlike: "a%c""#, true),
            (r#"_ilike: "A%C""#, true),
            (r#"_like: "%_""#, false),
            (r#"_like: "ab%""#, true),
            (r#"_nilike: "%COLE""#, true),
        ];
        let queries: Vec<String> = cases
            .iter()
            .map(|(op, _)| {
                format!(
                    "query {{ Doc(filter: {{name: {{{op}}}}}, order: {{name: ASC}}) {{ name }} }}"
                )
            })
            .collect();
        let refs: Vec<&str> = queries.iter().map(String::as_str).collect();
        let answered = same_answer_and_path(DOC_SDL, "Doc", docs, &refs).await;
        for ((op, want), got) in cases.iter().zip(answered) {
            assert_eq!(got, *want, "compiled path answered={got} for `{op}`");
        }
    })
    .unwrap();
}

#[test]
fn sagax_ilike_over_a_kelvin_sign_value_matches_the_existing_engine() {
    workers::block_on(async {
        let queries = [
            r#"query { Doc(filter: {name: {_ilike: "k"}}) { name } }"#,
            r#"query { Doc(filter: {name: {_nilike: "k"}}) { name } }"#,
        ];
        same_answer_and_path(DOC_SDL, "Doc", text_docs(&["\u{212A}", "k", "K"]), &queries).await;
    })
    .unwrap();
}

#[test]
fn sagax_not_is_answered_and_keeps_null_semantics() {
    workers::block_on(async {
        let docs = vec![
            vec![
                ("name", NormalValue::String("a".into())),
                ("age", NormalValue::Int(1)),
            ],
            vec![
                ("name", NormalValue::String("b".into())),
                ("age", NormalValue::Null),
            ],
            vec![
                ("name", NormalValue::String("c".into())),
                ("age", NormalValue::Int(3)),
            ],
        ];
        let queries = [
            "query { User(filter: {_not: {age: {_eq: 1}}}, order: {name: ASC}) { name } }",
            "query { User(filter: {_not: {age: {_gt: 1}}}, order: {name: ASC}) { name } }",
            "query { User(filter: {_not: {_not: {age: {_gt: 1}}}}, order: {name: ASC}) { name } }",
        ];
        let answered = same_answer_and_path(USER_SDL, "User", docs, &queries).await;
        assert_eq!(answered, vec![true; 3]);
    })
    .unwrap();
}

#[test]
fn sagax_not_nested_deep_stays_linear() {
    workers::block_on(async {
        let docs = vec![
            vec![
                ("name", NormalValue::String("a".into())),
                ("age", NormalValue::Int(1)),
            ],
            vec![
                ("name", NormalValue::String("b".into())),
                ("age", NormalValue::Null),
            ],
            vec![
                ("name", NormalValue::String("c".into())),
                ("age", NormalValue::Int(3)),
            ],
        ];
        let depth = 24;
        let filter = format!(
            "{}{{age: {{_gt: 1}}}}{}",
            "{_not: ".repeat(depth),
            "}".repeat(depth)
        );
        let q = format!("query {{ User(filter: {filter}, order: {{name: ASC}}) {{ name }} }}");
        let started = std::time::Instant::now();
        let answered = same_answer_and_path(USER_SDL, "User", docs, &[q.as_str()]).await;
        assert_eq!(answered, vec![true]);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "a deep `_not` took {:?}",
            started.elapsed()
        );
    })
    .unwrap();
}

const READING_SDL: &str = "type Reading { grp: String x: Float32 tag: Int }";

fn readings(values: &[f32]) -> Vec<DocFields> {
    values
        .iter()
        .enumerate()
        .map(|(tag, x)| {
            vec![
                ("grp", NormalValue::String("a".to_owned())),
                ("x", NormalValue::Float32(*x)),
                ("tag", NormalValue::Int(tag as i64)),
            ]
        })
        .collect()
}

#[test]
fn sagax_float32_sum_matches_the_existing_engine() {
    workers::block_on(async {
        let queries = [
            "query { Reading(groupBy: [grp]) { grp total: SUM(GROUP: {field: x}) } }",
            "query { SUM(Reading: {field: x}) }",
            "query { Reading(groupBy: [grp]) { grp avg: AVG(GROUP: {field: x}) } }",
            "query { AVG(Reading: {field: x}) }",
        ];
        for values in [
            &[16_777_216.0, 1.0][..],
            &[0.1, 0.2][..],
            &[1.0, 3.0, 3.0][..],
        ] {
            let answered =
                same_answer_and_path(READING_SDL, "Reading", readings(values), &queries).await;
            assert_eq!(
                answered,
                vec![false; 4],
                "SUM and AVG over a Float32 field are left to the existing engine"
            );
        }
    })
    .unwrap();
}

#[test]
fn sagax_indexed_or_keeps_the_order_of_the_listed_branches() {
    workers::block_on(async {
        let docs: Vec<DocFields> = [10_i64, 20]
            .into_iter()
            .map(|age| {
                vec![
                    ("name", NormalValue::String(format!("u{age}"))),
                    ("age", NormalValue::Int(age)),
                ]
            })
            .collect();
        let or = "{_or: [{age: {_eq: 20}}, {age: {_eq: 10}}]}";
        let queries = [
            format!("query {{ User(filter: {or}) {{ age }} }}"),
            format!("query {{ User(filter: {or}, limit: 1) {{ age }} }}"),
            format!("query {{ User(filter: {or}, order: {{age: ASC}}) {{ age }} }}"),
            "query { User(filter: {_or: [{name: {_eq: \"u10\"}}, {name: {_eq: \"u20\"}}]}) { age } }"
                .to_owned(),
        ];
        let refs: Vec<&str> = queries.iter().map(String::as_str).collect();
        let answered = same_answer_and_path(USER_INDEXED_SDL, "User", docs, &refs).await;
        assert!(answered[3], "an `_or` with no index must still compile");
        assert_eq!(&answered[..3], &[false; 3], "an `_or` index scan is left to the existing engine");
    })
    .unwrap();
}

#[test]
fn sagax_constant_only_selections_render_without_a_column() {
    workers::block_on(async {
        let queries = [
            "query { User { __typename } }",
            "query { User { _deleted } }",
            "query { User { _docID } }",
            "query { User { __typename _deleted _docID } }",
        ];
        let answered =
            same_answer_and_path(USER_SDL, "User", text_docs(&["a", "b"]), &queries).await;
        assert_eq!(answered, vec![true; 4]);
    })
    .unwrap();
}

const EVENT_SDL: &str = "type Event { name: String rank: Int @index at: DateTime }";

/// [`EVENT_SDL`] with the date behind indexes of its own, alone and beside another field.
const INDEXED_EVENT_SDL: &str = r#"
type Event @index(includes: [{field: "name"}, {field: "at"}]) {
    name: String
    rank: Int
    at: DateTime @index
}
"#;

/// Three times whose text sorts the other way round from the moments they name, a null and a
/// missing one.
fn events() -> Vec<DocFields> {
    let time = |text: &str| {
        NormalValue::Time(chrono::DateTime::parse_from_rfc3339(text).expect("a valid time"))
    };
    let event = |name: &str, rank: i64| {
        vec![
            ("name", NormalValue::String(name.to_owned())),
            ("rank", NormalValue::Int(rank)),
        ]
    };
    let mut docs = vec![
        event("offset", 1),
        event("whole", 2),
        event("fraction", 3),
        event("null", 4),
        event("missing", 5),
    ];
    docs[0].push(("at", time("2026-01-01T00:30:00+01:00")));
    docs[1].push(("at", time("2026-01-01T00:00:00Z")));
    docs[2].push(("at", time("2026-01-01T00:00:00.5Z")));
    docs[3].push(("at", NormalValue::Null));
    docs
}

/// A plan returns a stored date as it is and leaves every comparison of one to the existing
/// engine, whose filters match the moment a date names: read as text, the three times of
/// [`events`] filter the other way round.
#[test]
fn sagax_returns_dates_and_never_compares_them() {
    workers::block_on(async {
        let returned = [
            "query { Event(order: {name: ASC}) { name at } }",
            "query { Event(filter: {rank: {_geq: 2}}, order: {name: ASC}) { when: at } }",
            r#"query { Event(filter: {name: {_eq: "offset"}}) { at } }"#,
            r#"query { Event(filter: {name: {_neq: "whole"}}, order: {name: DESC}, limit: 3) { at } }"#,
        ];
        let compared = [
            "query { Event(order: {at: ASC}) { name at } }",
            "query { Event(order: [{at: DESC}, {name: ASC}], limit: 2) { name } }",
            r#"query { Event(filter: {at: {_lt: "2026-01-01T00:00:00Z"}}) { name } }"#,
            r#"query { Event(filter: {_not: {at: {_eq: "2025-12-31T23:30:00Z"}}}, order: {name: ASC}) { name } }"#,
            "query { Event(filter: {at: {_neq: null}}, order: {name: ASC}) { name } }",
            r#"query { COUNT(Event: {filter: {at: {_geq: "2026-01-01T00:00:00Z"}}}) }"#,
            r#"query { COUNT(Event: {filter: {_or: [{rank: {_eq: 5}}, {at: {_lt: "2026-01-01T00:00:00Z"}}]}}) }"#,
            "query { MAX(Event: {field: at}) }",
            "query { Event(groupBy: [at], order: {at: ASC}) { at COUNT(GROUP: {}) } }",
            "query { Event(order: {name: ASC}) { name: at } }",
            "query { Event(order: {_alias: {name: DESC}}) { name: rank } }",
            "query { Event(groupBy: [name, rank], order: {name: DESC}) { name: rank rank: name } }",
            "query { Event(groupBy: [name], order: {_alias: {name: ASC}}) { name: COUNT(GROUP: {}) } }",
        ];
        for sdl in [EVENT_SDL, INDEXED_EVENT_SDL] {
            assert_eq!(
                same_answer_and_path(sdl, "Event", events(), &returned).await,
                vec![true; returned.len()],
                "{sdl}"
            );
            assert_eq!(
                same_answer_and_path(sdl, "Event", events(), &compared).await,
                vec![false; compared.len()],
                "{sdl}"
            );
        }
    })
    .unwrap();
}
