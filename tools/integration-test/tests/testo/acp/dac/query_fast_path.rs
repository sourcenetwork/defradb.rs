//! A query answers with the access decision its collection's active version makes,
//! whether or not the node compiled it, and an explicit transaction changes nothing
//! the node compiles or remembers until it commits (`defra.acp.query_fast_path` and
//! `defra.node_options.compiled_queries.uncommitted_schema`).

use integration_test::actions::{
    AddCollection, AddDACPolicy, AddDoc, CompiledQueryReport, NewNode, PatchCollection, Request,
    TxnBegin, TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn compiled(expected: serde_json::Value) -> integration_test::actions::Actions {
    CompiledQueryReport {
        expected_data: m::object(expected),
        ..Default::default()
    }
    .into()
}

fn query(
    request: &'static str,
    identity: u64,
    expected: serde_json::Value,
) -> integration_test::actions::Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        common: Common {
            identity_seed: Some(identity),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.query_fast_path")]
fn a_policy_bound_after_a_query_was_planned_protects_the_next_read() {
    let actions = vec![
        NewNode {
            compiled_queries: Some(true),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: r#"
name: fast-path-users
resources:
- name: users
  permissions:
  - name: delete
  - name: read
  - name: update
"#
            .into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"type Users @governed(root: "users-root") { name: String }"#.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Alice" })),
            common: Common {
                identity_seed: Some(2),
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // The first read is on a policy-less collection, so it may be compiled.
        query(
            "query { Users { name } }",
            2,
            json!({ "Users": [{ "name": "Alice" }] }),
        ),
        PatchCollection {
            patch: Text::concat([
                Text::from(r#"[{"op":"add","path":"/Users/Policy","value":{"ID":""#),
                Text::reference("policy"),
                Text::from(r#"","ResourceName":"users"}}]"#),
            ]),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // After the policy is bound, a caller it does not admit reads nothing even when
        // the node compiles the newly gated plan (the old ungated plan is never reused).
        query("query { Users { name } }", 3, json!({ "Users": [] })),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("doc"),
                Text::from(r#"") { cid fieldName } }"#),
            ]),
            expected_data: json!({ "_commits": [] }),
            common: Common {
                identity_seed: Some(3),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        compiled(json!({ "enabled": true, "answered": 2 })),
        // The owner still reads the document through the gated compiled path.
        query(
            "query { Users { name } }",
            1,
            json!({ "Users": [{ "name": "Alice" }] }),
        ),
        compiled(json!({ "enabled": true, "answered": 3, "repeated": 1 })),
    ];
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.uncommitted_schema")]
fn a_read_only_transaction_answers_without_remembering_the_query() {
    let actions = vec![
        NewNode {
            compiled_queries: Some(true),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"type Item { name: String age: Int }"#.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "age": 2 })),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            read_only: true,
            ..Default::default()
        }
        .into(),
        Request {
            txn: Some(0),
            request: "query { Item(filter: {age: {_gt: 1}}) { name } }".into(),
            expected_data: json!({ "Item": [{ "name": "one" }] }),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 0,
            ..Default::default()
        }
        .into(),
        // The transaction's read remembered nothing, so the next autocommit read
        // runs the long way and remembers itself: it is no repeat.
        query(
            "query { Item(filter: {age: {_gt: 1}}) { name } }",
            0,
            json!({ "Item": [{ "name": "one" }] }),
        ),
        compiled(json!({ "enabled": true, "repeated": 0 })),
        // The autocommit read did remember, so the same text again is a repeat.
        query(
            "query { Item(filter: {age: {_gt: 1}}) { name } }",
            0,
            json!({ "Item": [{ "name": "one" }] }),
        ),
        compiled(json!({ "enabled": true, "repeated": 1 })),
    ];
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.uncommitted_schema")]
fn a_transaction_that_adds_a_collection_registers_nothing_until_it_commits() {
    let actions = vec![
        NewNode {
            compiled_queries: Some(true),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"type Item { name: String age: Int }"#.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "age": 2 })),
            ..Default::default()
        }
        .into(),
        TxnBegin::default().into(),
        // The transaction adds a collection, runs a query on it and discards. Nothing
        // of it is compiled, remembered or shared with another caller.
        AddCollection {
            sdl: r#"type Draft { title: String }"#.into(),
            txn: Some(0),
            ..Default::default()
        }
        .into(),
        Request {
            txn: Some(0),
            request: "query { Draft { title } }".into(),
            expected_data: json!({ "Draft": [] }),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 0,
            ..Default::default()
        }
        .into(),
        compiled(json!({ "enabled": true, "answered": 0, "prepared": 0, "shared": 0 })),
        // The collection the transaction never committed does not exist.
        Request {
            request: "query { Draft { title } }".into(),
            expected_error: Some("Cannot query field \"Draft\" on type \"Query\".".into()),
            ..Default::default()
        }
        .into(),
    ];
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}
