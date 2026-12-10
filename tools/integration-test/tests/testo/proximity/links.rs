//! Nodes near each other, over the test's in-memory radio: links open only
//! to admitted peers, one per pair, carry pinc as one more path, and a
//! replicator to a peer reached only over a link replicates.

use integration_test::actions::{
    Actions, ActivePeers, AddCollection, AddDoc, AddReplicator, ConnectPeers, LinkCutNextOpen,
    LinkFailNextOpen, LinkHandles, LinkInRange, LinkOutOfRange, LinkReportedAgain, LocalLinksSpec,
    NewNode, PeerInfo, PeerPath, Request, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn execute(case: TestCase) {
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..case
    }
    .execute();
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn eventually(node: &str) -> Common {
    Common {
        eventually: Some(Eventually {
            timeout_millis: Some(30_000),
            interval_millis: Some(100),
            ..Default::default()
        }),
        ..on(node)
    }
}

/// Node `name` with local links, and its peer id captured as `peer`.
fn linked_node(name: &str, peer: &str) -> [Actions; 2] {
    [
        NewNode {
            network: true,
            local_links: Some(Box::default()),
            common: on(name),
            ..Default::default()
        }
        .into(),
        PeerInfo {
            common: Common {
                capture: captures([(peer, "/addresses/0")]),
                ..on(name)
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn path(node: &str, target: &str, path: Option<&str>) -> Actions {
    PeerPath {
        target: target.into(),
        expected_data: json!({ "path": path }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn in_range(node: &str, target: &str) -> Actions {
    LinkInRange {
        target: target.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn user_collection(node: &str) -> Actions {
    AddCollection {
        sdl: "type User { name: String age: Int }".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn pair() -> Vec<Actions> {
    [linked_node("db0", "peer0"), linked_node("db1", "peer1")]
        .into_iter()
        .flatten()
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.proximity.configuration")]
fn a_node_with_local_links_and_no_transport_does_not_build() {
    execute(TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![NewNode {
            local_links: Some(Box::default()),
            expected_error: Some("local links require a P2P transport".into()),
            common: on("db0"),
            ..Default::default()
        }
        .into()],
        ..Default::default()
    });
}

#[test]
#[mantra_macros::req_test("defra.proximity.configuration")]
fn a_node_with_room_for_no_links_does_not_build() {
    for (max, error) in [
        (0, "invalid configuration: max_links must be 1 to 16, got 0"),
        (
            17,
            "invalid configuration: max_links must be 1 to 16, got 17",
        ),
    ] {
        execute(TestCase {
            id: integration_test::scenario_id!(),
            actions: vec![NewNode {
                network: true,
                local_links: Some(Box::new(LocalLinksSpec {
                    max_links: Some(max),
                    ..Default::default()
                })),
                expected_error: Some(error.into()),
                common: on("db0"),
                ..Default::default()
            }
            .into()],
            ..Default::default()
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.proximity.open")]
#[mantra_macros::req_test("defra.proximity.open.both_dial")]
#[mantra_macros::req_test("defra.proximity.path.dial_by_id")]
#[mantra_macros::req_test("defra.proximity.path.private")]
#[mantra_macros::req_test("defra.proximity.host.handles")]
fn nodes_in_range_link_and_connect_over_the_link() {
    let mut actions = pair();
    actions.extend([
        in_range("db0", "db1"),
        path("db0", "db1", Some("link")),
        path("db1", "db0", Some("link")),
        ActivePeers {
            // A peer reached over a link is listed with no address: a
            // link's address never leaves the node.
            expected_data: json!({
                "addresses": [m::all(json!([m::nonempty_string(), m::not(m::substring("@"))]))]
            }),
            common: eventually("db0"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db1".into(),
            by_id: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        path("db0", "db1", Some("link")),
    ]);
    execute(TestCase::from_actions(actions));
}

#[test]
#[mantra_macros::req_test("defra.proximity.open")]
fn a_device_that_advertises_one_node_and_proves_another_gets_no_link() {
    let mut actions = pair();
    actions.extend(linked_node("db2", "peer2"));
    actions.extend([
        // db0 sees db1's device advertise db2's peer id: the link opens,
        // proves db1, and is closed unadmitted.
        LinkInRange {
            target: "db1".into(),
            one_way: true,
            advertised_as: Some("db2".into()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        path("db0", "db1", None),
        path("db0", "db2", None),
        // The radio works and db2 is not held against the liar: in range
        // itself, it links.
        in_range("db0", "db2"),
        path("db0", "db2", Some("link")),
    ]);
    execute(TestCase::from_actions(actions));
}

#[test]
#[mantra_macros::req_test("defra.proximity.host.handles")]
fn a_link_reported_under_a_handle_already_open_is_refused_and_the_open_link_goes_on() {
    let mut actions = pair();
    actions.extend([
        in_range("db0", "db1"),
        path("db0", "db1", Some("link")),
        LinkHandles {
            target: "db1".into(),
            expected_data: json!({ "links": [m::same("link")] }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        LinkReportedAgain {
            target: "db1".into(),
            expected_data: json!({ "taken": false }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db1".into(),
            by_id: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        path("db0", "db1", Some("link")),
        // The same link, not a new one the radio opened after the first
        // closed: the devices stay in range, so a closed link would be
        // replaced.
        LinkHandles {
            target: "db1".into(),
            expected_data: json!({ "links": [m::same("link")] }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.proximity.host.handles")]
fn a_link_closed_before_the_node_takes_it_is_asked_for_again() {
    let mut actions = pair();
    actions.extend([
        // db0's first link closes as it is reported; only db0 sees db1, so
        // no link db1 opens can stand in for the one db0 must ask for again.
        LinkCutNextOpen {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        LinkInRange {
            target: "db1".into(),
            one_way: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        path("db0", "db1", Some("link")),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.proximity.host.reports")]
fn a_failed_open_is_asked_for_again() {
    let mut actions = pair();
    actions.extend([
        // db0's radio cannot reach db1 the first time: the failed open
        // releases its place, and db0 asks again while db1 is in range. Only
        // db0 sees db1, so no link db1 opens stands in for it.
        LinkFailNextOpen {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        LinkInRange {
            target: "db1".into(),
            one_way: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        path("db0", "db1", Some("link")),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.proximity.host.reports")]
fn a_device_shut_for_a_lie_links_once_lost_and_seen_again_at_once() {
    let mut actions = pair();
    actions.extend(linked_node("db2", "peer2"));
    actions.extend([
        // db0 shuts db1's device for advertising db2's peer id.
        LinkInRange {
            target: "db1".into(),
            one_way: true,
            advertised_as: Some("db2".into()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        path("db0", "db1", None),
        // Lost and seen again, advertising its own peer id, back to back:
        // the loss counts though the sighting after it replaced it before
        // db0 looked, and the device links. Only db0 sees db1 again, so the
        // link is the one db0 asks for, never one db1 opens.
        LinkInRange {
            target: "db1".into(),
            one_way: true,
            lost_first: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        path("db0", "db1", Some("link")),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.proximity.path.replicator")]
#[mantra_macros::req_test("defra.proximity.identity")]
fn a_replicator_to_a_peer_reached_only_over_a_link_replicates() {
    let mut actions = pair();
    actions.extend([
        user_collection("db0"),
        user_collection("db1"),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada", "age": 36 })),
            common: Common {
                capture: captures([("ada", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        in_range("db0", "db1"),
        path("db0", "db1", Some("link")),
        AddReplicator {
            target: "db1".into(),
            by_id: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User { name age } }".into(),
            expected_data: json!({ "User": [{ "name": "Ada", "age": 36 }] }),
            common: eventually("db1"),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("ada"),
            doc_map: json!({ "age": 37 }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User { name age } }".into(),
            expected_data: json!({ "User": [{ "name": "Ada", "age": 37 }] }),
            common: eventually("db1"),
            ..Default::default()
        }
        .into(),
        path("db0", "db1", Some("link")),
    ]);
    execute(TestCase::from_actions(actions));
}

#[test]
#[mantra_macros::req_test("defra.proximity.path.interrupted")]
fn a_replicator_cut_off_by_a_lost_link_finishes_once_linked_again() {
    let mut actions = pair();
    actions.extend([
        user_collection("db0"),
        user_collection("db1"),
        in_range("db0", "db1"),
        path("db0", "db1", Some("link")),
        AddReplicator {
            target: "db1".into(),
            by_id: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        LinkOutOfRange {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Grace", "age": 85 })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        in_range("db0", "db1"),
        Request {
            request: "query { User { name age } }".into(),
            expected_data: json!({ "User": [{ "name": "Grace", "age": 85 }] }),
            common: eventually("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    execute(TestCase::from_actions(actions));
}
