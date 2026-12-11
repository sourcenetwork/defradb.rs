use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, ListReplicators, NewNode, PeerInfo,
    ReplayPacing, Request, UpdateDoc, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

/// More documents than the replay's eight task slots and the one-per-second
/// pacing below send before the update: the last one registers its replay
/// marker about eight seconds after the replay starts.
const DOCS: usize = 17;

#[test]
#[mantra_macros::req_test("defra.net.push.replay_overlap_ack")]
fn a_live_write_to_an_unreplayed_document_is_delivered_before_retry() {
    fn on(node: &str) -> Common {
        Common {
            node: Some(node.into()),
            ..Default::default()
        }
    }
    fn note(doc: &str, body: &str, timeout_millis: u64) -> Actions {
        Request {
            request: Text::concat([
                Text::from(r#"query { Note(filter: {_docID: {_eq: ""#),
                Text::reference(doc),
                Text::from(r#""}}) { body } }"#),
            ]),
            expected_data: json!({ "Note": [{ "body": body }] }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(timeout_millis),
                    interval_millis: Some(100),
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into()
    }

    let last = format!("doc{}", DOCS - 1);
    let mut actions: Vec<Actions> = vec![
        // Only db0's replay is paced; db1 receives at its default limits, so
        // a live push lands at once.
        NewNode {
            network: true,
            replay_pacing: Some(Box::new(ReplayPacing {
                burst: 1,
                rate: 1.0,
            })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // db1 replays nothing; its pacing, the default, keeps it a Rust node
        // next to db0 under go-http, as pinc nodes reach only each other.
        NewNode {
            network: true,
            replay_pacing: Some(Box::new(ReplayPacing {
                burst: 500,
                rate: 50.0,
            })),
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
                capture: captures([("peer1", "/peerID")]),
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
    ];
    for index in 0..DOCS {
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({ "body": format!("before-{index}") })),
                common: Common {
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
        // The replay has taken its snapshot once it delivered a document.
        note("doc0", "before-0", 5_000),
        UpdateDoc {
            collection: "Note".into(),
            doc_id: Text::reference(&last),
            doc_map: json!({ "body": "after" }),
            expected_data: json!({}),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // Under the first retry rung (30 s, jittered down to 15 s) and
        // before the replay reaches the document.
        note(&last, "after", 10_000),
        WaitForPeersEvents {
            replicator_completed: Some("db1".into()),
            millis: Some(30_000),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // One read once the replay finished: a replay that deferred the
        // acknowledged document would have marked the replicator inactive
        // (1) until its retry.
        ListReplicators {
            full: true,
            expected_data: json!([m::object(json!({ "ID": m::r("peer1"), "Status": 0 }))]),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);

    let mut case = TestCase::from_actions(actions);
    case.id = integration_test::scenario_id!();
    case.execute();
}
