//! A deleted document's retained history keeps its access control
//! (`defra.acp.deleted_history`): the commits and the signed blocks of a
//! deleted document stay hidden from an actor that could not read it, stay
//! readable by one that could, and a later revocation takes effect.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    DeleteDACActorRelationship, DeleteDoc, GenesisReadAccessSpec, NewNode, PurgeDocs, Request,
    Restart, TxnBegin, TxnCommit, VerifyBlockSignature, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const OWNER: u64 = 1;
const READER: u64 = 2;
const FOREIGN: u64 = 3;
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const POLICY: &str = r#"
name: test
description: a policy with a reader relation the owner manages

resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: finalize
  - name: update
  - name: delete

  relations:
  - name: reader
    types:
    - actor

  - name: admin
    manages:
    - reader
    types:
    - actor
"#;

fn as_seed(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// A signing node with the `Users` collection under [`POLICY`] and one
/// document the owner added, captured as `doc`, whose composite head is
/// captured as `head`.
fn protected_document() -> Vec<Actions> {
    vec![
        NewNode {
            enable_signing: true,
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(OWNER),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "secret" })),
            common: Common {
                identity_seed: Some(OWNER),
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: commits_query(r#", filter: {fieldName: {_eq: "_C"}}"#),
            expected_data: json!({ "_commits": [{ "cid": m::cid() }] }),
            common: Common {
                identity_seed: Some(OWNER),
                capture: captures([("head", "/data/_commits/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn commits_query(extra: &str) -> Text {
    Text::concat([
        Text::from(r#"query { _commits(docID: ""#),
        Text::reference("doc"),
        Text::from(format!(r#""{extra}) {{ cid }} }}"#)),
    ])
}

fn commits(seed: u64, expected: Value) -> Actions {
    Request {
        request: commits_query(""),
        expected_data: json!({ "_commits": expected }),
        common: as_seed(seed),
        ..Default::default()
    }
    .into()
}

fn head_block(seed: u64, expected_error: Option<&str>) -> Actions {
    VerifyBlockSignature {
        signer_seed: Some(OWNER),
        cid: Text::reference("head"),
        expected_error: expected_error.map(str::to_owned),
        common: as_seed(seed),
        ..Default::default()
    }
    .into()
}

fn delete(txn: Option<usize>) -> Actions {
    DeleteDoc {
        collection: "Users".into(),
        doc_id: Text::reference("doc"),
        txn,
        common: as_seed(OWNER),
        ..Default::default()
    }
    .into()
}

fn grant_reader() -> Actions {
    AddDACActorRelationship {
        collection: "Users".into(),
        doc_id: Text::reference("doc"),
        relation: "reader".into(),
        target_identity_seed: Some(READER),
        expected_data: json!({ "existedAlready": false }),
        common: as_seed(OWNER),
        ..Default::default()
    }
    .into()
}

fn denied(seed: u64) -> [Actions; 2] {
    [
        commits(seed, json!([])),
        head_block(seed, Some("missing permission")),
    ]
}

fn allowed(seed: u64) -> [Actions; 2] {
    [commits(seed, m::nonempty()), head_block(seed, None)]
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn run_clients(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.deleted_history.hidden")]
#[ignore = "under a document policy a block is signed with the key of the request identity (defra.acp.documents.signed); the ed25519 test key the request carries belongs to another DID"]
fn a_deleted_documents_history_stays_hidden_from_an_actor_without_access() {
    let mut actions = protected_document();
    actions.extend(denied(FOREIGN));
    actions.push(delete(None));
    actions.extend(denied(FOREIGN));
    actions.extend(allowed(OWNER));
    actions.push(Restart::default().into());
    actions.extend(denied(FOREIGN));
    actions.extend(allowed(OWNER));
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.deleted_history.hidden")]
#[ignore = "under a document policy a block is signed with the key of the request identity (defra.acp.documents.signed); the ed25519 test key the request carries belongs to another DID"]
fn a_delete_committed_in_a_transaction_keeps_the_history_hidden() {
    let mut actions = protected_document();
    // Signed embedded requests enter the transaction as the node principal,
    // while document access still uses the caller named by `delete`.
    actions.push(TxnBegin::default().into());
    actions.push(delete(Some(0)));
    actions.push(
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
    );
    actions.extend(denied(FOREIGN));
    actions.extend(allowed(OWNER));
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.deleted_history.hidden")]
fn a_delete_committed_in_a_transaction_keeps_the_commits_hidden_for_every_client() {
    let mut actions = protected_document();
    actions.push(
        TxnBegin {
            common: as_seed(OWNER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            txn: Some(0),
            request: Text::concat([
                Text::from(r#"mutation { delete_Users(docID: ""#),
                Text::reference("doc"),
                Text::from(r#"") { _docID } }"#),
            ]),
            expected_data: json!({ "delete_Users": [{ "_docID": m::r("doc") }] }),
            common: as_seed(OWNER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        TxnCommit {
            txn: 0,
            common: as_seed(OWNER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(commits(FOREIGN, json!([])));
    actions.push(commits(OWNER, m::nonempty()));
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.deleted_history.grants")]
#[ignore = "under a document policy a block is signed with the key of the request identity (defra.acp.documents.signed); the ed25519 test key the request carries belongs to another DID"]
fn a_reader_keeps_a_deleted_documents_history_until_revoked() {
    let mut actions = protected_document();
    actions.push(grant_reader());
    actions.push(delete(None));
    actions.extend(allowed(READER));
    actions.push(
        DeleteDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_identity_seed: Some(READER),
            expected_data: json!({ "recordFound": true }),
            common: as_seed(OWNER),
            ..Default::default()
        }
        .into(),
    );
    actions.extend(denied(READER));
    actions.extend(allowed(OWNER));
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.deleted_history.grants")]
fn a_reader_keeps_a_deleted_documents_commits_until_revoked_for_every_client() {
    let mut actions = protected_document();
    actions.push(grant_reader());
    actions.push(delete(None));
    actions.push(commits(READER, m::nonempty()));
    actions.push(
        DeleteDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_identity_seed: Some(READER),
            expected_data: json!({ "recordFound": true }),
            common: as_seed(OWNER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(commits(READER, json!([])));
    actions.push(commits(OWNER, m::nonempty()));
    run_clients(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.deleted_history.purge")]
fn a_purged_document_added_again_by_its_creator_keeps_its_relationships() {
    let mut actions = protected_document();
    actions.push(grant_reader());
    actions.push(delete(None));
    actions.push(
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("doc")],
            expected_count: Some(1),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "secret" })),
            expected_data: json!({ "docID": m::r("doc") }),
            common: as_seed(OWNER),
            ..Default::default()
        }
        .into(),
    );
    // The relationship log never forgets: the creator's second create of the
    // document counts with the first, and the grant made before the purge
    // still holds.
    actions.push(
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "secret" }] }),
            common: as_seed(READER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "secret" }] }),
            common: as_seed(OWNER),
            ..Default::default()
        }
        .into(),
    );
    run_clients(integration_test::scenario_id!(), actions);
}

/// The DocID of a signed create names its signer, so the same content added
/// by another creator after the purge is another document: the first
/// document's grant does not reach it.
#[test]
#[mantra_macros::req_test("defra.acp.deleted_history.purge")]
fn another_creator_adding_a_purged_documents_content_gets_another_doc_id() {
    let mut actions = protected_document();
    actions.push(grant_reader());
    actions.push(delete(None));
    actions.push(
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("doc")],
            expected_count: Some(1),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "secret" })),
            expected_data: json!({ "docID": m::not(m::r("doc")) }),
            common: as_seed(FOREIGN),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: as_seed(READER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "secret" }] }),
            common: as_seed(FOREIGN),
            ..Default::default()
        }
        .into(),
    );
    run_clients(integration_test::scenario_id!(), actions);
}

fn on_node(node: &str, seed: u64) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: Some(seed),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.deleted_history.hidden")]
#[mantra_macros::req_test("defra.acp.documents.unknown_unread")]
fn a_deleted_documents_history_stays_hidden_after_peer_replication() {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            enable_signing: true,
            network: true,
            with_identity: true,
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // The receiver registers the replica's owner only for a collection
        // its host opted into genesis read access; the genesis names no
        // reader, so the owner alone reads it there.
        NewNode {
            enable_signing: true,
            network: true,
            with_identity: true,
            genesis_read_access: Some(Box::new(GenesisReadAccessSpec {
                collection: "Users".into(),
                addressed_by: Some("addressee".into()),
            })),
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for (node, capture) in [("db0", "policy0"), ("db1", "policy1")] {
        actions.push(
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    node: Some(node.into()),
                    identity_seed: Some(OWNER),
                    capture: captures([(capture, "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for (node, policy) in [("db0", "policy0"), ("db1", "policy1")] {
        actions.push(
            AddCollection {
                sdl: Text::concat([
                    Text::from(r#"type Users @policy(id: ""#),
                    Text::reference(policy),
                    Text::from(r#"", resource: "users") { name: String }"#),
                ]),
                common: Common {
                    node: Some(node.into()),
                    identity_seed: Some(OWNER),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        WaitForPeersEvents {
            start: true,
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "secret" })),
            common: Common {
                node: Some("db0".into()),
                identity_seed: Some(OWNER),
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // The replica is sent the document only while its node holds share.
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_identity_node: Some("db1".into()),
            expected_data: json!({ "existedAlready": false }),
            common: Common {
                node: Some("db0".into()),
                identity_seed: Some(OWNER),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                node: Some("db0".into()),
                capture: captures([("head", "/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("head")),
            expected_data: json!({}),
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        DeleteDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            common: Common {
                node: Some("db0".into()),
                identity_seed: Some(OWNER),
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                node: Some("db0".into()),
                capture: captures([("deletedHead", "/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("deletedHead")),
            expected_data: json!({}),
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // The deleted head can be stored before it merges, while it waits
        // for the policy operations it pins and the replica's log does not
        // know the document yet: the checks hold then as after it lands.
        Request {
            request: commits_query(""),
            expected_data: json!({ "_commits": [] }),
            common: on_node("db1", FOREIGN),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(cid: ""#),
                Text::reference("deletedHead"),
                Text::from(r#"", showVoid: true) { cid } }"#),
            ]),
            expected_data: json!({ "_commits": [] }),
            common: on_node("db1", FOREIGN),
            ..Default::default()
        }
        .into(),
        VerifyBlockSignature {
            signer_seed: Some(OWNER),
            cid: Text::reference("deletedHead"),
            expected_error: Some("missing permission".into()),
            common: on_node("db1", FOREIGN),
            ..Default::default()
        }
        .into(),
        Request {
            request: commits_query(""),
            expected_data: json!({ "_commits": m::nonempty() }),
            common: Common {
                eventually: Some(Eventually::default()),
                ..on_node("db1", OWNER)
            },
            ..Default::default()
        }
        .into(),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.id = integration_test::scenario_id!();
    case.client_types = Some(&[ClientType::InProcess]);
    case.without_db = true;
    case.execute();
}

#[test]
#[mantra_macros::req_test("go.query.one_to_many.time-travel")]
fn a_historical_relation_checks_the_related_documents_read_permission() {
    let mut actions = protected_document();
    actions.extend([
        AddCollection {
            sdl: "type Books { title: String, author: Users }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Books".into(),
            doc_map: Some(json!({ "title": "Public", "_authorID": m::r("doc") })),
            common: Common {
                identity_seed: Some(OWNER),
                capture: captures([("book", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { Books(docID: ""#),
                Text::reference("book"),
                Text::from(r#"") { _version { cid } } }"#),
            ]),
            common: Common {
                capture: captures([("book_head", "/data/Books/0/_version/0/cid")]),
                ..as_seed(OWNER)
            },
            ..Default::default()
        }
        .into(),
        delete(None),
    ]);
    for (seed, author) in [(OWNER, json!({"name": "secret"})), (FOREIGN, Value::Null)] {
        actions.push(
            Request {
                request: Text::concat([
                    Text::from(r#"query { Books(cid: ""#),
                    Text::reference("book_head"),
                    Text::from(r#"", docID: ""#),
                    Text::reference("book"),
                    Text::from(r#"") { title author { name } } }"#),
                ]),
                expected_data: json!({ "Books": [{ "title": "Public", "author": author }] }),
                common: Common {
                    compare: Some(true),
                    ..as_seed(seed)
                },
                ..Default::default()
            }
            .into(),
        );
    }
    run_clients(integration_test::scenario_id!(), actions);
}
