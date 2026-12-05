//! A push the receiving node's replication filter refuses is neither fetched
//! nor stored, whether a replicator pushes it directly or it arrives on the
//! collection's topic, while an accepted document from the same sender
//! arrives. The merge refuses the document too, so a query alone would not
//! tell the receive gate's refusal from the merge's: without the gate the
//! fetched blocks are stored before the merge refuses them, so the refused
//! document's field block is checked in the blockstore. The replication
//! filter is an embedder's hook in a Rust node's process, so these tests run
//! only against the Rust node.

use integration_test::actions::shared::{EventType, RefuseReplication, Topic};
use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, AddReplicator, BlocksAbsent,
    ConnectPeers, GetCollections, NewNode, Request, SyncCounters, WaitForPeersEvents, WaitForSync,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RECEIVER: &str = "db0";
const SENDER: &str = "db1";
const SDL: &str = "type Users { name: String }";

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// The receiver, whose replication filter refuses every `Users` document
/// named `Refused`, and the sender, both holding `Users`.
fn nodes() -> Vec<Actions> {
    vec![
        NewNode {
            network: true,
            replication_filter: Some(Box::new(RefuseReplication {
                field: "name".into(),
                value: "Refused".into(),
            })),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            common: on(SENDER),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: SDL.into(),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: SDL.into(),
            common: on(SENDER),
            ..Default::default()
        }
        .into(),
    ]
}

/// The sender writes the refused document, then the accepted one. The
/// receiver merges the accepted one, and its sync status counts the refused
/// one's settled refusal: that count, not the accepted one's arrival, says
/// the refused push has reached its gate. The refused document is not in a
/// query, it has no commits on the receiver, and the block holding its
/// `name` was never imported. Its composite head alone tells the gate
/// nothing, so the head is kept on arrival and the gate refuses the fetched
/// CAR before importing it.
fn push_and_check() -> Vec<Actions> {
    let mut actions = Vec::new();
    for (name, doc, head, field) in [
        ("Refused", "refused", "refused_head", "refused_name"),
        ("Kept", "kept", "kept_head", "kept_name"),
    ] {
        actions.push(
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": name })),
                common: Common {
                    capture: captures([(doc, "/docID")]),
                    ..on(SENDER)
                },
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForSync {
                doc_id: Some(Text::reference(doc)),
                updated_fields: true,
                common: Common {
                    capture: captures([(head, "/cid"), (field, "/fieldCIDs/name")]),
                    ..on(SENDER)
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        WaitForSync {
            doc_id: Some(Text::reference("kept")),
            cid: Some(Text::reference("kept_head")),
            expected_data: json!({}),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: [("receive_gate_refusals".to_owned(), 1)].into(),
            common: Common {
                eventually: Some(Eventually::default()),
                ..on(RECEIVER)
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Kept" }] }),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("refused"),
                Text::from(r#"") { cid } }"#),
            ]),
            expected_data: json!({ "_commits": [] }),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        // Read from the blockstore: `_commits(cid:)` cannot name an unmerged
        // field block's document, so it answers the same whether the block
        // is stored or not.
        BlocksAbsent {
            cids: vec![Text::reference("refused_name")],
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

fn case(id: &'static str, link: Vec<Actions>) {
    TestCase {
        id,
        actions: nodes()
            .into_iter()
            .chain(link)
            .chain(push_and_check())
            .map(Into::into)
            .collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.replication_filter.receive_gate")]
fn a_replicator_push_the_receive_gate_refuses_is_not_stored() {
    case(
        integration_test::scenario_id!(),
        vec![
            WaitForPeersEvents {
                start: true,
                common: on(RECEIVER),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on(SENDER),
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: RECEIVER.into(),
                common: on(SENDER),
                ..Default::default()
            }
            .into(),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.replication_filter.receive_gate")]
fn a_topic_push_the_receive_gate_refuses_is_not_stored() {
    let mut link: Vec<Actions> = [RECEIVER, SENDER]
        .into_iter()
        .map(|node| {
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on(node),
                ..Default::default()
            }
            .into()
        })
        .collect();
    link.extend([
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: Common {
                capture: captures([("collection", "/collections/0/CollectionID")]),
                ..on(SENDER)
            },
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(SENDER),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: SENDER.into(),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            topics: Some(vec![Topic {
                topic: Text::reference("collection"),
                peers: vec![SENDER.into()],
            }]),
            event_type: Some(EventType::Joined),
            millis: Some(10_000),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    ]);
    case(integration_test::scenario_id!(), link);
}
