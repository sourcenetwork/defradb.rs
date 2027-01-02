//! Documents differ in `n`, so their IDs differ, and share the `body` block, so
//! a replicator's receiver can see one document's CAR while another document's
//! CAR is still storing the shared block. Both documents must still arrive.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, NewNode, Request, WaitForPeersEvents,
    WaitForSync,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

const SENDER: &str = "db0";
const RECEIVER: &str = "db1";

/// How many documents the sender writes; they differ in `n`, so their IDs
/// differ, and share the `body` block.
const WRITES: usize = 10;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.p2p.replication.shared_blocks_arrive")]
fn documents_sharing_a_block_both_arrive_at_a_replicator_target() {
    let mut actions: Vec<Actions> = Vec::new();
    for node in [SENDER, RECEIVER] {
        actions.push(
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in [SENDER, RECEIVER] {
        actions.push(
            AddCollection {
                sdl: "type Note { n: Int body: String }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in [SENDER, RECEIVER] {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        AddReplicator {
            target: RECEIVER.into(),
            collections: vec!["Note".into()],
            common: on(SENDER),
            ..Default::default()
        }
        .into(),
    );
    for write in 0..WRITES {
        let doc = format!("doc{write}");
        let head = format!("head{write}");
        // The documents differ in `n`, so their IDs differ, and share the `body` block.
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({
                    "n": write,
                    "body": "the same text in every note"
                })),
                common: Common {
                    retry: true,
                    capture: captures([(doc.as_str(), "/docID")]),
                    ..on(SENDER)
                },
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForSync {
                doc_id: Some(Text::reference(&doc)),
                common: Common {
                    capture: captures([(head.as_str(), "/cid")]),
                    ..on(SENDER)
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for write in 0..WRITES {
        let doc = format!("doc{write}");
        let head = format!("head{write}");
        actions.push(
            WaitForSync {
                doc_id: Some(Text::reference(&doc)),
                cid: Some(Text::reference(&head)),
                expected_data: json!({}),
                common: on(RECEIVER),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: "query { Note(order: {n: ASC}) { n body } }".into(),
            expected_data: json!({
                "Note": (0..WRITES)
                    .map(|i| json!({ "n": i, "body": "the same text in every note" }))
                    .collect::<Vec<_>>()
            }),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}
