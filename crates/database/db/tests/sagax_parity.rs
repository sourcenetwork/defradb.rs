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

async fn run_json(runner: &impl QueryExecutor, gql: &str) -> JsonValue {
    let resp = runner.execute(QueryRequest::new(gql)).await;
    assert!(
        !resp.has_errors(),
        "query `{gql}` errored: {:?}",
        resp.errors
    );
    resp.data.expect("response data")
}

async fn setup_users(count: usize, indexed: bool, with_nulls: bool) -> (Arc<DB<RegolithStore>>, CollectionVersion, Arc<db::write::autocommit::AutoCommitMutator<RegolithStore>>, Vec<DocID>) {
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
        doc.set("name", NormalValue::String(format!("person-{seq}"))).unwrap();
        if with_nulls && seq % 5 == 0 {
            doc.set("city", NormalValue::Null).unwrap();
        } else {
            doc.set("city", NormalValue::String(format!("city-{}", seq % 7))).unwrap();
        }
        if with_nulls && seq % 7 == 0 {
            doc.set("age", NormalValue::Null).unwrap();
        } else {
            doc.set("age", NormalValue::Int((seq % 60) as i64 + 18)).unwrap();
        }
        if !indexed {
            if with_nulls && seq % 4 == 0 {
                doc.set("score", NormalValue::Null).unwrap();
            } else {
                doc.set("score", NormalValue::Float64((seq as f64) * 1.25)).unwrap();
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
            compile_threshold_ns: 1,
            force_jit_multi_filter: true,
            ..SagaxConfig::default()
        }));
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
            let s_cold = run_json(&sagax, q).await;
            assert_eq!(v, s_cold, "cold mismatch for ordered query `{q}`");
            sagax.sagax_runtime().unwrap().drain_all_jobs();
            let s_warm = run_json(&sagax, q).await;
            assert_eq!(v, s_warm, "warm mismatch for ordered query `{q}`");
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
fn sagax_parity_indexed_and_wide_collections_and_empty_collection() {
    workers::block_on(async {
        let (db, version, mutator, ids) = setup_users(150, true, false).await;
        // Soft-delete two documents matching index filters to confirm index tombstones match.
        mutator.delete("User", &ids[3]).await.unwrap();
        mutator.delete("User", &ids[13]).await.unwrap();

        let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()]);
        let sagax = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()])
            .with_default_sagax();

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
            .with_default_sagax();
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
                doc.set(&format!("f{j:02}"), NormalValue::String(format!("s{j}-{i}"))).unwrap();
            }
            for j in 11..=15 {
                doc.set(&format!("f{j:02}"), NormalValue::Int(i + j)).unwrap();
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

        let rt_a = Arc::new(SagaxRuntime::new(SagaxConfig {
            compile_threshold_ns: 1,
            force_jit_multi_filter: true,
            ..SagaxConfig::default()
        }));
        let rt_b = Arc::new(SagaxRuntime::new(SagaxConfig {
            compile_threshold_ns: 1,
            force_jit_multi_filter: true,
            ..SagaxConfig::default()
        }));

        let gql = r#"query { User(filter: {age: {_gt: 35}}, order: {age: ASC}) { name age } }"#;
        let plan_bytes = rt_a
            .lower_query_plan_bytes(gql, &ver_arc)
            .unwrap()
            .expect("lowerable");
        let volcano = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), vec![version.clone()]);
        let expected = run_json(&volcano, gql).await;

        // Concurrent worker threads execute exact same cold query -> compiles <= 1 total.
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
        let m_a = rt_a.collection_engine(&ver_arc).unwrap().metrics();
        assert!(
            m_a.cache.compiles <= 1,
            "expected at most 1 compile across concurrent QueryRunner threads, got {}",
            m_a.cache.compiles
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
                .with_default_sagax();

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
