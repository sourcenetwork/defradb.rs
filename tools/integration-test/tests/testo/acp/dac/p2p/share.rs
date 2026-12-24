//! `share`: who a document's blocks are sent to. Each node acts as its own
//! node identity; the owner publishes the same policy and collection on
//! every node. A replicator is sent a note only while its identity holds
//! `share` on it in the sender's log; a relay that holds `share` and not
//! `read` stores and forwards a note it cannot query.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    ConnectPeers, DeleteDACActorRelationship, GetRelationshipOperations, NewNode,
    ObserveDocumentBlocks, PushDocuments, Request, SyncCounters, UpdateDoc, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::identity::{node_did, NODE_IDENTITY_BASE};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

/// A policy whose `share` and `decrypt` have `read`'s expression.
const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: writer
    types:
    - actor
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: writer + reader
  - name: share
    expr: writer + reader
  - name: decrypt
    expr: writer + reader
  - name: finalize
  - name: update
    expr: writer
  - name: delete
"#;

/// The same notes, sent to readers and to relays.
const RELAYED: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: writer
    types:
    - actor
  - name: reader
    types:
    - actor
  - name: relay
    types:
    - actor
  permissions:
  - name: read
    expr: writer + reader
  - name: decrypt
    expr: writer + reader
  - name: finalize
  - name: update
    expr: writer
  - name: share
    expr: reader + relay
  - name: delete
"#;

const OWNER: &str = "owner";

