//! The database core makes every node access decision, whichever surface a
//! request comes through and whether it runs in an explicit transaction or
//! in autocommit (#3716, #2611).

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddNACActorRelationship, Close, HttpAuth,
    Request, Start, TxnBegin, TxnCommit,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

const NOT_AUTHORIZED: &str = "not authorized to perform operation. Permission: get-collection";

/// The clients that send a signed bearer token over HTTP.
const TOKEN_CLIENTS: &[ClientType] = &[ClientType::RustHttp, ClientType::Cli, ClientType::GoHttp];

fn as_seed(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// NAC started by identity 1 on a node whose own identity is node seed 0;
/// identity 1 adds a collection and a document, captured as `doc`.
fn setup() -> Vec<ActionInstance<Actions>> {
    vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            node_identity_seed: Some(0),
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: Common {
                capture: captures([("doc", "/docID")]),
                ..as_seed(1)
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// `GET /api/v0/collections/User/document/{doc}` signed by `seed`.
fn rest_read(seed: u64, expected: serde_json::Value) -> ActionInstance<Actions> {
    HttpAuth {
        get: Some(Text::concat([
            Text::from("/api/v0/collections/User/document/"),
            Text::reference("doc"),
        ])),
        expected_data: expected,
        common: as_seed(seed),
        ..Default::default()
    }
    .into()
}

/// A REST document read is decided by the core as Go's collection lookup
/// then `GetDocument` decide it: a caller without `get-collection` is refused
/// with 401 naming it, and the owner reads the document.
#[test]
#[mantra_macros::req_test("defra.acp.nac_core_decision")]
fn a_rest_document_read_is_refused_naming_get_collection() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: setup()
            .into_iter()
            .chain([
                rest_read(2, json!({ "status": 401, "error": NOT_AUTHORIZED })),
                rest_read(
                    1,
                    json!({ "status": 200, "body": m::object(json!({ "name": "Shahzad" })) }),
                ),
            ])
            .collect(),
        client_types: Some(TOKEN_CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// The node's own identity holds every permission without a grant, as Go's
/// `checkNodeAccess` allows it; another identity without a grant is refused.
#[test]
#[mantra_macros::req_test("defra.acp.nac_core_decision")]
fn the_nodes_own_identity_is_allowed_without_a_grant() {
    let as_node = || Common {
        identity_node: Some("db".into()),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: setup()
            .into_iter()
            .chain([
                AddDoc {
                    collection: "User".into(),
                    doc_map: Some(json!({ "name": "Islam" })),
                    common: as_node(),
                    ..Default::default()
                }
                .into(),
                Request {
                    request: "query{ User { name } }".into(),
                    expected_data: json!({
                        "User": m::unordered(json!([{ "name": "Shahzad" }, { "name": "Islam" }])),
                    }),
                    common: as_node(),
                    ..Default::default()
                }
                .into(),
                Request {
                    request: "query{ User { name } }".into(),
                    expected_error: Some(NOT_AUTHORIZED.into()),
                    common: as_seed(2),
                    ..Default::default()
                }
                .into(),
            ])
            .collect(),
        ..Default::default()
    }
    .execute();
}

/// Inside an explicit transaction it began, a caller without
/// `get-collection` is refused as in autocommit, for a read and for a write,
/// and the refused write leaves nothing once the transaction commits.
#[test]
#[mantra_macros::req_test("defra.acp.nac_core_decision")]
fn an_explicit_transaction_is_refused_as_autocommit_is() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: setup()
            .into_iter()
            .chain([
                TxnBegin {
                    common: as_seed(2),
                    ..Default::default()
                }
                .into(),
                Request {
                    request: "query{ User { name } }".into(),
                    txn: Some(0),
                    expected_error: Some(NOT_AUTHORIZED.into()),
                    common: as_seed(2),
                    ..Default::default()
                }
                .into(),
                AddDoc {
                    collection: "User".into(),
                    doc_map: Some(json!({ "name": "Intruder" })),
                    txn: Some(0),
                    expected_error: Some(NOT_AUTHORIZED.into()),
                    common: as_seed(2),
                    ..Default::default()
                }
                .into(),
                TxnCommit {
                    txn: 0,
                    common: as_seed(2),
                    ..Default::default()
                }
                .into(),
                Request {
                    request: "query{ User { name } }".into(),
                    expected_data: json!({ "User": [{ "name": "Shahzad" }] }),
                    common: as_seed(1),
                    ..Default::default()
                }
                .into(),
            ])
            .collect(),
        ..Default::default()
    }
    .execute();
}

/// A document policy that lets only its owner read.
const OWNER_ONLY_POLICY: &str = r#"
name: Owner only
resources:
- name: users
  permissions:
  - expr: reader
    name: read
  - expr: reader
    name: share
  - expr: reader
    name: decrypt
  - name: finalize
  - expr: reader
    name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
"#;

/// A docID no document in the collection has.
const ABSENT_DOC: &str = "bae-fda35cb5-cd39-5d52-80b8-b324f2d7a8b0";

/// Past node access, document access filters silently: a caller holding
/// the node permissions a query needs, but no access to a document, gets no
/// rows and no error, whether it asks for every row or for that document,
/// the same answer as for a docID nothing has.
#[test]
#[mantra_macros::req_test("defra.acp.nac_core_decision.document_acp_filters")]
fn a_document_the_caller_may_not_read_is_left_out_without_an_error() {
    let grant = |relation: &str| -> ActionInstance<Actions> {
        AddNACActorRelationship {
            relation: relation.into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed(1),
            ..Default::default()
        }
        .into()
    };
    let by_id = |doc_id: Text| {
        Text::concat([
            Text::from(r#"query{ Users(docID: ""#),
            doc_id,
            Text::from(r#"") { name } }"#),
        ])
    };
    let empty = || json!({ "Users": [] });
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
                common: as_seed(1),
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: OWNER_ONLY_POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    capture: captures([("policy", "/policyID")]),
                    ..as_seed(1)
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
                common: as_seed(1),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Shahzad" })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..as_seed(1)
                },
                ..Default::default()
            }
            .into(),
            grant("get-collection"),
            grant("read-document"),
            // the owner sees it
            Request {
                request: by_id(Text::reference("doc")),
                expected_data: json!({ "Users": [{ "name": "Shahzad" }] }),
                common: as_seed(1),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query{ Users { name } }".into(),
                expected_data: empty(),
                common: as_seed(2),
                ..Default::default()
            }
            .into(),
            Request {
                request: by_id(Text::reference("doc")),
                expected_data: empty(),
                common: as_seed(2),
                ..Default::default()
            }
            .into(),
            Request {
                request: by_id(Text::from(ABSENT_DOC)),
                expected_data: empty(),
                common: as_seed(2),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
