//! A read pinned to a collection version is authorized as the collection's
//! active version is: a stranger that names the policy-less version a retained
//! document was written at reads nothing, from the user query as from
//! `_commits`, and the owner still reads both.

use integration_test::actions::{
    AddCollection, AddDACPolicy, AddDoc, GetCollections, PatchCollection, Request, TxnBegin,
    TxnCommit,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn query<Q>(request: Q, identity: u64, expected: serde_json::Value) -> Request
where
    Q: Into<Text>,
{
    Request {
        request: request.into(),
        expected_data: expected,
        common: Common {
            identity_seed: Some(identity),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The setup every case shares: a policy-less `Users` (v1) holding one
/// document, patched to a v2 that binds the policy, so the retained document
/// lives at a version whose record has no policy.
fn setup() -> Vec<integration_test::actions::Actions> {
    vec![
        AddDACPolicy {
            policy: r#"
name: pinned-users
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
            sdl: r#"type Users @governed(root: "pinned-users-root") { name: String }"#.into(),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            common: Common {
                capture: captures([("old", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Alice" })),
            common: Common {
                identity_seed: Some(1),
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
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
    ]
}

/// A stranger asking the policy-less version reads no row: the active
/// version's policy decides, at the snapshot the rows come from.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing.pinned_read")]
fn a_stranger_pinned_to_the_policy_less_version_reads_nothing() {
    let actions = setup()
        .into_iter()
        .chain(vec![
            // Unpinned, for the baseline the pinned answer must match.
            query("query { Users { _docID name } }", 2, json!({ "Users": [] })).into(),
            // Pinned to v1, whose own record carries no policy.
            {
                let mut pinned =
                    query("query { Users { _docID name } }", 2, json!({ "Users": [] }));
                pinned.collection_version = Some(Text::reference("old"));
                pinned
            }
            .into(),
            // The stranger's commit history of the document is empty too, pinned.
            {
                let mut pinned = query(
                    Text::concat([
                        Text::from(r#"query { _commits(docID: ""#),
                        Text::reference("doc"),
                        Text::from(r#"") { cid fieldName } }"#),
                    ]),
                    2,
                    json!({ "_commits": [] }),
                );
                pinned.collection_version = Some(Text::reference("old"));
                pinned
            }
            .into(),
            // The owner still reads the row through the policy-less version.
            {
                let mut pinned = query(
                    "query { Users { _docID name } }",
                    1,
                    json!({ "Users": [{ "_docID": m::r("doc"), "name": "Alice" }] }),
                );
                pinned.collection_version = Some(Text::reference("old"));
                pinned
            }
            .into(),
        ])
        .collect();
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// The owner reads its row and its commits through the policy-less version.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing.pinned_read")]
fn the_owner_pinned_to_the_policy_less_version_still_reads_its_row_and_commits() {
    let actions = setup()
        .into_iter()
        .chain(vec![
            {
                let mut pinned = query(
                    "query { Users { name } }",
                    1,
                    json!({ "Users": [{ "name": "Alice" }] }),
                );
                pinned.collection_version = Some(Text::reference("old"));
                pinned
            }
            .into(),
            {
                let mut pinned = query(
                    Text::concat([
                        Text::from(r#"query { _commits(docID: ""#),
                        Text::reference("doc"),
                        Text::from(r#"") { cid fieldName } }"#),
                    ]),
                    1,
                    json!({ "_commits": [
                    { "cid": m::cid(), "fieldName": "name" },
                    { "cid": m::cid(), "fieldName": "_C" },
                ] }),
                );
                pinned.collection_version = Some(Text::reference("old"));
                pinned
            }
            .into(),
        ])
        .collect();
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// A transaction that saw the binding gates its query and its `_commits` the
/// same way, for the owner and for a stranger alike.
///
/// A transaction is owned by the identity that opened it, so each actor reads
/// in one of its own, opened one after the other; both opened after the
/// binding, so both see it.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing.pinned_read")]
fn a_transaction_that_saw_the_binding_gates_its_query_and_its_commits_alike() {
    let in_txn = |mut request: Request, txn: usize| {
        request.txn = Some(txn);
        integration_test::actions::Actions::from(request)
    };
    let mut actions: Vec<integration_test::actions::Actions> = setup();

    // The owner, in a transaction of its own: it sees the binding and reads.
    actions.push(
        TxnBegin {
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(in_txn(
        query(
            "query { Users { name } }",
            1,
            json!({ "Users": [{ "name": "Alice" }] }),
        ),
        0,
    ));
    actions.push(in_txn(
        query(
            Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("doc"),
                Text::from(r#"") { cid fieldName } }"#),
            ]),
            1,
            json!({ "_commits": [
                { "cid": m::cid(), "fieldName": "name" },
                { "cid": m::cid(), "fieldName": "_C" },
            ] }),
        ),
        0,
    ));
    actions.push(
        TxnCommit {
            txn: 0,
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );

    // A stranger, in a transaction of its own: the same binding gates both
    // of its reads to nothing, so its two answers agree.
    actions.push(
        TxnBegin {
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(in_txn(
        query("query { Users { name } }", 2, json!({ "Users": [] })),
        1,
    ));
    actions.push(in_txn(
        query(
            Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("doc"),
                Text::from(r#"") { cid fieldName } }"#),
            ]),
            2,
            json!({ "_commits": [] }),
        ),
        1,
    ));
    actions.push(
        TxnCommit {
            txn: 1,
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );

    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// A stranger writing through the policy-less version is refused: the write's
/// access control is the active version's policy, as the read's is.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing.pinned_read")]
fn a_stranger_pinned_to_the_policy_less_version_cannot_write() {
    let actions = setup()
        .into_iter()
        .chain(vec![{
            let mut pinned = query(
                Text::concat([
                    Text::from(r#"mutation { update_Users(docID: ""#),
                    Text::reference("doc"),
                    Text::from(r#"", input: {name: "Mallory"}) { name } }"#),
                ]),
                2,
                json!({ "update_Users": [] }),
            );
            pinned.collection_version = Some(Text::reference("old"));
            pinned
        }
        .into()])
        .collect();
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}
