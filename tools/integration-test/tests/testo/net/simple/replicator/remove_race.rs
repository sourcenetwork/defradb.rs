//! Concurrent replicator changes for one peer, with one change held between
//! its durable write and live apply while the other runs. The live replicator
//! and the record restored after a restart both reflect the committed order.

use integration_test::actions::{
    AbandonReplicatorRemoval, Actions, AddCollection, AddCollectionSubscription, AddReplicator,
    Close, DeleteReplicator, DenyStreamPeer, GetCollections, HeldChange, HoldReplicatorChange,
    ListP2PCollections, ListReplicators, NewNode, Parallel, PeerInfo, Start,
    WhileReplicatorChangeHeld,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn add(collections: &[&str]) -> Actions {
    AddReplicator {
        target: "db1".into(),
        collections: collections.iter().map(|name| (*name).into()).collect(),
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

fn remove(collection: Text) -> Actions {
    DeleteReplicator {
        target: "db1".into(),
        collections: vec![collection],
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

fn listed(expected: Value) -> Actions {
    ListReplicators {
        full: true,
        expected_data: expected,
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

/// `held` waits at db0's gate after its durable write while `meanwhile` runs
/// to the end; the live list and the list after a restart must both equal
/// `expected`.
fn race(
    id: &'static str,
    before: Vec<Actions>,
    change: HeldChange,
    held: Actions,
    meanwhile: Vec<Actions>,
    expected: Value,
    subscriptions: Option<Value>,
) -> TestCase {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            network: true,
            database_dir: Some("".into()),
            replicator_gate: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // db1 never arms its gate; having one keeps it a Rust node next to db0
        // under go-http, as pinc nodes reach only each other.
        NewNode {
            network: true,
            replicator_gate: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String } type Posts { title: String } type Notes { text: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        capture_collection("Users", "users"),
        capture_collection("Notes", "notes"),
        PeerInfo {
            id_only: true,
            common: Common {
                capture: captures([("peer", "/peerID")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(before);
    actions.extend([
        HoldReplicatorChange {
            change,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Parallel {
            actions: vec![
                held,
                WhileReplicatorChangeHeld {
                    actions: meanwhile,
                    common: on("db0"),
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }
        .into(),
        listed(expected.clone()),
    ]);
    actions.extend(subscriptions.clone().map(listed_subscriptions));
    actions.extend([
        Close {
            keep_data: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: false,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        listed(expected),
    ]);
    actions.extend(subscriptions.map(listed_subscriptions));
    let mut case = TestCase::from_actions(actions);
    case.id = id;
    case.without_db = true;
    case
}

/// The removal is on disk first; the add commits and applies while the removal
/// waits, so the removal's older live apply must not drop the peer.
#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.add_after_removal")]
fn an_add_committed_after_a_removal_stays_live_and_stored() {
    race(
        integration_test::scenario_id!(),
        vec![add(&["Users"])],
        HeldChange::Remove,
        remove("Users".into()),
        vec![add(&["Users"])],
        json!([m::object(json!({
            "ID": m::r("peer"),
            "CollectionIDs": [m::r("users")],
            "Status": 0,
        }))]),
        None,
    )
    .execute();
}

/// The add is on disk first; the removal commits and applies while the add
/// waits, so the add's older live apply must not bring the peer back.
#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.removal_after_add")]
fn a_removal_committed_after_an_add_leaves_no_replicator() {
    race(
        integration_test::scenario_id!(),
        Vec::new(),
        HeldChange::Add,
        add(&["Users"]),
        vec![
            capture_collection("Users", "held_users"),
            remove(Text::reference("held_users")),
        ],
        json!([]),
        None,
    )
    .execute();
}

fn capture_collection(name: &str, capture: &str) -> Actions {
    GetCollections {
        collection_name: Some(name.into()),
        filtered: true,
        common: Common {
            capture: captures([(capture, "/collections/0/CollectionID")]),
            ..on("db0")
        },
        ..Default::default()
    }
    .into()
}

fn listed_subscriptions(expected: Value) -> Actions {
    ListP2PCollections {
        expected_data: expected,
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.removal_after_add")]
fn a_partial_removal_preserves_the_other_collections_of_a_pending_add() {
    race(
        integration_test::scenario_id!(),
        Vec::new(),
        HeldChange::Add,
        add(&["Users", "Notes"]),
        vec![remove("Users".into())],
        json!([m::object(json!({
            "ID": m::r("peer"),
            "CollectionIDs": [m::r("notes")],
            "Status": 0,
        }))]),
        None,
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.stale_cleanup")]
fn a_stale_partial_removal_still_cleans_up_its_orphaned_subscription() {
    race(
        integration_test::scenario_id!(),
        vec![
            add(&["Users", "Posts", "Notes"]),
            AddCollectionSubscription {
                collections: vec!["Users".into(), "Posts".into(), "Notes".into()],
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        ],
        HeldChange::Remove,
        remove("Users".into()),
        vec![remove("Posts".into())],
        json!([m::object(json!({
            "ID": m::r("peer"),
            "CollectionIDs": [m::r("notes")],
            "Status": 0,
        }))]),
        Some(json!({"collections": ["Notes"]})),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.deny")]
fn a_deny_during_a_partial_removal_leaves_no_replicator() {
    let mut case = race(
        integration_test::scenario_id!(),
        vec![add(&["Users", "Notes"])],
        HeldChange::Remove,
        remove("Users".into()),
        vec![DenyStreamPeer {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into()],
        json!([]),
        None,
    );
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.stale_cleanup")]
fn a_stale_full_removal_still_cleans_up_its_orphaned_subscriptions() {
    race(
        integration_test::scenario_id!(),
        vec![
            add(&["Users", "Posts", "Notes"]),
            AddCollectionSubscription {
                collections: vec!["Users".into(), "Posts".into(), "Notes".into()],
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        ],
        HeldChange::Remove,
        DeleteReplicator {
            target: "db1".into(),
            collections: Vec::new(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        vec![remove("Posts".into())],
        json!([]),
        Some(json!({"collections": []})),
    )
    .execute();
}

/// An add that replaces the peer's collections waits between its durable write
/// and its live apply while a full removal commits. The removal deletes the
/// add's row, which names only the new collection, and displaces the live
/// record, which names the old one; the old collection's subscription is
/// cleaned up too, and the delayed add stays out.
#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.stale_cleanup")]
fn a_full_removal_cleans_up_the_live_collections_a_pending_add_replaced() {
    race(
        integration_test::scenario_id!(),
        vec![
            add(&["Users"]),
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        ],
        HeldChange::Add,
        add(&["Notes"]),
        vec![DeleteReplicator {
            target: "db1".into(),
            collections: Vec::new(),
            common: on("db0"),
            ..Default::default()
        }
        .into()],
        json!([]),
        Some(json!({"collections": []})),
    )
    .execute();
}

/// The caller stops waiting for a removal once its durable write committed;
/// the removal still reaches the live registry, which then matches the record
/// restored after a restart.
#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.abandoned_caller")]
fn a_removal_whose_caller_stops_waiting_still_applies_live() {
    let removal = DeleteReplicator {
        target: "db1".into(),
        collections: vec!["Users".into()],
        common: on("db0"),
        ..Default::default()
    };
    let expected = json!([m::object(json!({
        "ID": m::r("peer"),
        "CollectionIDs": [m::r("notes")],
        "Status": 0,
    }))]);
    let mut case = TestCase::from_actions(vec![
        NewNode {
            network: true,
            database_dir: Some("".into()),
            replicator_gate: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            replicator_gate: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String } type Notes { text: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        capture_collection("Notes", "notes"),
        PeerInfo {
            id_only: true,
            common: Common {
                capture: captures([("peer", "/peerID")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        add(&["Users", "Notes"]),
        AbandonReplicatorRemoval {
            removal,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        listed(expected.clone()),
        Close {
            keep_data: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: false,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        listed(expected),
    ]);
    case.id = integration_test::scenario_id!();
    case.without_db = true;
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.chunk_pairing")]
fn removing_a_parent_removes_its_chunk_collections() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            network: true,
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
        AddCollection {
            sdl: "type Users { body: String @chunk(maxChars: 64) } type Notes { text: String }"
                .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        capture_collection("Users", "users"),
        capture_collection("Users__body_chunk", "chunks"),
        capture_collection("Notes", "notes"),
        PeerInfo {
            id_only: true,
            common: Common {
                capture: captures([("peer", "/peerID")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        add(&["Users", "Notes"]),
        listed(json!([m::object(json!({
            "ID": m::r("peer"),
            "CollectionIDs": [m::r("users"), m::r("notes"), m::r("chunks")],
            "Status": 0,
        }))])),
        remove("Users".into()),
        listed(json!([m::object(json!({
            "ID": m::r("peer"),
            "CollectionIDs": [m::r("notes")],
            "Status": 0,
        }))])),
    ]);
    case.id = integration_test::scenario_id!();
    case.without_db = true;
    case.execute();
}
