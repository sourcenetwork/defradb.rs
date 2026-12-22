use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, Request, TxnBegin, TxnCommit,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn actor(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

fn request_as(seed: u64, request: &str, expected: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        common: actor(seed),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn a_hidden_index_match_does_not_block_an_upsert_add() {
    let read = "{ Run(order: {runId: ASC}) { runId state note } }";
    TestCase::from_actions(vec![
        AddDACPolicy {
            policy: r#"
name: private_runs
resources:
- name: run
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
  relations:
  - name: reader
    types: [actor]
"#
            .into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..actor(1)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Run @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "run") { owner: String @index runId: String state: String note: String }"#),
            ]),
            ..Default::default()
        }
        .into(),
        request_as(
            1,
            r#"mutation { add_Run(input: [{owner: "o", runId: "r00", state: "running"}, {owner: "o", runId: "r01", state: "queued"}]) { runId } }"#,
            json!({ "add_Run": [{ "runId": "r00" }, { "runId": "r01" }] }),
        ),
        request_as(2, read, json!({ "Run": [] })),
        TxnBegin { common: actor(2), ..Default::default() }.into(),
        Request {
            request: r#"mutation { upsert_Run(filter: {owner: {_eq: "o"}, state: {_eq: "running"}}, add: {owner: "o", runId: "r01", state: "running", note: "added"}, update: {note: "updated"}) { runId note } }"#.into(),
            txn: Some(0),
            expected_data: json!({ "upsert_Run": [{ "runId": "r01", "note": "added" }] }),
            common: actor(2),
            ..Default::default()
        }
        .into(),
        request_as(
            1,
            r#"mutation { update_Run(filter: {runId: {_eq: "r01"}}, input: {state: "running"}) { runId } }"#,
            json!({ "update_Run": [{ "runId": "r01" }] }),
        ),
        TxnCommit { txn: 0, common: actor(2), ..Default::default() }.into(),
        request_as(2, read, json!({ "Run": [{ "runId": "r01", "state": "running", "note": "added" }] })),
        request_as(1, read, json!({ "Run": [
            { "runId": "r00", "state": "running", "note": null },
            { "runId": "r01", "state": "running", "note": null },
        ] })),
    ])
    .execute();
}
