//! A graph-only similarity query leaves out DISKANN pending writes.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const TRAIN_DOCS: usize = 1_024;

#[test]
#[mantra_macros::req_test("go.query.simple.similarity.graph-only")]
fn graph_only_similarity_skips_pending_writes() {
    let training_docs: Vec<_> = (0..TRAIN_DOCS)
        .map(|index| {
            let vector = if index == 0 {
                json!([0.9, 0.1])
            } else {
                json!([0.0, 1.0])
            };
            json!({
                "name": if index == 0 { "graph-near".to_string() } else { format!("graph-far-{index}") },
                "vector": vector,
            })
        })
        .collect();

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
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
            .into(),
            AddDoc {
                collection: "User".into(),
                docs: Some(training_docs),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "pending-near", "vector": [1.0, 0.0] })),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        User(order: {_alias: {sim: DESC}}, limit: 1) {
                            name
                            sim: SIMILARITY(vector: {vector: [1, 0]})
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "User": [{
                        "name": "pending-near",
                        "sim": m::similarity_score("COSINE", json!([1, 0]), json!([1, 0])),
                    }],
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        User(order: {_alias: {sim: DESC}}, limit: 1) {
                            name
                            sim: SIMILARITY(vector: {vector: [1, 0], includePending: false})
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "User": [{
                        "name": "graph-near",
                        "sim": m::similarity_score("COSINE", json!([0.9, 0.1]), json!([1, 0])),
                    }],
                }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
