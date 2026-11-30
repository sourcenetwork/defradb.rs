use integration_test::actions::{
    Actions, AddCollection, FailWalSync, NewNode, Request, TxnBegin, TxnCommit, TxnOutcome,
};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use query::CommitOutcome;
use serde_json::json;

const ADD_ITEM: &str = r#"mutation { add_Item(input: {label: "staged"}) { _docID } }"#;
const WAL_FAILURE: &str = "injected WAL sync failure";

fn persistent_node() -> Vec<Actions> {
    vec![
        NewNode {
            database_dir: Some(String::new()),
            wal_faults: true,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Item { label: String }".into(),
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.txn.commit-outcome")]
fn a_wal_sync_error_reports_unknown() {
    let mut actions = persistent_node();
    actions.extend([
        TxnBegin::default().into(),
        Request {
            txn: Some(0),
            request: ADD_ITEM.into(),
            expected_data: json!({"add_Item": [{"_docID": integration_test::m::doc_id()}]}),
            ..Default::default()
        }
        .into(),
        FailWalSync::default().into(),
        TxnCommit {
            expected_error: Some(WAL_FAILURE.into()),
            expected_outcome: Some(CommitOutcome::Unknown),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions.clone())
    }
    .execute();
    actions.push(
        TxnOutcome {
            expected_data: json!({"outcome": "unknown"}),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        client_types: Some(&[ClientType::RustHttp]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.commit-outcome")]
fn an_autocommit_wal_sync_error_reports_unknown() {
    let mut actions = persistent_node();
    actions.extend([
        FailWalSync::default().into(),
        Request {
            request: ADD_ITEM.into(),
            expected_error: Some(WAL_FAILURE.into()),
            expected_error_code: Some("COMMIT_OUTCOME_UNKNOWN".into()),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