/// Each node's identity seed.
fn seed(node: &str) -> u64 {
    match node {
        OWNER => 30,
        "relay" => 31,
        "reader" => 32,
        _ => 33,
    }
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// `node` acting as its own node identity.
fn as_node(node: &str) -> Common {
    Common {
        identity_seed: Some(NODE_IDENTITY_BASE + seed(node)),
        ..on(node)
    }
}

/// The owner's identity acting on `node`.
fn as_owner_on(node: &str) -> Common {
    Common {
        identity_seed: Some(NODE_IDENTITY_BASE + seed(OWNER)),
        ..on(node)
    }
}

fn eventually(common: Common) -> Common {
    Common {
        eventually: Some(Eventually {
            timeout_millis: Some(90_000),
            interval_millis: Some(100),
        }),
        ..common
    }
}

/// `common`, waited on for 5 s.
fn promptly(common: Common) -> Common {
    Common {
        eventually: Some(Eventually {
            timeout_millis: Some(5_000),
            interval_millis: Some(100),
        }),
        ..common
    }
}

fn start(node: &str) -> Actions {
    NewNode {
        node_identity_seed: Some(seed(node)),
        network: true,
        with_identity: true,
        enable_signing: true,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// The owner publishes `policy` and defines `Notes` on `node`: the same
/// records, and so the same policy and collection, on every node.
fn notes_on(node: &str, policy: &str) -> Vec<Actions> {
    let captured = format!("policy_{node}");
    vec![
        AddDACPolicy {
            policy: policy.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([(captured.as_str(), "/policyID")]),
                ..as_owner_on(node)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Notes @policy(id: ""#),
                Text::reference(&captured),
                Text::from(r#"", resource: "note") { text: String }"#),
            ]),
            common: as_owner_on(node),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(node),
            ..Default::default()
        }
        .into(),
    ]
}

/// The nodes, each with the owner's policy and collection.
fn nodes(names: &[&str], policy: &str) -> Vec<Actions> {
    let mut actions: Vec<Actions> = names.iter().map(|name| start(name)).collect();
    for name in names {
        actions.extend(notes_on(name, policy));
    }
    actions
}

/// The owner adds a note on its node, captured as `name`.
fn add_note(name: &str, text: &str) -> Actions {
    AddDoc {
        collection: "Notes".into(),
        doc_map: Some(json!({ "text": text })),
        common: Common {
            capture: captures([(name, "/docID")]),
            retry: true,
            ..as_node(OWNER)
        },
        ..Default::default()
    }
    .into()
}

fn write(note: &str, text: &str) -> Actions {
    UpdateDoc {
        collection: "Notes".into(),
        doc_id: Text::reference(note),
        doc_map: json!({ "text": text }),
        common: Common {
            retry: true,
            ..as_node(OWNER)
        },
        ..Default::default()
    }
    .into()
}

/// The owner grants `relation` on `note` to `node`'s identity.
fn grant(note: &str, relation: &str, node: &str) -> Actions {
    AddDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference(note),
        relation: relation.into(),
        target_identity_node: Some(node.into()),
        expected_data: json!({ "existedAlready": false }),
        common: as_node(OWNER),
        ..Default::default()
    }
    .into()
}

fn revoke(note: &str, relation: &str, node: &str) -> Actions {
    DeleteDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference(note),
        relation: relation.into(),
        target_identity_seed: Some(NODE_IDENTITY_BASE + seed(node)),
        expected_data: json!({ "recordFound": true }),
        common: as_node(OWNER),
        ..Default::default()
    }
    .into()
}

fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn replicate(from: &str, to: &str) -> Actions {
    AddReplicator {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// `common` reads exactly `texts` among the notes, waiting until it does.
fn reads(common: Common, texts: &[&str]) -> Actions {
    let notes: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
    Request {
        request: "query { Notes(order: {text: ASC}) { text } }".into(),
        expected_data: json!({ "Notes": notes }),
        common: eventually(common),
        ..Default::default()
    }
    .into()
}

/// `node` holds `count` operations of the policy, waiting until it does.
fn holds_operations(node: &str, count: u64) -> Actions {
    GetRelationshipOperations {
        policy_id: Text::reference(&format!("policy_{node}")),
        expected_data: json!({ "operations": m::length(count) }),
        common: eventually(as_owner_on(node)),
        ..Default::default()
    }
    .into()
}

/// The DIDs of `nodes`' identities, in order.
fn dids(nodes: &[&str]) -> Value {
    let mut dids: Vec<String> = nodes.iter().map(|node| node_did(seed(node))).collect();
    dids.sort();
    json!(dids)
}

/// Who holds `read`, `share` and `decrypt` on `note` on `node`.
fn holders(node: &str, note: &str, read: &[&str], share: &[&str], decrypt: &[&str]) -> Actions {
    ObserveDocumentBlocks {
        collection: "Notes".into(),
        doc_id: Text::reference(note),
        expected_data: m::object(json!({
            "holders": { "read": dids(read), "share": dids(share), "decrypt": dids(decrypt) },
        })),
        common: eventually(on(node)),
    }
    .into()
}

/// Whether `node` shows its copy of `note` as frozen.
fn frozen(node: &str, note: &str, frozen: bool) -> Actions {
    ObserveDocumentBlocks {
        collection: "Notes".into(),
        doc_id: Text::reference(note),
        expected_data: m::object(json!({ "frozen": frozen })),
        common: eventually(on(node)),
    }
    .into()
}

/// `node` keeps no retry marker for any document, waiting until it does not.
fn no_retry_marker(node: &str) -> Actions {
    SyncCounters {
        at_most: [("push_retry_markers/document_markers".to_owned(), 0)].into(),
        common: promptly(on(node)),
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Actions>) {
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A policy whose `share` and `decrypt` have `read`'s expression gives both
/// to its readers and writers, and replicates as a policy that could leave
/// them out did: a reader's node is sent
/// the notes it reads; once its `reader` is revoked it is sent nothing
/// more of that note and stays at the text it last held, while a note it
/// still reads keeps arriving.
#[test]
#[mantra_macros::req_test("defra.acp.policy_language.share_decrypt")]
#[mantra_macros::req_test("defra.wasm.acp.inspect")]
#[mantra_macros::req_test("defra.acp.exchange.share")]
fn share_and_decrypt_as_read_send_a_note_to_its_readers() {
    let mut actions = nodes(&[OWNER, "reader"], POLICY);
    actions.extend([
        add_note("a", "a1"),
        add_note("b", "b1"),
        grant("a", "reader", "reader"),
        grant("b", "reader", "reader"),
        holders(
            OWNER,
            "a",
            &[OWNER, "reader"],
            &[OWNER, "reader"],
            &[OWNER, "reader"],
        ),
        connect("reader", OWNER),
        replicate(OWNER, "reader"),
        reads(as_node("reader"), &["a1", "b1"]),
        revoke("a", "reader", "reader"),
        holds_operations("reader", 5),
        holders("reader", "a", &[OWNER], &[OWNER], &[OWNER]),
        write("a", "a2"),
        write("b", "b2"),
        reads(as_owner_on("reader"), &["a1", "b2"]),
        reads(as_node("reader"), &["b2"]),
    ]);
    run(actions);
}

/// A registered replicator whose identity holds no `share` is sent nothing
/// of a note, as it is written or when the replicator is added, while a
/// note shared with it arrives: the owner itself reads only that one there.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.share")]
fn a_replicator_without_share_is_sent_nothing() {
    let mut actions = nodes(&[OWNER, "other"], POLICY);
    actions.extend([
        add_note("a", "a1"),
        connect("other", OWNER),
        replicate(OWNER, "other"),
        add_note("b", "b1"),
        add_note("c", "c1"),
        grant("c", "reader", "other"),
        write("a", "a2"),
        write("c", "c2"),
        reads(as_owner_on("other"), &["c2"]),
        reads(as_node(OWNER), &["a2", "b1", "c2"]),
    ]);
    run(actions);
}

/// The owner replicates to a relay, which holds `share` and not `read`; the
/// relay replicates to a reader the owner never meets. The relay stores the
/// note and forwards each write, and answers its own identity nothing.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.relay")]
#[mantra_macros::req_test("defra.acp.exchange.share")]
fn a_relay_receives_and_forwards_a_note_it_cannot_query() {
    let mut actions = nodes(&[OWNER, "relay", "reader"], RELAYED);
    actions.extend([
        add_note("n", "first"),
        grant("n", "relay", "relay"),
        grant("n", "reader", "reader"),
        connect("relay", OWNER),
        connect("reader", "relay"),
        replicate(OWNER, "relay"),
        replicate("relay", "reader"),
        reads(as_owner_on("relay"), &["first"]),
        holders(
            "relay",
            "n",
            &[OWNER, "reader"],
            &[OWNER, "reader", "relay"],
            &[OWNER, "reader"],
        ),
        reads(as_node("reader"), &["first"]),
        write("n", "second"),
        reads(as_node("reader"), &["second"]),
        reads(as_owner_on("relay"), &["second"]),
        reads(as_node("relay"), &[]),
    ]);
    run(actions);
}

/// Under `share: reader + relay`, a node that loses `reader` and keeps
/// `relay` is still sent every write: it holds what the owner holds, and
/// answers its own identity nothing.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.relay")]
fn a_node_that_loses_read_and_keeps_share_converges() {
    let mut actions = nodes(&[OWNER, "relay"], RELAYED);
    actions.extend([
        add_note("n", "first"),
        grant("n", "reader", "relay"),
        grant("n", "relay", "relay"),
        connect("relay", OWNER),
        replicate(OWNER, "relay"),
        reads(as_node("relay"), &["first"]),
        revoke("n", "reader", "relay"),
        holds_operations("relay", 4),
        write("n", "second"),
        reads(as_owner_on("relay"), &["second"]),
        reads(as_node("relay"), &[]),
    ]);
    run(actions);
}

/// A push refused for want of `share` leaves nothing to retry: the owner
/// keeps no retry marker for a note it never shares with its replicator,
/// while the note it shares arrives.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.share")]
#[mantra_macros::req_test("defra.acp.exchange.reoffer")]
fn a_replicator_that_never_gains_share_is_left_nothing_to_retry() {
    let mut actions = nodes(&[OWNER, "other"], POLICY);
    actions.extend([
        connect("other", OWNER),
        replicate(OWNER, "other"),
        add_note("a", "a1"),
        add_note("c", "c1"),
        grant("c", "reader", "other"),
        write("a", "a2"),
        reads(as_owner_on("other"), &["c1"]),
        no_retry_marker(OWNER),
    ]);
    run(actions);
}

/// The owner sends `notes` to `target` by name.
fn push_named(target: &str, notes: &[&str], expected_error: &str) -> Actions {
    PushDocuments {
        target: target.into(),
        collection: "Notes".into(),
        doc_ids: notes.iter().map(|note| Text::reference(note)).collect(),
        expected_error: Some(expected_error.into()),
        common: eventually(on(OWNER)),
        ..Default::default()
    }
    .into()
}

/// A send that names a note the peer holds no `share` on fails and says so,
/// as the push path does; the shared note named beside it is acknowledged,
/// and the refusal leaves nothing to retry.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.selected_send")]
fn a_selected_send_names_the_note_the_peer_may_not_be_sent() {
    let mut actions = nodes(&[OWNER, "other"], POLICY);
    actions.extend([
        add_note("a", "a1"),
        add_note("c", "c1"),
        grant("c", "reader", "other"),
        connect("other", OWNER),
        push_named("other", &["a", "c"], "(1 of 2 acknowledged): Notes/"),
        push_named("other", &["a"], ": it does not hold share on it here"),
        reads(as_owner_on("other"), &["c1"]),
        no_retry_marker(OWNER),
    ]);
    run(actions);
}

/// The relay holds the note's second write before its log holds the
/// reader's grant, so it refuses to send it on, and keeps nothing to retry.
/// Once the grant reaches the relay, the relay offers the note again and the
/// reader reads the second write promptly. (The policy exchange carries the
/// note's first block to anyone, so the first write alone would reach the
/// reader without any push.)
#[test]
#[mantra_macros::req_test("defra.acp.exchange.reoffer")]
#[mantra_macros::req_test("defra.acp.exchange.relay")]
fn a_grant_that_reaches_the_sender_after_the_note_sends_it_on() {
    let mut actions = nodes(&[OWNER, "relay", "reader"], RELAYED);
    actions.extend([
        add_note("n", "first"),
        grant("n", "relay", "relay"),
        connect("relay", OWNER),
        connect("reader", "relay"),
        replicate(OWNER, "relay"),
        replicate("relay", "reader"),
        reads(as_owner_on("relay"), &["first"]),
        write("n", "second"),
        reads(as_owner_on("relay"), &["second"]),
        holds_operations("relay", 2),
        no_retry_marker("relay"),
        grant("n", "reader", "reader"),
        reads(promptly(as_node("reader")), &["second"]),
    ]);
    run(actions);
}

/// Under a policy that does not name `share`, the reader's node shows its
/// copy as frozen once its `reader` is revoked, and not before; the owner's
/// node never does.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.frozen")]
fn a_node_that_loses_share_sees_its_copy_frozen() {
    let mut actions = nodes(&[OWNER, "reader"], POLICY);
    actions.extend([
        add_note("a", "a1"),
        grant("a", "reader", "reader"),
        connect("reader", OWNER),
        replicate(OWNER, "reader"),
        reads(as_node("reader"), &["a1"]),
        frozen("reader", "a", false),
        revoke("a", "reader", "reader"),
        holds_operations("reader", 3),
        frozen("reader", "a", true),
        frozen(OWNER, "a", false),
    ]);
    run(actions);
}
