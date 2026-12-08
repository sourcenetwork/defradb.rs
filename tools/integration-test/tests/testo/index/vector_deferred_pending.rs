//! `@index(vector: {maintenance: DEFERRED, deferred: {pendingLimit: N}})`:
//! zero writes the graph inline, a negative limit never refuses, and a
//! positive limit is a soft limit read from the pending set the writing
//! transaction sees, so a refused or rolled-back write leaves no count behind.
//!
//! Go clients are left out: the spelling is Go's proposal
//! sourcenetwork/defradb#5328, which the Go release the go-http client runs
//! (`GO_COMPAT_TAG`, v1.2.0) does not have; it refuses the SDL.

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, ListIndexes, NewIndex, Request, TxnBegin, TxnCommit,
    TxnDiscard, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

/// The clients whose servers know the `deferred` object.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const CODE: &str = "VECTOR_PENDING_LIMIT";

fn sdl(pending_limit: i64) -> String {
    format!(
        "type User {{ name: String vector: [Float32!] @index(vector: {{dimensions: 3, hnsw: {{metric: COSINE}}, maintenance: DEFERRED, deferred: {{pendingLimit: {pending_limit}}}}}) }}"
    )
}

fn collection(pending_limit: i64) -> Actions {
    AddCollection {
        sdl: sdl(pending_limit).into(),
        ..Default::default()
    }
    .into()
}

fn refusal(limit: u64) -> String {
    format!("deferred vector index pending limit reached. Index: User_vector_ASC, Limit: {limit}")
}

fn add(txn: Option<usize>, name: &str, vector: [f64; 3]) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name, "vector": vector })),
        txn,
        ..Default::default()
    }
    .into()
}

fn refused_add(txn: Option<usize>, docs: &[(&str, [f64; 3])], limit: u64) -> Actions {
    AddDoc {
        collection: "User".into(),
        docs: Some(
            docs.iter()
                .map(|(name, vector)| json!({ "name": name, "vector": vector }))
                .collect(),
        ),
        txn,
        expected_error: Some(refusal(limit)),
        expected_error_code: Some(CODE.into()),
        ..Default::default()
    }
    .into()
}

/// The listed index's `Execution.Pending`, as transaction `txn` sees it.
fn pending(txn: Option<usize>, count: u64) -> Actions {
    ListIndexes {
        collection: "User".into(),
        txn,
        expected_data: json!({
            "indexes": [m::object(json!({
                "Execution": m::object(json!({ "Pending": count })),
            }))],
        }),
        ..Default::default()
    }
    .into()
}

/// Adds `name` again until the drain has made room for it: a refused
/// attempt changes nothing, so retrying it is safe.
fn add_once_drained(name: &str, vector: [f64; 3]) -> Actions {
    Request {
        request: format!(
            r#"mutation {{ add_User(input: {{name: "{name}", vector: {vector:?}}}) {{ name }} }}"#
        )
        .into(),
        expected_data: json!({ "add_User": [{ "name": name }] }),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(10_000),
                interval_millis: Some(20),
            }),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The names stored, as transaction `txn` sees them.
fn names(txn: Option<usize>, expected: Value) -> Actions {
    Request {
        request: "query { User(order: {name: ASC}) { name } }".into(),
        txn,
        expected_data: json!({ "User": expected }),
        ..Default::default()
    }
    .into()
}

