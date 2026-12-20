//! A closed hub (`defradb hub --member ..`) admits only the nodes it lists
//! (`defra.cli.hub.members`): its members replicate through it, a node it
//! does not list cannot reach its members through its relay, and joins no
//! topic when it names only that hub. db0 and
//! db1 are members, db2 is not. Their peer ids come from peer key seeds, so
//! the hub lists them before they start.
//!
//! A topic join fails without a hub that admits the node confirming it. So
//! where `hub` does not list db2, db2 also names a hub of its own, `side`,
//! which lists only it and which no other node names. Where `hub` is open, db2 names it
//! alone: a pinc node subscribes at one of the hubs it names, its primary
//! (pinc's lowest-round-trip pick among the hubs that answered so far, kept
//! once picked), and `side` carries nothing db0 publishes. Naming both, db2
//! heard db0's document only when `hub` answered it before `side` did.

use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, ConnectPeers, NewNode, Request,
    StartCliHub, WaitForCliHubRefusal,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// Hub `name`, listing the nodes of peer key seeds `members`, with the relay
/// role when `relay`; its address is captured as `name`.
fn hub(name: &str, members: Vec<u64>, relay: bool) -> Actions {
    StartCliHub {
        name: name.into(),
        members,
        relay,
        common: Common {
            capture: captures([(name, "/address")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// `hub`, listing db0 and db1, and `side`, listing db2.
fn hubs(relay: bool) -> [Actions; 2] {
    [hub("hub", vec![1, 2], relay), hub("side", vec![3], false)]
}

/// What db2 names where `hub` does not list it: `hub`, and `side` to join its
/// topics.
const WITH_SIDE: &[&str] = &["hub", "side"];

/// Node `dbN`, with peer key seed N + 1, naming `hubs`.
fn node(index: u8, hubs: &[&str]) -> Actions {
    NewNode {
        network: true,
        pinc_hubs: hubs.iter().map(|hub| Text::reference(hub)).collect(),
        peer_key_seed: Some(index + 1),
        common: on(&format!("db{index}")),
        ..Default::default()
    }
    .into()
}

/// db0 and db1 naming `hub`, db2 naming `db2_hubs`.
fn nodes(db2_hubs: &[&str]) -> [Actions; 3] {
    [node(0, &["hub"]), node(1, &["hub"]), node(2, db2_hubs)]
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.members")]
fn a_closed_hub_relays_only_between_its_members() {
    let by_id = |from: &str, expected_error: Option<&str>| -> Actions {
        ConnectPeers {
            target: "db0".into(),
            by_id: true,
            expected_error: expected_error.map(Into::into),
            common: on(from),
            ..Default::default()
        }
        .into()
    };
    let mut actions: Vec<Actions> = hubs(true).into_iter().chain(nodes(WITH_SIDE)).collect();
    actions.extend([
        by_id("db1", None),
        by_id("db2", Some("failed to connect: timeout dialing")),
    ]);
    TestCase::from_actions(actions).execute();
}

/// `hubs`, then db0 and db1 naming `hub` and db2 naming `db2_hubs`. db1
/// connects to db0 and db2 to db1, so each can fetch the blocks an
/// announcement names from a node that has them, as the CLI replication
/// test's nodes do; db2 holds no session with the publisher db0, so its
/// announcement can come only through the hub. All three subscribe to
/// Users, and db0 creates a document, which db1 gets.
fn a_document_from_db0(hubs: impl IntoIterator<Item = Actions>, db2_hubs: &[&str]) -> Vec<Actions> {
    let mut actions: Vec<Actions> = hubs.into_iter().chain(nodes(db2_hubs)).collect();
    actions.extend(
        [("db1", "db0"), ("db2", "db1")].map(|(from, to)| -> Actions {
            ConnectPeers {
                target: to.into(),
                common: on(from),
                ..Default::default()
            }
            .into()
        }),
    );
    for db in ["db0", "db1", "db2"] {
        actions.push(
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on(db),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on(db),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "John" })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        has_john("db1"),
    ]);
    actions
}

/// `db` has db0's document, within 20 s.
fn has_john(db: &str) -> Actions {
    Request {
        request: "query { Users { name } }".into(),
        expected_data: json!({ "Users": [{ "name": "John" }] }),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(20_000),
                ..Default::default()
            }),
            ..on(db)
        },
        ..Default::default()
    }
    .into()
}

/// db0 and db1, members of a closed hub, replicate a document through it:
/// the hub carries a member's topic messages, not only its joins.
#[test]
#[mantra_macros::req_test("defra.cli.hub.members")]
fn members_replicate_a_document_through_a_closed_hub() {
    TestCase::from_actions(a_document_from_db0(hubs(true), WITH_SIDE)).execute();
}

/// db2, subscribed but not listed, gets none of it. The test first waits for
/// the hub's counters (`--diagnostics`) to count a refusal of db2: a refused
/// node holds no session with the hub, and the hub hands a topic message on
/// only over a session, so no announcement of the document is on its way to
/// db2 when it is queried, and its relay role carries db2 no block fetch.
#[test]
#[mantra_macros::req_test("defra.cli.hub.members")]
#[mantra_macros::req_test("defra.cli.hub.diagnostics")]
fn a_closed_hub_carries_no_document_to_a_node_it_does_not_list() {
    let mut actions = a_document_from_db0(hubs(true), WITH_SIDE);
    actions.extend([
        WaitForCliHubRefusal {
            name: "hub".into(),
            peer_key_seed: 3,
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

/// The control: through the same hub, open, db2 gets the document too.
/// db2 names only `hub` here, as it needs no `side` to join its topics.
#[test]
#[mantra_macros::req_test("defra.cli.hub.members")]
fn an_open_hub_carries_a_document_to_every_node() {
    let open = StartCliHub {
        name: "hub".into(),
        open: true,
        relay: true,
        common: Common {
            capture: captures([("hub", "/address")]),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut actions = a_document_from_db0([open.into()], &["hub"]);
    actions.push(has_john("db2"));
    TestCase::from_actions(actions).execute();
}

/// A node naming only a hub that does not list it gets no join confirmed. It
/// starts all the same, and a subscription's error names the possible causes.
#[test]
#[mantra_macros::req_test("defra.cli.hub.members")]
fn a_node_naming_only_a_hub_that_does_not_list_it_starts_but_joins_no_topic() {
    let refused = format!(
        " within 12s: the hubs may be unreachable, \
         or a closed hub may not list this node (peer id {}); if so, ask its operator to list \
         it with --member, or run the hub with --open",
        integration_test::scenario::identity::peer_id(2)
    );
    TestCase::from_actions(vec![
        hub("hub", vec![1], false),
        NewNode {
            network: true,
            pinc_hubs: vec![Text::reference("hub")],
            peer_key_seed: Some(2),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["Users".into()],
            expected_error: Some(refused),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
