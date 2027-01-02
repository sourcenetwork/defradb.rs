//! A node joins a branchable collection another node's identity owns on the
//! document ACP provider they share, without registering it: the owner stays
//! the owner, and the joiner reads and updates only the documents shared with
//! it.
//!
//! The owner writes its documents through the joiner's node: documents do not
//! replicate between two nodes of a remote-DAC scenario yet (#3553).

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, GetCollections, NewNode,
    Request, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;

const OWNER: u64 = 2;
const JOINER: u64 = 3;
const STRANGER: u64 = 4;
const OWNER_NODE: &str = "db0";
const JOINER_NODE: &str = "db1";
const DENIED: &str = "document not found or not authorized to access";
const NOT_VERIFIED: &str = "cannot join collection Ledger: no live collection object owned by";

const POLICY: &str = r#"
name: ledger
resources:
- name: ledger
  permissions:
  - name: delete
  - expr: reader + updater
    name: read
  - expr: updater
    name: update
  relations:
  - manages:
    - reader
    - updater
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
  - name: updater
    types:
    - actor
"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn acting(node: &str, seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..on(node)
    }
}

/// A read polled until it holds: a node reads a grant a moment after the
/// provider certified it.
fn soon(node: &str, seed: u64) -> Common {
    Common {
        eventually: Some(Eventually::default()),
        ..acting(node, seed)
    }
}

fn node(name: &str, seed: u64) -> ActionInstance<Actions> {
    NewNode {
        node_identity_seed: Some(seed),
        with_identity: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn ledger() -> Text {
    Text::concat([
        Text::from("type Ledger @branchable @policy(id: \""),
        Text::reference("policy"),
        Text::from("\", resource: \"ledger\") { entry: String }"),
    ])
}

/// `caller` adding the ledger on its node in the default mode.
fn add(common: Common) -> AddCollection {
    AddCollection {
        sdl: ledger(),
        common,
        ..Default::default()
    }
}

/// The joiner joining the ledger on its node, naming `owner`.
fn join(owner: u64, if_missing: bool) -> AddCollection {
    AddCollection {
        join_owner_seed: Some(owner),
        if_missing,
        ..add(acting(JOINER_NODE, JOINER))
    }
}

fn refused(action: AddCollection, text: &str) -> ActionInstance<Actions> {
    AddCollection {
        expected_error: Some(text.into()),
        ..action
    }
    .into()
}

/// The ledger on the joiner's node: the owner's collection, or none.
fn joined(expected: Value) -> ActionInstance<Actions> {
    GetCollections {
        collection_name: Some("Ledger".into()),
        expected_data: json!({ "collections": expected }),
        common: on(JOINER_NODE),
        ..Default::default()
    }
    .into()
}

fn grant(relation: &str) -> ActionInstance<Actions> {
    AddDACActorRelationship {
        collection: "Ledger".into(),
        doc_id: Text::reference("doc"),
        relation: relation.into(),
        target_identity_seed: Some(JOINER),
        expected_data: json!({ "existedAlready": false }),
        common: acting(JOINER_NODE, OWNER),
        ..Default::default()
    }
    .into()
}

/// The ledger's rows as `common`'s identity reads them.
fn rows(common: Common, expected: Value) -> ActionInstance<Actions> {
    Request {
        request: "query { Ledger { entry } }".into(),
        expected_data: json!({ "Ledger": expected }),
        common,
        ..Default::default()
    }
    .into()
}

/// The document's history as `common`'s identity reads it.
fn history(common: Common, expected: Value) -> ActionInstance<Actions> {
    Request {
        request: Text::concat([
            Text::from("query { _commits(docID: \""),
            Text::reference("doc"),
            Text::from("\") { cid } }"),
        ]),
        expected_data: json!({ "_commits": expected }),
        common,
        ..Default::default()
    }
    .into()
}

fn update(entry: &str, common: Common) -> UpdateDoc {
    UpdateDoc {
        collection: "Ledger".into(),
        doc_id: Text::reference("doc"),
        doc_map: json!({ "entry": entry }),
        common,
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_joiner_adds_the_owners_collection_and_reads_and_updates_only_what_is_shared() {
    let actions = vec![
        NewNode {
            is_document_acp_test: true,
            common: on("service"),
            ..Default::default()
        }
        .into(),
        node(OWNER_NODE, 0),
        node(JOINER_NODE, 1),
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..acting(OWNER_NODE, OWNER)
            },
            ..Default::default()
        }
        .into(),
        add(acting(OWNER_NODE, OWNER)).into(),
        GetCollections {
            collection_name: Some("Ledger".into()),
            common: Common {
                capture: captures([("ledger", "/collections/0/CollectionID")]),
                ..on(OWNER_NODE)
            },
            ..Default::default()
        }
        .into(),
        // The default mode never adopts another owner's collection object.
        refused(
            add(acting(JOINER_NODE, JOINER)),
            "is already registered to a different owner",
        ),
        // A join names the owner: under anybody else it fails and adds nothing.
        refused(join(JOINER, false), NOT_VERIFIED),
        joined(json!([])),
        // Under the owner it adds the owner's collection.
        join(OWNER, false).into(),
        joined(json!([m::object(
            json!({ "CollectionID": m::r("ledger") })
        )])),
        // A kept collection is verified against the owner too, and the join
        // made the joiner the owner of nothing.
        join(OWNER, true).into(),
        refused(join(JOINER, true), NOT_VERIFIED),
        // The owner's document is on the joiner's node and shared with nobody.
        AddDoc {
            collection: "Ledger".into(),
            doc_map: Some(json!({ "entry": "opened" })),
            common: Common {
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..acting(JOINER_NODE, OWNER)
            },
            ..Default::default()
        }
        .into(),
        rows(soon(JOINER_NODE, OWNER), json!([{ "entry": "opened" }])),
        rows(acting(JOINER_NODE, JOINER), json!([])),
        history(acting(JOINER_NODE, JOINER), json!([])),
        // The owner still decides: its reader grant shows the joiner the
        // document and its history, and lets it change nothing: the refused
        // update leaves the stored entry as it was.
        grant("reader"),
        rows(soon(JOINER_NODE, JOINER), json!([{ "entry": "opened" }])),
        history(soon(JOINER_NODE, JOINER), m::nonempty()),
        UpdateDoc {
            expected_error: Some(DENIED.into()),
            ..update("forged", acting(JOINER_NODE, JOINER))
        }
        .into(),
        rows(acting(JOINER_NODE, OWNER), json!([{ "entry": "opened" }])),
        // An updater grant lets the joiner write the shared document.
        grant("updater"),
        update("amended", acting(JOINER_NODE, JOINER)).into(),
        rows(acting(JOINER_NODE, JOINER), json!([{ "entry": "amended" }])),
        rows(acting(JOINER_NODE, OWNER), json!([{ "entry": "amended" }])),
        // Nobody else gained anything on the joiner's node: a stranger reads
        // nothing, and its refused update leaves the stored entry as it was.
        rows(acting(JOINER_NODE, STRANGER), json!([])),
        history(acting(JOINER_NODE, STRANGER), json!([])),
        UpdateDoc {
            expected_error: Some(DENIED.into()),
            ..update("forged", acting(JOINER_NODE, STRANGER))
        }
        .into(),
        rows(acting(JOINER_NODE, OWNER), json!([{ "entry": "amended" }])),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}
