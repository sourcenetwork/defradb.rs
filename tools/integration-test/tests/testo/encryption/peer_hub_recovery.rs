//! KMS joins recover after a node starts while its named hub is unavailable.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, ConnectPeers, NewNode, Request, StartCliHub,
    StopCliHub,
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

#[test]
#[mantra_macros::req_test("defra.encryption.kms_topic_startup_retry")]
fn a_peer_releases_keys_after_its_unavailable_hub_returns() {
    let mut actions: Vec<Actions> = vec![
        StartCliHub {
            name: "hub".into(),
            bind: Some("127.0.0.1:0".into()),
            open: true,
            common: Common {
                capture: captures([("hub", "/address"), ("bind", "/bind")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        StopCliHub {
            name: "hub".into(),
            ..Default::default()
        }
        .into(),
    ];
    for name in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                kms: true,
                pinc_hubs: vec![Text::reference("hub")],
                common: on(name),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on(name),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        StartCliHub {
            name: "hub".into(),
            bind: Some(Text::reference("bind")),
            open: true,
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"name": "Recovered"})),
            is_doc_encrypted: Some(true),
            encrypted_fields: Some(Vec::new()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({"Users": [{"name": "Recovered"}]}),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(60_000),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}
