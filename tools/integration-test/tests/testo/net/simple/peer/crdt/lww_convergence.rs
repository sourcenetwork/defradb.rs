//! At equal priority, the peer's padded timestamp must not outrank both local values.
use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, ConnectPeers, DisconnectPeers,
    NewNode, Request, SyncDocs, UpdateDoc, WaitForPeersEvents,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn connect() -> Actions {
    ConnectPeers {
        target: "db1".into(),
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

fn update(node: &str, fields: Value) -> Actions {
    UpdateDoc {
        collection: "Events".into(),
        doc_id: Text::reference("doc"),
        doc_map: fields,
        expected_data: json!({}),
        common: Common {
            retry: true,
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

fn holds(node: &str, expected: Value) -> Actions {
    Request {
        request: "query { Events { at left right } }".into(),
        expected_data: json!({"Events": [expected]}),
        common: Common {
            eventually: Some(Eventually::default()),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.datetime")]
fn concurrent_datetime_updates_converge_after_reconnect() {
    let mut actions: Vec<Actions> = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type Events { at: DateTime left: Int right: Int }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(connect());
    for node in ["db0", "db1"] {
        actions.push(
            AddCollectionSubscription {
                collections: vec!["Events".into()],
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    let initial = json!({"at": "2024-01-15T10:30:00Z", "left": 0, "right": 0});
    actions.push(
        AddDoc {
            collection: "Events".into(),
            doc_map: Some(initial.clone()),
            common: Common {
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(holds("db1", initial));
    actions.push(
        DisconnectPeers {
            targets: vec!["db1".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions.push(update("db0", json!({"at": "2024-01-15T10:30:00.5Z"})));
    actions.push(update("db1", json!({"at": "2024-01-15T10:30:00.75Z"})));
    actions.push(connect());
    // Announce both branches without rewriting the tied field. Seeing both markers
    // proves the other branch landed even on the node already holding the winner.
    actions.push(update("db0", json!({"left": 1})));
    actions.push(update("db1", json!({"right": 1})));
    // Reconnecting does not guarantee both gossip subscriptions are ready.
    // Ask each peer for the current heads rather than relying on delivery
    // of the first two announcements after the disconnect.
    for node in ["db0", "db1"] {
        actions.push(
            SyncDocs {
                collection: "Events".into(),
                doc_ids: vec![Text::reference("doc")],
                concurrency: 1,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in ["db0", "db1"] {
        actions.push(holds(
            node,
            json!({"at": "2024-01-15T10:30:00.75Z", "left": 1, "right": 1}),
        ));
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        ..Default::default()
    }
    .execute();
}
