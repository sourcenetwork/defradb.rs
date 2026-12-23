//! Relationship changes against a shared Vera deployment.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, Close,
    DeleteDACActorRelationship, NewNode, Request, Start, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::identity::ED25519_IDENTITY_BASE;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const OWNER: u64 = ED25519_IDENTITY_BASE + 2;
const READER: u64 = 3;
const TXN_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

fn as_owner(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: Some(OWNER),
        ..Default::default()
    }
}

fn remote_document(enable_nac: bool) -> Vec<Actions> {
    vec![
        NewNode {
            is_document_acp_test: true,
            common: Common {
                node: Some("service".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        NewNode {
            node_identity_seed: Some(0),
            with_identity: true,
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac,
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: r#"
description: A Policy
name: Test Policy
resources:
- name: users
  permissions:
  - expr: deleter
    name: delete
  - expr: reader
    name: read
  - expr: updater
    name: update
  relations:
  - manages:
    - deleter
    - reader
    - updater
    name: admin
    types:
    - actor
  - name: deleter
    types:
    - actor
  - name: reader
    types:
    - actor
  - name: updater
    types:
    - actor
"#
            .into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..as_owner("db0")
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from("type Users @policy(id: \""),
                Text::reference("policy"),
                Text::from("\", resource: \"users\") { name: String }"),
            ]),
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Alice" })),
            common: Common {
                capture: captures([("doc", "/docID")]),
                retry: true,
                ..as_owner("db0")
            },
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.cli.identity.vera_delegation")]
fn a_cli_ed25519_identity_grants_under_nac_and_reads_dac_status() {
    let mut actions = remote_document(true);
    actions.push(grant(READER, None).into());
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

fn grant(target: u64, txn: Option<usize>) -> AddDACActorRelationship {
    AddDACActorRelationship {
        txn,
        collection: "Users".into(),
        doc_id: Text::reference("doc"),
        relation: "reader".into(),
        target_identity_seed: Some(target),
        expected_data: json!({ "existedAlready": false }),
        common: as_owner("db0"),
        ..Default::default()
    }
}

fn as_reader() -> Common {
    Common {
        node: Some("db0".into()),
        identity_seed: Some(READER),
        ..Default::default()
    }
}

fn reader_query(expected_data: serde_json::Value, eventually: Option<Eventually>) -> Request {
    Request {
        request: "query { Users { name } }".into(),
        expected_data,
        common: Common {
            eventually,
            ..as_reader()
        },
        ..Default::default()
    }
}

fn reader_has_access() -> Request {
    reader_query(
        json!({ "Users": [{ "name": "Alice" }] }),
        Some(Eventually::default()),
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.remote_relationship_prepared")]
fn a_client_grants_on_an_existing_remote_object_in_an_explicit_transaction() {
    let mut actions = remote_document(false);
    actions.extend([
        grant(ED25519_IDENTITY_BASE + 7, None).into(),
        TxnBegin {
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        grant(READER, Some(0)).into(),
        reader_query(json!({ "Users": [] }), None).into(),
        TxnCommit {
            txn: 0,
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        reader_has_access().into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(TXN_CLIENTS),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.remote_relationship_prepared")]
fn a_client_checks_revocation_authority_in_an_explicit_transaction() {
    let mut actions = remote_document(false);
    let revoke = DeleteDACActorRelationship {
        txn: Some(0),
        collection: "Users".into(),
        doc_id: Text::reference("doc"),
        relation: "reader".into(),
        target_identity_seed: Some(READER),
        common: as_reader(),
        ..Default::default()
    };
    actions.extend([
        grant(READER, None).into(),
        reader_has_access().into(),
        TxnBegin {
            common: as_reader(),
            ..Default::default()
        }
        .into(),
        DeleteDACActorRelationship {
            expected_error: Some(
                "cannot delete relationship: actor is not a manager of relation".into(),
            ),
            ..revoke.clone()
        }
        .into(),
        TxnCommit {
            txn: 0,
            common: as_reader(),
            ..Default::default()
        }
        .into(),
        reader_has_access().into(),
        TxnBegin {
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        DeleteDACActorRelationship {
            txn: Some(1),
            expected_data: json!({ "recordFound": true }),
            common: as_owner("db0"),
            ..revoke
        }
        .into(),
        reader_query(json!({ "Users": [{ "name": "Alice" }] }), None).into(),
        TxnCommit {
            txn: 1,
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        reader_query(json!({ "Users": [] }), Some(Eventually::default())).into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(TXN_CLIENTS),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.remote_relationship_prepared")]
fn a_client_rolls_back_after_shared_vera_becomes_unavailable() {
    let mut actions = remote_document(false);
    let read_probe = Request {
        request: "query { Probe { name } }".into(),
        common: as_owner("db0"),
        ..Default::default()
    };
    actions.extend([
        grant(READER, None).into(),
        reader_has_access().into(),
        AddCollection {
            sdl: "type Probe { name: String }".into(),
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            txn: Some(0),
            request: r#"mutation { add_Probe(input: {name: "earlier write"}) { name } }"#.into(),
            expected_data: json!({ "add_Probe": [{ "name": "earlier write" }] }),
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        Close {
            common: Common {
                node: Some("service".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            expected_data: serde_json::Value::Null,
            expected_error: Some("ACP provider unavailable:".into()),
            ..grant(ED25519_IDENTITY_BASE + 7, Some(0))
        }
        .into(),
        Request {
            txn: Some(0),
            expected_data: json!({ "Probe": [{ "name": "earlier write" }] }),
            ..read_probe.clone()
        }
        .into(),
        TxnDiscard {
            txn: 0,
            common: as_owner("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            expected_data: json!({ "Probe": [] }),
            ..read_probe
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(TXN_CLIENTS),
        without_db: true,
        ..Default::default()
    }
    .execute();
}
