//! A peer that is no defra node costs a node little: a pull request reads no
//! more than one page of blocks (`defra.view.sync.pull.request_cost`), and a
//! pull from a peer that serves junk ends early
//! (`defra.view.sync.admission.refusal_limit`) or costs what it was sent
//! (`defra.view.sync.pull.walk_cost`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, DisconnectPeers,
    ExpectCrowdedTreeWalked, ExpectJunkItemsTaken, NewNode, OpenViewPull, ReadForeignBlock,
    ReceiveView, Request, ServeCrowdedTree, ServeJunkItems, SyncDocs,
};
use integration_test::hostile::view_peer::JunkKind;
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// How many numbers a field holds so that decoding it once for every CID of a
/// request is slow.
const SCORES: usize = 200_000;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        network: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

/// db0 serves a view of its one user's name. The user's `scores`, which
/// that view does not read, are `scores` numbers.
fn serving(scores: usize) -> Vec<Actions> {
    vec![
        node("db0"),
        AddCollection {
            sdl: "type User { name: String scores: [Int!] }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "John", "scores": vec![1_000_000; scores]})),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "User { name }".into(),
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// One request naming a large item of another view 1,023 times costs
/// the node one read of it, not 1,023.
#[test]
#[mantra_macros::req_test("defra.view.sync.pull.request_cost")]
fn a_request_naming_a_large_item_of_another_view_many_times_is_answered_at_once() {
    let mut actions = serving(SCORES);
    actions.extend([
        AddView {
            query: "User { scores }".into(),
            sdl: "type ScoreView @storage(mode: Materialized) { scores: [Int!] }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        OpenViewPull {
            view: "UserView".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ReadForeignBlock {
            view: "UserView".into(),
            other_view: "ScoreView".into(),
            within_millis: 2_000,
            common: on("db0"),
        }
        .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// db1, a view-only peer serving `John`, pulls from a peer that serves 5,000
/// junk items: it stops long before it took them all.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.refusal_limit")]
fn a_pull_from_a_peer_serving_junk_ends_early() {
    run(
        integration_test::scenario_id!(),
        pulls_junk(JunkKind::NoItem),
    );
}

/// The same for 5,000 valid items of a version whose header the peer never
/// sends: db1 does not keep them waiting for it.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.refusal_limit")]
fn a_pull_of_items_whose_header_never_comes_ends_early() {
    run(
        integration_test::scenario_id!(),
        pulls_junk(JunkKind::NoHeader),
    );
}

/// db1 pulls a tree made to keep its walk's queue as long as it gets: what db1
/// is sent at once, some 2 MiB, takes it a moment, not half a minute.
#[test]
#[mantra_macros::req_test("defra.view.sync.pull.walk_cost")]
fn a_pull_of_a_crowded_tree_costs_what_it_was_sent() {
    let mut actions = receiving();
    actions.extend([
        ServeCrowdedTree {
            view: "UserView".into(),
            common: on("db1"),
        }
        .into(),
        SyncDocs {
            collection: "UserView".into(),
            expected_error: Some("timeout while syncing doc".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ExpectCrowdedTreeWalked {
            within_millis: 5_000,
            common: on("db1"),
        }
        .into(),
        serves_john(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// db1, a view-only peer, has pulled `John` from db0, which has left.
fn receiving() -> Vec<Actions> {
    let mut actions = serving(0);
    actions.extend([
        node("db1"),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ReceiveView {
            from: "db0".into(),
            view: "UserView".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        serves_john(),
        DisconnectPeers {
            targets: vec!["db0".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// db1, a view-only peer serving `John`, has pulled from a peer that serves
/// 5,000 junk entries of `kind`, and took no more than a part of them.
fn pulls_junk(kind: JunkKind) -> Vec<Actions> {
    let mut actions = receiving();
    actions.extend([
        ServeJunkItems {
            view: "UserView".into(),
            items: 5_000,
            kind,
            common: on("db1"),
        }
        .into(),
        SyncDocs {
            collection: "UserView".into(),
            expected_error: Some("timeout while syncing doc".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ExpectJunkItemsTaken {
            at_most: 1_536,
            common: on("db1"),
        }
        .into(),
        serves_john(),
    ]);
    actions
}

/// db1's view returns `John`.
fn serves_john() -> Actions {
    Request {
        request: "query { UserView { name } }".into(),
        expected_data: json!({"UserView": [{"name": "John"}]}),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(30_000),
                ..Default::default()
            }),
            ..on("db1")
        },
        ..Default::default()
    }
    .into()
}
