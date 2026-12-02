use integration_test::actions::{
    AddNACActorRelationship, Close, Request, Start, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::acp_support::{private_collection, private_doc, private_policy, read_name};

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
fn execute_explain_mutation_stays_in_its_discarded_transaction() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            private_policy().into(),
            private_collection().into(),
            private_doc("secret", "secret_doc").into(),
            TxnBegin {
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from("mutation @explain(type: execute) { update_Users(docID: \""),
                    Text::reference("secret_doc"),
                    Text::from("\", input: {name: \"changed\"}) { name } }"),
                ]),
                txn: Some(0),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read_name(1, "secret").into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
fn execute_explain_bypass_admin_updates_in_its_transaction() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            private_policy().into(),
            private_collection().into(),
            private_doc("secret", "secret_doc").into(),
            AddNACActorRelationship {
                relation: "admin".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnBegin {
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from("mutation @explain(type: execute) { update_Users(docID: \""),
                    Text::reference("secret_doc"),
                    Text::from("\", input: {name: \"changed\"}) { name } }"),
                ]),
                txn: Some(0),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read_name(1, "changed").into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
fn execute_explain_query_bypass_admin_keeps_its_counters() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            private_policy().into(),
            private_collection().into(),
            private_doc("secret", "secret_doc").into(),
            AddNACActorRelationship {
                relation: "admin".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    "query @explain(type: execute) { Users(filter: {name: {_eq: \"secret\"}}) { name } }"
                        .into(),
                expected_data: json!(integration_test::m::explain_scan(json!({
                    "filterMatches": 1,
                    "docFetches": 1,
                    "fieldFetches": 1,
                    "iterations": 2,
                    "indexFetches": 0,
                    "sizeOfResult": 1,
                }))),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnBegin {
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    "query @explain(type: execute) { Users(filter: {name: {_eq: \"secret\"}}) { name } }"
                        .into(),
                expected_data: json!(integration_test::m::explain_scan(json!({
                    "filterMatches": 1,
                    "docFetches": 1,
                    "fieldFetches": 1,
                    "iterations": 2,
                    "indexFetches": 0,
                    "sizeOfResult": 1,
                }))),
                txn: Some(0),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
