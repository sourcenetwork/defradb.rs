//! `UTC_NOW` is one moment for every root of a request the runner executes without a turn.

use document::{DocID, Document};
use schema::{CType, CollectionVersion, FieldDescription, FieldKind};

use crate::executor::{QueryExecutor, QueryRequest};
use crate::runner::QueryRunner;
use crate::test_utils::MockFetcher;

fn collection() -> CollectionVersion {
    CollectionVersion::new(
        "Item",
        "v1",
        "coll-item",
        vec![
            FieldDescription::new("0", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("1", "createdAt", FieldKind::datetime(), CType::LwwRegister),
        ],
    )
}

#[test]
fn every_root_of_a_request_measures_utc_now_at_the_same_moment() {
    workers::block_on(async {
        let collection = collection();
        let fetcher = MockFetcher::new();
        for seed in ["x", "y"] {
            let mut doc = Document::from_json_str(
                r#"{"createdAt":"2026-11-01T00:00:00Z"}"#,
                collection.clone(),
            )
            .unwrap();
            doc.set_id(DocID::new_v0_from_seed(seed));
            fetcher.add_doc("Item", doc);
        }
        let runner = QueryRunner::new(fetcher, vec![collection]);
        let age = "x: DURATION(from: createdAt, to: UTC_NOW, unit: SECONDS)";
        let response = runner
            .execute(QueryRequest::new(format!(
                "query {{ a: Item(limit: 1) {{ {age} }} b: Item(limit: 1, offset: 1) {{ {age} }} }}"
            )))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let data = response.data.unwrap();
        let first = &data["a"][0]["x"];
        assert!(first.is_f64(), "{data}");
        assert_eq!(first, &data["b"][0]["x"], "{data}");
    })
    .unwrap()
}
