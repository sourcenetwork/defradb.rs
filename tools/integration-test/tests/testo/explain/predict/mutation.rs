//! Prediction-mode mutation plans do not apply their writes.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{AddCollection, AddDoc, GetCollections, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn mutation_is_not_applied() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String age: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name": "Alice", "age": 30})),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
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
                request: Text::concat([
                    Text::from(r#"mutation @explain(type: predict) { delete_User(docID: [""#),
                    Text::reference("doc"),
                    Text::from(r#""]) { _docID } }"#),
                ]),
                expected_data: json!({
                    "explain": {
                        "operationNode": [{
                            "deleteNode": {
                                "docID": [m::r("doc")],
                                "filter": null,
                                "selectTopNode": {
                                    "selectNode": {
                                        "docID": [m::r("doc")],
                                        "filter": null,
                                        "scanNode": {
                                            "collectionID": m::r("user_version"),
                                            "collectionName": "User",
                                            "filter": null,
                                            "prefixes": [],
                                        },
                                    },
                                },
                            },
                        }],
                        "prediction": {
                            "rowsScanned": 1,
                            "docFetches": 1,
                            "fieldFetches": 2,
                            "indexFetches": 0,
                            "indexes": [],
                            "bounded": false,
                        },
                    },
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { User { _docID name age } }"#.into(),
                expected_data: json!({
                    "User": [{
                        "_docID": m::r("doc"),
                        "name": "Alice",
                        "age": 30,
                    }],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
