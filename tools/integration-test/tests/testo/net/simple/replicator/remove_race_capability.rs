use integration_test::actions::{
    AddCollection, AddDACPolicy, AddDoc, AddReplicator, DeleteReplicator, HeldChange,
    HoldReplicatorChange, NewNode, Parallel, Request, WhileReplicatorChangeHeld,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn owner(node: &str) -> Common {
    Common {
        identity_seed: Some(integration_test::scenario::identity::NODE_IDENTITY_BASE + 42),
        ..on(node)
    }
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.capabilities")]
fn an_encrypted_push_keeps_its_capability_after_a_partial_removal() {
    let sdl = Text::concat([
        "type Users @policy(id: \"".into(),
        Text::reference("policy"),
        "\", resource: \"documents\") { text: String } type Notes @policy(id: \"".into(),
        Text::reference("policy"),
        "\", resource: \"documents\") { text: String }".into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::RustHttp]),
        actions: vec![
            NewNode {
                is_document_acp_test: true,
                common: on("service"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                kms: true,
                node_identity_seed: Some(42),
                replicator_gate: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                kms: true,
                node_identity_seed: Some(1),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: "name: replay\nresources:\n- name: documents\n  permissions:\n  - name: read\n    expr: reader\n  - name: update\n  - name: delete\n  relations:\n  - name: reader\n    types: [actor]\n".into(),
                common: Common {
                    capture: captures([("policy", "/policyID")]),
                    ..owner("db0")
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: sdl.clone(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            HoldReplicatorChange {
                change: HeldChange::Add,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            Parallel {
                actions: vec![
                    AddReplicator {
                        target: "db1".into(),
                        collections: vec!["Users".into(), "Notes".into()],
                        explicit_replay_capabilities: true,
                        common: owner("db0"),
                        ..Default::default()
                    }
                    .into(),
                    WhileReplicatorChangeHeld {
                        actions: vec![DeleteReplicator {
                            target: "db1".into(),
                            collections: vec!["Users".into()],
                            common: on("db0"),
                            ..Default::default()
                        }
                        .into()],
                        common: on("db0"),
                        ..Default::default()
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Notes".into(),
                doc_map: Some(json!({"text": "retained"})),
                is_doc_encrypted: Some(true),
                common: owner("db0"),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Notes { text } }".into(),
                expected_data: json!({"Notes": [{"text": "retained"}]}),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(15_000),
                        interval_millis: Some(100),
                    }),
                    ..owner("db1")
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
