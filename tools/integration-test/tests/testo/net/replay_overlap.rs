use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, AdmissionSpec, NewNode, PeerInfo, Request,
    UpdateDoc, WaitForPeersEvents, WaitForReplicatorActive,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.net.push.replay_overlap_ack")]
fn a_live_write_to_an_unreplayed_document_is_delivered_before_retry() {
    fn on(node: &str) -> Common {
        Common {
            node: Some(node.into()),
            ..Default::default()
        }
    }

    let admission = AdmissionSpec {
        max_pending_dags: 64,
        rate_limit_burst: 1,
        rate_limit_rate: 1.0,
        deferral_peer_bytes: None,
    };
    let mut actions: Vec<Actions> = vec![
        NewNode {
            network: true,
            admission: Some(admission.clone()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            admission: Some(admission),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Note { body: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Note { body: String }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        PeerInfo {
            id_only: true,
            common: Common {
                capture: captures([("peer0", "/peerID")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ];

    // The replay sends one document per second. Its eight task slots are all
    // occupied before the final document can register its marker, so the
    // update below always lands in the replay's registration gap.
    for index in 0..17 {
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({ "body": format!("before-{index}") })),
                common: Common {
                    retry: true,
                    capture: captures([(format!("doc{index}").as_str(), "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
        );
    }

    actions.extend([
        AddReplicator {
            target: "db1".into(),
            collections: vec!["Note".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Note".into(),
            doc_id: Text::reference("doc16"),
            doc_map: json!({ "body": "after" }),
            expected_data: json!({}),
            common: Common {
                retry: true,
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { Note(filter: {_docID: {_eq: ""#),
                Text::reference("doc16"),
                Text::from(r#""}}) { body } }"#),
            ]),
            expected_data: json!({ "Note": [{ "body": "after" }] }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    interval_millis: Some(100),
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        WaitForReplicatorActive {
            peer_id: Text::reference("peer0"),
            within_millis: Some(30_000),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);

    let mut case = TestCase::from_actions(actions);
    case.id = integration_test::scenario_id!();
    case.execute();
}
