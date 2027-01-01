//! A refresh leaves the generation it replaced behind; the sweep removes it
//! in the background, so the view's stored rows come back to one build's.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, NewNode, RefreshViews, Request, StorageStats,
    TxnBegin, TxnCommit,
};
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::{json, Value};

/// The storage report with the view `Output` holding `rows` stored rows.
fn view_rows(rows: u64) -> Value {
    m::object(json!({
        "collections": m::unordered(json!([
            m::object(json!({"names": ["Source"]})),
            m::object(json!({
                "names": ["Output"],
                "datastore_by_kind": m::object(json!({
                    "indexes": m::object(json!({"keys": rows})),
                })),
            })),
        ])),
    }))
}

/// Reads the storage report until `Output` holds `rows` stored rows: the
/// build `AddView` starts and the sweep a refresh asks for both run after
/// their commit.
fn stats(rows: u64) -> Actions {
    StorageStats {
        expected_data: view_rows(rows),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(30_000),
                ..Default::default()
            }),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn refresh(txn: Option<usize>) -> Actions {
    RefreshViews {
        collection_name: Some("Output".into()),
        txn,
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.view.gc.replaced_output")]
#[mantra_macros::req_test("defra.storage_stats.view_output")]
fn refreshes_leave_one_generation_of_rows() {
    let mut actions: Vec<Actions> = vec![AddCollection {
        sdl: "type Source { value: Int }".into(),
        ..Default::default()
    }
    .into()];
    for value in [1, 2, 3] {
        actions.push(
            AddDoc {
                collection: "Source".into(),
                doc_map: Some(json!({ "value": value })),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        AddView {
            query: "Source { value }".into(),
            sdl: "type Output { value: Int }".into(),
            ..Default::default()
        }
        .into(),
        stats(3),
        refresh(None),
        refresh(None),
        refresh(None),
        TxnBegin::default().into(),
        refresh(Some(0)),
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
        stats(3),
        AddDoc {
            collection: "Source".into(),
            doc_map: Some(json!({ "value": 4 })),
            ..Default::default()
        }
        .into(),
        refresh(None),
        stats(4),
        Request {
            request: "query { Output(order: {value: ASC}) { value } }".into(),
            expected_data: json!({
                "Output": [{"value": 1}, {"value": 2}, {"value": 3}, {"value": 4}]
            }),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// How long the reclaim of tree nodes, which runs once a minute, is given.
const RECLAIM_MILLIS: u64 = 150_000;

/// A server started with `defradb start` removes the view-level trees that
/// refreshes replaced: only the last one's node is left.
#[test]
#[mantra_macros::req_test("defra.view.gc.replaced_output")]
fn a_server_removes_the_view_trees_refreshes_replaced() {
    let nodes = |keys: Value, timeout| -> Actions {
        StorageStats {
            expected_data: m::object(json!({
                "stores": m::object(json!({"other": m::object(json!({"keys": keys}))})),
            })),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(timeout),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    let mut actions: Vec<Actions> = vec![
        NewNode {
            process: Some(ProcessBinary::Rust),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Source { value: Int }".into(),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "Source { value }".into(),
            sdl: "type Output @storage(mode: Materialized) { value: Int }".into(),
            ..Default::default()
        }
        .into(),
    ];
    for value in 1..=4 {
        actions.push(
            AddDoc {
                collection: "Source".into(),
                doc_map: Some(json!({ "value": value })),
                ..Default::default()
            }
            .into(),
        );
        actions.push(refresh(None));
    }
    actions.extend([nodes(json!(4), 30_000), nodes(json!(1), RECLAIM_MILLIS)]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp]),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}
