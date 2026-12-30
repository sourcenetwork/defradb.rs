//! An embedder's peer-read validator on `db0` decides which documents `db1`
//! may receive. It is an embedder's hook in a Rust node's process, so these
//! tests run only against the in-process client.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, ConnectPeers, NewNode, PeerReadSpec, Request,
    SetPeerReadValues, SyncDocs, UpdateDoc, WaitForPeersEvents,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const SDL: &str = "type Users { name: String note: String }";
const UNGOVERNED_SDL: &str = "type Notes { title: String }";

/// A document id `db0` never held.
const MADE_UP_DOC: &str = "bae-8a1f3c2d-4e5b-4c6d-9f70-1a2b3c4d5e6f";

/// A sync for a refused document succeeds as one for a document `db0` never
/// held does, so the answer does not tell `db1` whether `db0` holds it.
const SYNC_RESULT: Option<&str> = None;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn eventually_on(node: &str, timeout_millis: u64) -> Common {
    Common {
        node: Some(node.into()),
        eventually: Some(Eventually {
            timeout_millis: Some(timeout_millis),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// `db0` with the validator, `db1` without, both networked and not subscribed.
fn nodes(ungoverned: bool) -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            network: true,
            peer_read: Some(Box::new(PeerReadSpec {
                collection: "Users".into(),
                field: "name".into(),
            })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ];
    for node in ["db0", "db1"] {
        actions.push(
            AddCollection {
                sdl: SDL.into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        if ungoverned {
            actions.push(
                AddCollection {
                    sdl: UNGOVERNED_SDL.into(),
                    common: on(node),
                    ..Default::default()
                }
                .into(),
            );
        }
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        ConnectPeers {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions
}

fn add_doc(node: &str, collection: &str, capture: &str, values: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(values),
        common: Common {
            retry: true,
            capture: captures([(capture, "/docID")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

fn set_allowed(node: &str, values: &[&str]) -> Actions {
    SetPeerReadValues {
        values: values.iter().map(|value| (*value).to_owned()).collect(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn sync_db1(collection: &str, doc: Text, expected_error: Option<&str>) -> Actions {
    SyncDocs {
        collection: collection.into(),
        doc_ids: vec![doc],
        concurrency: 1,
        expected_error: expected_error.map(str::to_owned),
        common: on("db1"),
        ..Default::default()
    }
    .into()
}

fn users_on_db1(expected: Value) -> Actions {
    Request {
        request: "query { Users(order: {name: ASC}) { name note } }".into(),
        expected_data: json!({ "Users": expected }),
        common: eventually_on("db1", 60_000),
        ..Default::default()
    }
    .into()
}

/// Two documents of `db0` share a `note` value and one is refused: only the
/// allowed one arrives on `db1`.
#[test]
#[mantra_macros::req_test(
    "defra.peer_read_validator.doc_sync",
    "defra.peer_read_validator.car",
    "defra.peer_read_validator.shared_block"
)]
fn a_refused_document_answers_as_one_the_node_never_held() {
    let mut actions = nodes(false);
    actions.push(add_doc(
        "db0",
        "Users",
        "allowed",
        json!({ "name": "allowed", "note": "v0" }),
    ));
    actions.push(add_doc(
        "db0",
        "Users",
        "refused",
        json!({ "name": "refused", "note": "v0" }),
    ));
    actions.push(add_doc(
        "db0",
        "Users",
        "sentinel",
        json!({ "name": "sentinel", "note": "s0" }),
    ));
    actions.push(set_allowed("db0", &["allowed", "sentinel"]));
    actions.push(sync_db1("Users", Text::reference("allowed"), None));
    actions.push(users_on_db1(json!([{ "name": "allowed", "note": "v0" }])));
    actions.push(sync_db1("Users", Text::reference("refused"), SYNC_RESULT));
    // A later allowed document proves the refused one did not arrive late.
    actions.push(sync_db1("Users", Text::reference("sentinel"), None));
    actions.push(users_on_db1(json!([
        { "name": "allowed", "note": "v0" },
        { "name": "sentinel", "note": "s0" }
    ])));
    actions.push(sync_db1("Users", MADE_UP_DOC.into(), SYNC_RESULT));
    actions.push(
        Request {
            request: "query { Users(order: {name: ASC}) { name note } }".into(),
            expected_data: json!({ "Users": [
                { "name": "allowed", "note": "v0" },
                { "name": "sentinel", "note": "s0" }
            ] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    );
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// Taking the value away keeps the next update from arriving on `db1`.
#[test]
#[mantra_macros::req_test("defra.peer_read_validator.doc_sync")]
fn a_value_taken_away_keeps_the_update_from_arriving() {
    let mut actions = nodes(false);
    actions.push(add_doc(
        "db0",
        "Users",
        "allowed",
        json!({ "name": "allowed", "note": "v0" }),
    ));
    actions.push(add_doc(
        "db0",
        "Users",
        "sentinel",
        json!({ "name": "sentinel", "note": "s0" }),
    ));
    actions.push(set_allowed("db0", &["allowed"]));
    actions.push(sync_db1("Users", Text::reference("allowed"), None));
    actions.push(users_on_db1(json!([{ "name": "allowed", "note": "v0" }])));
    // Access is taken from the first document and kept for the second.
    actions.push(set_allowed("db0", &["sentinel"]));
    actions.push(
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("allowed"),
            doc_map: json!({ "note": "v1" }),
            expected_data: json!({}),
            common: Common {
                retry: true,
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(sync_db1("Users", Text::reference("allowed"), SYNC_RESULT));
    actions.push(sync_db1("Users", Text::reference("sentinel"), None));
    actions.push(users_on_db1(json!([
        { "name": "allowed", "note": "v0" },
        { "name": "sentinel", "note": "s0" }
    ])));
    actions.push(
        Request {
            request: "query { Users(order: {name: ASC}) { name note } }".into(),
            expected_data: json!({ "Users": [
                { "name": "allowed", "note": "v0" },
                { "name": "sentinel", "note": "s0" }
            ] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    );
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// A collection the validator does not govern syncs as before.
#[test]
#[mantra_macros::req_test("defra.peer_read_validator.ungoverned")]
fn an_ungoverned_collection_syncs_as_before() {
    let mut actions = nodes(true);
    actions.push(add_doc(
        "db0",
        "Notes",
        "note",
        json!({ "title": "ungoverned" }),
    ));
    actions.push(set_allowed("db0", &[]));
    actions.push(sync_db1("Notes", Text::reference("note"), None));
    actions.push(
        Request {
            request: "query { Notes(order: {title: ASC}) { title } }".into(),
            expected_data: json!({ "Notes": [{ "title": "ungoverned" }] }),
            common: eventually_on("db1", 60_000),
            ..Default::default()
        }
        .into(),
    );
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}
