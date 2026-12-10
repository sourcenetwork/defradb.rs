//! Embedder application topics over pinc (`defra.node.p2p_application_topics`).
//! They are a Rust embedder API with no HTTP, CLI or Go surface, so these run
//! under the in-process client; every other client stops at the first topic
//! action with `unsupported op`.

use integration_test::actions::{
    Actions, Close, ConnectPeers, DenyStreamPeer, NewNode, PublishP2pTopic, ReceiveP2pTopic,
    SubscribeP2pTopic,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

const TOPIC: &str = "station/up";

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

fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// db0, db1 and db2 on pinc, db0 connected to both others.
fn three_nodes() -> Vec<Actions> {
    vec![node("db0"), node("db1"), node("db2")]
}

fn connected() -> Vec<Actions> {
    vec![connect("db0", "db1"), connect("db0", "db2")]
}

fn subscribe(name: &str, publishers: &[&str]) -> SubscribeP2pTopic {
    SubscribeP2pTopic {
        topic: TOPIC.into(),
        name: Some(name.into()),
        publishers: publishers.iter().map(|p| (*p).to_owned()).collect(),
        common: on("db0"),
        ..Default::default()
    }
}

fn open(name: &str) -> Actions {
    SubscribeP2pTopic {
        any_admitted_peer: true,
        ..subscribe(name, &[])
    }
    .into()
}

fn publish(from: &str, payload: &str) -> Actions {
    PublishP2pTopic {
        topic: TOPIC.into(),
        payload: payload.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// Read `name` on db0 until `count` messages arrived (or for `wait_millis`
/// with `count` 0), naming publishers by node.
fn receive(name: &str, count: usize, wait_millis: Option<u64>, expected: Value) -> Actions {
    ReceiveP2pTopic {
        name: name.into(),
        count,
        wait_millis,
        nodes: vec!["db1".into(), "db2".into()],
        expected_data: expected,
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

fn message(publisher: &str, payload: &str) -> Value {
    json!({ "topic": TOPIC, "publisher": publisher, "payload": payload })
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node.p2p_application_topics")]
fn a_listed_publisher_reaches_the_subscriber_with_its_identity() {
    let mut actions = three_nodes();
    actions.push(subscribe("listed", &["db1"]).into());
    actions.extend(connected());
    actions.extend([
        publish("db1", "here"),
        receive(
            "listed",
            1,
            Some(30_000),
            json!({
                "messages": [message("db1", "here")],
                "droppedFull": 0,
                "refusedPublishers": 0,
            }),
        ),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A message from a peer a subscription's allow-list does not name never
/// reaches it and is counted; an empty list admits no peer, and only a
/// subscription that chose any admitted peer takes both.
#[test]
#[mantra_macros::req_test("defra.node.p2p_application_topics")]
fn a_peer_off_the_allow_list_is_refused_and_counted() {
    let mut actions = three_nodes();
    actions.extend([
        subscribe("listed", &["db1"]).into(),
        subscribe("closed", &[]).into(),
        open("open"),
    ]);
    actions.extend(connected());
    actions.extend([
        publish("db2", "no"),
        publish("db1", "yes"),
        receive(
            "open",
            2,
            Some(30_000),
            json!({
                "messages": m::length(2),
                "droppedFull": 0,
                "refusedPublishers": 0,
            }),
        ),
        receive(
            "listed",
            0,
            Some(1_000),
            json!({
                "messages": [message("db1", "yes")],
                "droppedFull": 0,
                "refusedPublishers": 1,
            }),
        ),
        receive(
            "closed",
            0,
            Some(1_000),
            json!({
                "messages": [],
                "droppedFull": 0,
                "refusedPublishers": 2,
            }),
        ),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A subscription nobody reads keeps 64 messages and counts each one after.
/// pinc does not promise to carry every message of a burst, so 100 are sent
/// and the read waits, reading nothing, until the subscription has dropped
/// at least one for being full and the drop count has settled.
#[test]
#[mantra_macros::req_test("defra.node.p2p_application_topics")]
fn a_full_subscription_keeps_64_messages_and_counts_the_rest() {
    let mut actions = three_nodes();
    actions.push(open("open"));
    actions.extend(connected());
    actions.extend((0..100).map(|n| publish("db1", &n.to_string())));
    actions.push(
        ReceiveP2pTopic {
            name: "open".into(),
            until_dropped_full: Some(1),
            wait_millis: Some(30_000),
            expected_data: json!({
                "messages": m::length(64),
                "droppedFull": m::at_least(1),
                "refusedPublishers": 0,
            }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.node.p2p_application_topics")]
fn names_and_payloads_over_the_limits_are_refused_and_not_sent() {
    let mut actions = three_nodes();
    actions.extend([
        open("open"),
        SubscribeP2pTopic {
            topic: "station//up".into(),
            any_admitted_peer: true,
            expected_error: Some(
                "invalid request: application topic name must be non-empty and must not start, end, or repeat '/'"
                    .into(),
            ),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        SubscribeP2pTopic {
            topic: "a".repeat(245),
            any_admitted_peer: true,
            expected_error: Some(
                "invalid request: application topic name is 245 bytes, over the 244 byte limit"
                    .into(),
            ),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(connected());
    actions.extend([
        PublishP2pTopic {
            topic: TOPIC.into(),
            size: Some(65_537),
            expected_error: Some(
                "invalid request: application topic payload is 65537 bytes, over the 65536 byte limit"
                    .into(),
            ),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        receive(
            "open",
            0,
            Some(2_000),
            json!({ "messages": [], "droppedFull": 0, "refusedPublishers": 0 }),
        ),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// Once db0 revokes db1, db1's later messages never reach db0's subscriber:
/// pinc refuses a revoked origin's message.
#[test]
#[mantra_macros::req_test("defra.node.p2p_application_topics")]
fn a_revoked_publishers_later_messages_are_not_delivered() {
    let mut actions = three_nodes();
    actions.push(open("open"));
    actions.extend(connected());
    actions.extend([
        publish("db1", "before"),
        receive(
            "open",
            1,
            Some(30_000),
            json!({
                "messages": [message("db1", "before")],
                "droppedFull": 0,
                "refusedPublishers": 0,
            }),
        ),
        DenyStreamPeer {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        PublishP2pTopic {
            topic: TOPIC.into(),
            payload: "after".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        receive(
            "open",
            0,
            Some(3_000),
            json!({ "messages": [], "droppedFull": 0, "refusedPublishers": 0 }),
        ),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A subscription the embedder still holds ends when its node shuts down:
/// the read returns at once, well before its 30 s wait.
#[test]
#[mantra_macros::req_test("defra.node.p2p_application_topics")]
fn a_held_subscription_ends_when_its_node_shuts_down() {
    let mut actions = three_nodes();
    actions.push(open("open"));
    actions.extend(connected());
    actions.extend([
        Close {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        receive(
            "open",
            1,
            Some(30_000),
            json!({
                "messages": [],
                "droppedFull": 0,
                "refusedPublishers": 0,
                "ended": true,
            }),
        ),
    ]);
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.node.p2p_application_topics")]
fn a_node_without_pinc_refuses_application_topics() {
    run(
        integration_test::scenario_id!(),
        vec![
            NewNode {
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            SubscribeP2pTopic {
                topic: TOPIC.into(),
                any_admitted_peer: true,
                expected_error: Some("application topics require the pinc transport".into()),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        ],
    );
}
