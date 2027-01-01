//! A real pending root loses only its replicator bypass, not ordinary ACP rights.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, GetCollections, NewNode, PendingReplicatorPush, Request,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn pending_push(revoke: bool) {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            is_document_acp_test: true,
            common: on("service"),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            node_identity_seed: Some(0),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: r#"
name: Pending root
resources:
  - name: users
    permissions:
    - name: read
      expr: reader
    - name: update
      expr: writer
    - name: delete
      expr: writer
    relations:
    - name: reader
      types:
      - actor
    - name: writer
      types:
      - actor
"#
            .into(),
            common: Common {
                identity_node: Some("db0".into()),
                capture: captures([("policy", "/policyID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from("type Users @policy(id: \""),
                Text::reference("policy"),
                Text::from("\", resource: \"users\") { name: String }"),
            ]),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: Common {
                capture: captures([
                    ("collection", "/collections/0/CollectionID"),
                    ("version", "/collections/0/VersionID"),
                ]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        PendingReplicatorPush {
            collection_id: Text::reference("collection"),
            version_id: Text::reference("version"),
            revoke,
            expected_data: json!({"merged": !revoke, "stored": !revoke}),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ];
    if revoke {
        for (query, expected) in [
            ("query { Users { name } }", json!({"Users": []})),
            ("query { _commits { docID } }", json!({"_commits": []})),
        ] {
            actions.push(
                Request {
                    request: query.into(),
                    expected_data: expected,
                    common: Common {
                        identity_node: Some("db0".into()),
                        ..on("db0")
                    },
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    TestCase {
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.p2p.replicator_revocation_pending")]
fn a_pending_protected_root_loses_the_bypass_when_its_peer_is_removed() {
    pending_push(true);
}

#[test]
#[mantra_macros::req_test("defra.p2p.replicator_revocation_pending")]
fn a_pending_protected_root_keeps_the_bypass_while_its_peer_is_registered() {
    pending_push(false);
}