fn commit() -> Actions {
    TxnCommit {
        txn: 0,
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn a_pending_limit_is_stored_and_listed_with_the_pending_count() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            collection(5).into(),
            ListIndexes {
                collection: "User".into(),
                expected_data: json!({
                    "indexes": [m::object(json!({
                        "Description": m::object(json!({
                            "Name": "User_vector_ASC",
                            "Kind": 1,
                            "KindDescription": m::object(json!({
                                "Maintenance": "DEFERRED",
                                "Deferred": {"PendingLimit": 5},
                            })),
                        })),
                        "Execution": m::object(json!({ "Status": 3, "Pending": 0 })),
                    }))],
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
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn a_pending_limit_through_the_index_api_is_stored() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String vector: [Float32!] }".into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "User".into(),
                index: IndexSpec {
                    fields: vec![IndexField {
                        name: "vector".into(),
                        descending: false,
                    }],
                    vector: Some(json!({
                        "Algorithm": "HNSW",
                        "Metric": "COSINE",
                        "Dimensions": 3,
                        "HNSW": {},
                        "Maintenance": "DEFERRED",
                        "Deferred": {"PendingLimit": -1},
                    })),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            ListIndexes {
                collection: "User".into(),
                expected_data: json!({
                    "indexes": [m::object(json!({
                        "Description": m::object(json!({
                            "KindDescription": m::object(json!({
                                "Deferred": {"PendingLimit": -1},
                            })),
                        })),
                    }))],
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
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn deferred_parameters_without_deferred_maintenance_are_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type User { vector: [Float32!] @index(vector: {dimensions: 3, deferred: {pendingLimit: 10}}) }".into(),
                expected_error: Some("@index vector deferred requires maintenance DEFERRED".into()),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String vector: [Float32!] }".into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "User".into(),
                index: IndexSpec {
                    fields: vec![IndexField {
                        name: "vector".into(),
                        descending: false,
                    }],
                    vector: Some(json!({
                        "Algorithm": "HNSW",
                        "Metric": "COSINE",
                        "Dimensions": 3,
                        "HNSW": {},
                        "Deferred": {"PendingLimit": 10},
                    })),
                    ..Default::default()
                },
                expected_error: Some(
                    "cannot set deferred parameters unless maintenance is DEFERRED".into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// Zero writes the graph in the writing transaction: the transaction's own
/// view of the pending set stays empty.
#[test]
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn a_zero_pending_limit_leaves_nothing_pending() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            collection(0).into(),
            TxnBegin::default().into(),
            add(Some(0), "x", [1.0, 0.0, 0.0]).into(),
            add(Some(0), "y", [0.0, 1.0, 0.0]).into(),
            pending(Some(0), 0).into(),
            commit().into(),
            pending(None, 0).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn a_negative_pending_limit_accepts_every_document() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            collection(-1).into(),
            TxnBegin::default().into(),
            add(Some(0), "x", [1.0, 0.0, 0.0]).into(),
            add(Some(0), "y", [0.0, 1.0, 0.0]).into(),
            add(Some(0), "z", [0.0, 0.0, 1.0]).into(),
            pending(Some(0), 3).into(),
            commit().into(),
            names(None, json!([{"name": "x"}, {"name": "y"}, {"name": "z"}])).into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A positive limit refuses a new document once the pending set the write
/// sees holds that many; the refusal changes nothing, and the same write
/// succeeds once the drain has made room.
#[test]
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn a_positive_pending_limit_refuses_a_new_document_until_the_drain_makes_room() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            collection(1).into(),
            TxnBegin::default().into(),
            add(Some(0), "first", [1.0, 0.0, 0.0]).into(),
            refused_add(Some(0), &[("second", [0.0, 1.0, 0.0])], 1).into(),
            names(Some(0), json!([{"name": "first"}])).into(),
            pending(Some(0), 1).into(),
            commit().into(),
            add_once_drained("second", [0.0, 1.0, 0.0]).into(),
            names(None, json!([{"name": "first"}, {"name": "second"}])).into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A document that already has a pending entry replaces it at the limit.
#[test]
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn a_pending_document_is_replaced_at_the_limit() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            collection(1).into(),
            TxnBegin::default().into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "first", "vector": [0.0, 1.0, 0.0] })),
                txn: Some(0),
                common: Common {
                    capture: captures([("first", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "User".into(),
                doc_id: Text::reference("first"),
                doc_map: json!({ "vector": [1.0, 0.0, 0.0] }),
                txn: Some(0),
                ..Default::default()
            }
            .into(),
            pending(Some(0), 1).into(),
            Request {
                request: "query { User(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0, 0]}) } }".into(),
                txn: Some(0),
                expected_data: json!({ "User": [{
                    "name": "first",
                    "sim": m::similarity_score("COSINE", json!([1, 0, 0]), json!([1, 0, 0])),
                }] }),
                ..Default::default()
            }
            .into(),
            commit().into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A statement refused in an explicit transaction rolls back to its
/// savepoint with its pending entries: the rest of the transaction and, after
/// a discard, every other writer see the count from before it.
#[test]
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn a_refused_statement_and_a_discard_leave_no_count() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            collection(1).into(),
            TxnBegin::default().into(),
            refused_add(
                Some(0),
                &[("first", [1.0, 0.0, 0.0]), ("second", [0.0, 1.0, 0.0])],
                1,
            )
            .into(),
            pending(Some(0), 0).into(),
            add(Some(0), "third", [1.0, 0.0, 0.0]).into(),
            pending(Some(0), 1).into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
            pending(None, 0).into(),
            add(None, "fourth", [0.0, 0.0, 1.0]).into(),
            names(None, json!([{"name": "fourth"}])).into(),
        ],
        ..Default::default()
    }
    .execute();
}
