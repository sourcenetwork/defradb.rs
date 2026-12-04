//! Prediction-mode index scans.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{AddCollection, AddDoc, GetCollections, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn indexed_filter_predicts_index_use() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String age: Int @index }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name": "Alice", "age": 30})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name": "Bob", "age": 40})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name": "Carol", "age": 50})),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("User".into()),
                filtered: true,
                common: Common {
                    capture: captures([("user_version", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query @explain(type: predict) { User(filter: {age: {_eq: 30}}) { name age } }"#.into(),
                expected_data: json!({
                    "explain": {
                        "operationNode": [{
                            "selectTopNode": {
                                "selectNode": {
                                    "docID": null,
                                    "filter": null,
                                    "scanNode": {
                                        "collectionID": m::r("user_version"),
                                        "collectionName": "User",
                                        "filter": {"age": {"_eq": 30}},
                                        "indexLimit": null,
                                        "indexName": "User_age_ASC",
                                        "indexOffset": 0,
                                        "prefixes": ["/1"],
                                    },
                                },
                            },
                        }],
                        "prediction": {
                            "rowsScanned": 1,
                            "docFetches": 1,
                            "fieldFetches": 2,
                            "indexFetches": 1,
                            "indexes": ["User_age_ASC"],
                            "bounded": false,
                        },
                    },
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
