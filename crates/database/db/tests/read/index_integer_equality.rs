use db::{AutoCommitMutator, DbDocFetcher, DB};
use document::{Document, NormalValue};
use query::planner::index_selection::{filter_to_index_scan, IndexScanType};
use query::{DocFetcher, DocMutator, DocumentMapping, Filter};
use serde_json::{json, Value};
use std::sync::Arc;
use storage::RegolithStore;

async fn check_lookups(seed: &[(&str, i64)], cases: &[(Value, &[&str])]) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let version = db
        .add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Numbers { label: String i: Int @index(name: "by_i") }"#,
        )
        .await
        .unwrap()
        .remove(0);
    let docs = seed
        .iter()
        .map(|&(label, i)| {
            let mut doc = Document::new(version.clone());
            doc.set("label", NormalValue::String(label.to_owned()))
                .unwrap();
            doc.set("i", NormalValue::Int(i)).unwrap();
            doc
        })
        .collect();
    AutoCommitMutator::new(db.clone())
        .create_many("Numbers", docs)
        .await
        .unwrap();

    let fetcher = DbDocFetcher::new(db.new_txn(true).await.unwrap());
    let docs = fetcher.get_all("Numbers").await.unwrap();
    let rows: Vec<_> = docs
        .iter()
        .map(|doc| {
            (
                doc.id().unwrap().to_string(),
                doc.get("label").unwrap().as_str().unwrap(),
                doc.get("i").unwrap().as_int().unwrap(),
            )
        })
        .collect();
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "i");
    for (condition, expected) in cases {
        let filter =
            Filter::from_conditions([("i".to_owned(), condition.clone())].into_iter().collect());
        let matches = |i: i64| filter.matches(&[Some(json!(i))], &mapping).unwrap();
        let mut full: Vec<_> = rows
            .iter()
            .filter(|row| matches(row.2))
            .map(|row| row.1)
            .collect();
        full.sort_unstable();
        assert_eq!(full, *expected, "full evaluation of {condition}");

        let plan =
            filter_to_index_scan(&filter, &version.indexes[0], None, &version.fields, None, 0);
        if let Some(i) = condition["_eq"].as_i64() {
            assert!(
                matches!(plan.as_ref().map(|p| &p.scan_type), Some(IndexScanType::ExactMatch { values }) if values.as_slice() == [NormalValue::Int(i)]),
                "native integer equality must retain its exact seek: {condition}"
            );
        }
        let Some(plan) = plan else { continue };
        // A residual predicate could hide a truncated or saturated seek.
        let keys = match &plan.scan_type {
            IndexScanType::ExactMatch { values } | IndexScanType::InScan { values, .. } => values,
            IndexScanType::PrefixScan { prefix_values, .. } => prefix_values,
            other => panic!("unexpected equality plan for {condition}: {other:?}"),
        };
        for key in keys {
            assert!(
                matches!(key, NormalValue::Int(i) if matches(*i)),
                "{condition} cannot seek {key:?}"
            );
        }
        let candidates = fetcher.get_by_index_scan("Numbers", &plan).await.unwrap();
        let mut filtered = Vec::new();
        for id in candidates.doc_ids() {
            let (_, label, i) = rows.iter().find(|row| &row.0 == id).unwrap();
            if matches(*i) {
                filtered.push(*label);
            }
        }
        filtered.sort_unstable();
        assert_eq!(filtered, full, "index candidates for {condition}");
    }
}

#[test]
#[mantra_macros::req_test("defra.index.query.integer-equality")]
fn integer_equality_keeps_every_matching_row() {
    workers::block_on(async {
        check_lookups(
            &[("A", 2), ("B", 2), ("C", 3)],
            &[
                (json!({"_eq": 2}), &["A", "B"]),
                (json!({"_eq": 2.0}), &["A", "B"]),
                (json!({"_eq": 2.5}), &[]),
                (json!({"_in": [2.0]}), &["A", "B"]),
                (json!({"_in": [2.5, 3]}), &["C"]),
                (json!({"_in": [2.0, 3]}), &["A", "B", "C"]),
                (json!({"_in": [2.0, 2, 3]}), &["A", "B", "C"]),
            ],
        )
        .await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.query.integer-equality")]
fn integer_equality_respects_signed_limits() {
    workers::block_on(async {
        // The first float above MAX is 2^63; MAX itself rounds up to it.
        let above = 9_223_372_036_854_775_808.0_f64;
        let below = -9_223_372_036_854_777_856.0_f64;
        check_lookups(
            &[("min", i64::MIN), ("near", i64::MIN + 1), ("max", i64::MAX)],
            &[
                (json!({"_eq": i64::MIN}), &["min"]),
                (json!({"_eq": i64::MAX}), &["max"]),
                (json!({"_eq": -above}), &["min"]),
                (json!({"_eq": above}), &[]),
                (json!({"_eq": below}), &[]),
                (json!({"_in": [above, below, i64::MIN + 1]}), &["near"]),
            ],
        )
        .await;
    })
    .unwrap();
}
