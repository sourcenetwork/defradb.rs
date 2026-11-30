//! Pending-write limits on deferred vector indexes.

use integration_test::actions::{AddCollection, AddDoc, ListIndexes};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn sdl(pending_limit: i64) -> String {
    format!(
        "type User {{ name: String vector: [Float32!] @index(vector: {{dimensions: 3, hnsw: {{metric: COSINE}}, maintenance: DEFERRED, deferred: {{pendingLimit: {pending_limit}}}}}) }}"
    )
}

#[test]
#[mantra_macros::req_test("defra.index.vector.deferred.pending-limit")]
fn deferred_pending_limit_round_trips_and_is_reported() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: sdl(0).into(),
                ..Default::default()
            }
            .into(),
            ListIndexes {
                collection: "User".into(),
                expected_data: json!({
                    "indexes": m::unordered(json!([
                        m::object(json!({
                            "Description": m::object(json!({
                                "Name": "User_vector_ASC",
                                "Kind": 1,
                                "KindDescription": m::object(json!({
                                    "Algorithm": "HNSW",
                                    "Metric": "COSINE",
                                    "Dimensions": 3,
                                    "Maintenance": "DEFERRED",
                                    "Deferred": {"PendingLimit": 0},
                                })),
                            })),
                            "Execution": m::object(json!({
                                "Status": 3,
                                "Action": 0,
                                "Pending": 0,
                            })),
                        })),
                    ])),
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.deferred.pending-limit")]
fn deferred_parameters_without_deferred_maintenance_are_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![AddCollection {
            sdl: "type User { vector: [Float32!] @index(vector: {dimensions: 3, deferred: {pendingLimit: 10}}) }".into(),
            expected_error: Some("@index vector deferred requires maintenance DEFERRED".into()),
            ..Default::default()
        }
        .into()],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.deferred.pending-limit")]
fn a_positive_pending_limit_rejects_the_next_document_retryably() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: sdl(1).into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                docs: Some(vec![
                    json!({ "name": "first", "vector": [1.0, 0.0, 0.0] }),
                    json!({ "name": "second", "vector": [0.0, 1.0, 0.0] }),
                ]),
                expected_error: Some(
                    "deferred vector index pending limit reached. Index: User_vector_ASC, Pending: 1, Limit: 1"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            ListIndexes {
                collection: "User".into(),
                expected_data: json!({
                    "indexes": m::unordered(json!([
                        m::object(json!({
                            "Execution": m::object(json!({ "Pending": 0 })),
                        })),
                    ])),
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.deferred.pending-limit")]
fn a_negative_pending_limit_accepts_every_document() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: sdl(-1).into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                docs: Some(vec![
                    json!({ "name": "first", "vector": [1.0, 0.0, 0.0] }),
                    json!({ "name": "second", "vector": [0.0, 1.0, 0.0] }),
                ]),
                expected_data: json!({ "docIDs": m::length(2) }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
