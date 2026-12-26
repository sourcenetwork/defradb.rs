use integration_test::actions::{AddCollection, AddDoc, Request, Truncate};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn truncate_then_write_through_explicit_clients() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Item { name: String vector: [Float32!] @index(vector: {dimensions: 4, hnsw: {metric: COSINE}}) }".into(),
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({"name": "old", "vector": [1, 0, 0, 0]})),
                ..Default::default()
            }.into(),
            Truncate { collection: "Item".into(), ..Default::default() }.into(),
            Request {
                request: "query { Item { name } }".into(),
                expected_data: json!({"Item": []}),
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({"name": "new", "vector": [0, 1, 0, 0]})),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Item { name vector } }".into(),
                expected_data: json!({"Item": [{"name": "new", "vector": [0, 1, 0, 0]}]}),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Item(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [0, 1, 0, 0]}) } }".into(),
                expected_data: json!({"Item": [{"name": "new", "sim": 1.0}]}),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }.execute();
}
