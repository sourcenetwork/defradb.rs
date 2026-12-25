//! Generated from the conformance scenarios of tests/integration/explain/debug/with_similarity_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.explain.debug.special_nodes")]
fn debug_explain_request_with_with_similarity() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type User {
                                        name: String
                                        pointsList: [Float64!]
                                    }
                "#.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "John", "pointsList": [2.0, 4.0, 1.0] })),
                common: Common { capture: captures([("doc0_0", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query @explain(type: debug) {
                                        User {
                                            name
                                            SIMILARITY(pointsList: {vector: [1, 2, 0]})
                                        }
                                    }
                "#.into(),
                expected_data: json!({
                    "explain": {
                        "operationNode": [
                            {
                                "selectTopNode": { "similarityNode": { "selectNode": { "scanNode": {} } } },
                            },
                        ],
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

/// Static explain (`simple`, `debug` and `predict`) plans with the runner's
/// own access settings, the ones execution plans with, so a graph-only query
/// on a DISKANN index is explained rather than refused. Static explain marks
/// no route on the scan (a routed vector scan is a `ScanNode` carrying one,
/// `planner/builder/mod.rs`), so the pattern asserts the plan skeleton: what
/// it catches is the refusal a plan without those settings raises.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.skips_pending")]
fn static_explain_of_a_graph_only_query_is_not_refused() {
    let mut actions: Vec<Actions> = vec![AddCollection {
        sdl: r#"
                type User {
                    name: String
                    vector: [Float32!] @index(vector: {
                        dimensions: 2,
                        diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
                    })
                }
            "#
        .into(),
        ..Default::default()
    }
    .into()];
    for mode in ["simple", "debug", "predict"] {
        actions.push(
            Request {
                request: Text::from(format!(
                    r#"
                    query @explain(type: {mode}) {{
                        User(order: {{_alias: {{sim: DESC}}}}, limit: 1) {{
                            name
                            sim: SIMILARITY(vector: {{vector: [1, 0], includePending: false}})
                        }}
                    }}
                "#
                )),
                expected_data: json!(m::explain_pattern(json!({
                    "explain": {
                        "operationNode": [{
                            "selectTopNode": {
                                "limitNode": {
                                    "orderNode": {
                                        "similarityNode": {
                                            "selectNode": { "scanNode": {} },
                                        },
                                    },
                                },
                            },
                        }],
                    },
                }))),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
