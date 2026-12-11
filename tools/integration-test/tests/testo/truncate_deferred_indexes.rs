//! Rust-only truncate scenarios, owned here rather than in the generated
//! collection suite. The DB lifecycle test exercises pending-key preservation.

use integration_test::actions::shared::Filter;
use integration_test::actions::{AddCollection, AddDoc, ListIndexes, Request, Truncate};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.collection.truncate.deferred_indexes")]
fn filtered_truncate_keeps_a_surviving_counters_latest_value() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Note { name: String count: Int @crdt(type: pcounter) @index }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Note".into(),
                docs: Some(vec![
                    json!({"name": "removed", "count": 1}),
                    json!({"name": "kept", "count": 2}),
                ]),
                ..Default::default()
            }
            .into(),
            Request {
                request: "mutation { update_Note(input: {count: 3}) { count } }".into(),
                ..Default::default()
            }
            .into(),
            Truncate {
                collection: "Note".into(),
                filter: Some(Filter {
                    kind: "map".into(),
                    value: Some(json!({"name": {"_eq": "removed"}})),
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Note(filter: {count: {_eq: 5}}) { name count } }".into(),
                expected_data: json!({"Note": [{"name": "kept", "count": 5}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Note(filter: {count: {_in: [1, 2, 4]}}) { name } }".into(),
                expected_data: json!({"Note": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection.truncate.deferred_indexes")]
fn full_truncate_resets_fulltext_and_vector_search() {
    const MATCHES: &str = r#"query { Note(filter: {_alias: {score: {_gt: 0}}}) { body score: BM25(query: "athlete", fields: ["body"]) } }"#;
    const NEAREST: &str = "query { Note(order: {_alias: {sim: DESC}}, limit: 1) { body sim: SIMILARITY(vector: {vector: [1, 0, 0]}) } }";
    let note = |body, vector: [i32; 3]| AddDoc {
        collection: "Note".into(),
        doc_map: Some(json!({"body": body, "vector": vector})),
        ..Default::default()
    };
    let nearest = |expected: Value| Request {
        request: NEAREST.into(),
        expected_data: json!({"Note": expected}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            // Run vector writes inline so the graph is populated before the
            // query, without waiting for a background drain.
            AddCollection {
                sdl: "type Note { body: String @fulltext
                    vector: [Float32!] @index(vector: {dimensions: 3, maintenance: DEFERRED, deferred: {pendingLimit: 0}, hnsw: {metric: COSINE}})
                }"
                .into(),
                ..Default::default()
            }
            .into(),
            note("athlete", [1, 0, 0]).into(),
            Request {
                request: MATCHES.into(),
                expected_data: json!({"Note": [{"body": "athlete", "score": m::positive()}]}),
                common: Common {
                    capture: captures([("single_document_score", "/data/Note/0/score")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            note("swimmer", [-1, 0, 0]).into(),
            ListIndexes {
                collection: "Note".into(),
                expected_data: json!({"indexes": m::unordered(json!([
                    m::object(json!({
                        "Description": m::object(json!({"Name": "Note_vector_ASC"})),
                    })),
                    m::object(json!({
                        "Description": m::object(json!({"Name": "__fulltext__:body"})),
                    })),
                ]))}),
                ..Default::default()
            }
            .into(),
            nearest(json!([{
                "body": "athlete",
                "sim": m::similarity_score("COSINE", json!([1, 0, 0]), json!([1, 0, 0])),
            }]))
            .into(),
            Truncate {
                collection: "Note".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: MATCHES.into(),
                expected_data: json!({"Note": []}),
                ..Default::default()
            }
            .into(),
            nearest(json!([])).into(),
            note("athlete", [0, 1, 0]).into(),
            Request {
                request: MATCHES.into(),
                expected_data: json!({"Note": [{"body": "athlete", "score": m::r("single_document_score")}]}),
                ..Default::default()
            }
            .into(),
            nearest(json!([{
                "body": "athlete",
                "sim": m::similarity_score("COSINE", json!([0, 1, 0]), json!([1, 0, 0])),
            }]))
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
