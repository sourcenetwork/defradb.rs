use integration_test::actions::{
    Actions, ActivePeers, AllowStreamPeer, ConnectPeers, DenyStreamPeer, DisconnectPeers, NewNode,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn denied_connect(id: &'static str, deny_first: bool) {
    let denial: Actions = DenyStreamPeer {
        target: "db1".into(),
        common: on("db0"),
        ..Default::default()
    }
    .into();
    let mut actions: Vec<Actions> = ["db0", "db1"]
        .into_iter()
        .map(|name| {
            NewNode {
                network: true,
                common: on(name),
                ..Default::default()
            }
            .into()
        })
        .collect();
    if deny_first {
        actions.push(denial.clone());
    }
    actions.push(
        DisconnectPeers {
            targets: vec!["db1".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    if !deny_first {
        actions.push(denial);
    }
    actions.extend([
        ConnectPeers {
            target: "db1".into(),
            expected_error: Some("the access check refused the peer".into()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ActivePeers {
            expected_data: json!({"addresses": []}),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AllowStreamPeer {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ActivePeers {
            expected_data: json!({"addresses": m::length(1)}),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.operator_revocation")]
fn a_connect_after_disconnect_then_deny_keeps_the_denial() {
    denied_connect(integration_test::scenario_id!(), false);
}

#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.operator_revocation")]
fn a_connect_after_deny_then_disconnect_keeps_the_denial() {
    denied_connect(integration_test::scenario_id!(), true);
}
