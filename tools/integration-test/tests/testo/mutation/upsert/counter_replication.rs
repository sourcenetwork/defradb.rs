use integration_test::actions::{
    Actions, AddCollection, AddReplicator, NewNode, Request, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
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

fn upsert(points: i64, delta: i64, common: Common) -> Request {
    Request {
        request: format!(
            r#"mutation {{
                upsert_Score(
                    filter: {{name: {{_eq: "a"}}}},
                    add: {{name: "a", points: 5, delta: 5}},
                    update: {{points: {points}, delta: {delta}}}
                ) {{ _docID points delta }}
            }}"#
        )
        .into(),
        common,
        ..Default::default()
    }
}

fn score_is(node: &str, points: i64, delta: i64) -> Actions {
    Request {
        request: "query { Score { _docID name points delta } }".into(),
        expected_data: json!({
            "Score": [{ "_docID": m::r("doc"), "name": "a", "points": points, "delta": delta }]
        }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn synced(cid: &str) -> [Actions; 2] {
    [
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                capture: captures([(cid, "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference(cid)),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.net.upsert_counter_merge")]
fn a_peer_converges_on_an_upserted_counter_sum() {
    let mut actions: Vec<Actions> = Vec::new();
    for node in ["db0", "db1"] {
        actions.extend([
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Score {
                    name: String
                    points: Int @crdt(type: pcounter)
                    delta: Int @crdt(type: pncounter)
                }"
                .into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions.push(
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        upsert(
            10,
            10,
            Common {
                capture: captures([("doc", "/data/upsert_Score/0/_docID")]),
                ..on("db0")
            },
        )
        .into(),
    );
    actions.extend(synced("created"));
    actions.push(score_is("db1", 5, 5));

    actions.push(upsert(10, -3, on("db0")).into());
    actions.extend(synced("updated"));
    actions.push(score_is("db0", 15, 2));
    actions.push(score_is("db1", 15, 2));

    let mut case = TestCase::from_actions(actions);
    case.id = integration_test::scenario_id!();
    case.without_db = true;
    // go-http cannot wait on the events of a node in another process.
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}
