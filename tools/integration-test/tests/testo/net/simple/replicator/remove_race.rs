//! An add and a removal for one peer, each held between its durable write and
//! its live apply while the other runs. The live replicator and the record
//! restored after a restart both keep the change that committed last.

use integration_test::actions::{
    Actions, AddCollection, AddReplicator, Close, DeleteReplicator, GetCollections, HeldChange,
    HoldReplicatorChange, ListReplicators, NewNode, Parallel, PeerInfo, Start,
    WhileReplicatorChangeHeld,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn add() -> Actions {
    AddReplicator {
        target: "db1".into(),
        collections: vec!["Users".into()],
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

fn remove() -> Actions {
    DeleteReplicator {
        target: "db1".into(),
        collections: vec![Text::from("Users")],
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
    before: Vec<Actions>,
    change: HeldChange,
    held: Actions,
    meanwhile: Actions,
    expected: Value,
) {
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
            sdl: "type Users { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            filtered: true,
            common: Common {
                capture: captures([("users", "/collections/0/CollectionID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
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
                    actions: vec![meanwhile],
                    common: on("db0"),
                    ..Default::default()
                }
                .into(),
            ],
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
    let mut case = TestCase::from_actions(actions);
    case.id = integration_test::scenario_id!();
    case.without_db = true;
    case.execute();
}

/// The removal is on disk first; the add commits and applies while the removal
/// waits, so the removal's older live apply must not drop the peer.
#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race")]
fn an_add_committed_after_a_removal_stays_live_and_stored() {
    race(
        vec![add()],
        HeldChange::Remove,
        remove(),
        add(),
        json!([m::object(json!({
            "ID": m::r("peer"),
            "CollectionIDs": [m::r("users")],
            "Status": 0,
        }))]),
    );
}

/// The add is on disk first; the removal commits and applies while the add
/// waits, so the add's older live apply must not bring the peer back.
#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race")]
fn a_removal_committed_after_an_add_leaves_no_replicator() {
    race(Vec::new(), HeldChange::Add, add(), remove(), json!([]));
}
