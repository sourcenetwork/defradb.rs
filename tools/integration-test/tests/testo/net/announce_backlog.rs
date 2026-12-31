//! A node that saves documents faster than it announces them keeps every
//! write and every announcement (#4804). This guards that no write fails and
//! no announcement is dropped, not the wait itself: without the wait the
//! announcements pile past their budget and still all go out while publishing
//! keeps up. The wait is guarded by the db tests
//! `each_direct_write_waits_for_room_before_it_is_saved`
//! (crates/database/db/tests/merge/broadcast_announce_backlog.rs),
//! `a_write_that_waits_for_room_is_not_saved_yet` and
//! `a_commit_that_waits_for_room_has_not_committed`
//! (crates/database/db/tests/merge/broadcast_mutator_broadcast.rs).
//!
//! Two timing conditions are assumed, not asserted: either batch here fills
//! the writer's budget alone, so the second meets a full one, and announcing a
//! batch takes longer than the wait deadline.

use integration_test::actions::shared::{EventType, Topic};
use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AdmissionSpec, AnnounceBacklog,
    ConnectPeers, GetCollections, NewNode, Request, SyncCounters, WaitForPeersEvents,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::action::ActionInstance;

const WRITER: &str = "db0";
const READER: &str = "db1";
const BATCHES: usize = 2;
const BATCH_DOCS: usize = 800;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn eventually(node: &str) -> Common {
    Common {
        eventually: Some(Eventually {
            timeout_millis: Some(180_000),
            ..Default::default()
        }),
        ..on(node)
    }
}

#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn writes_faster_than_announcements_all_succeed_and_replicate() {
    let mut actions: Vec<ActionInstance<Actions>> = vec![
        NewNode {
            network: true,
            announce_backlog: Some(AnnounceBacklog {
                pending_bytes: 4_096,
                wait_deadline_millis: 1_000,
            }),
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
        // Admission wide enough that the reader refuses none of the burst.
        NewNode {
            network: true,
            admission: Some(Box::new(AdmissionSpec {
                max_pending_dags: 100_000,
                rate_limit_burst: 100_000,
                rate_limit_rate: 100_000.0,
                max_active_car_serves: None,
                deferral_peer_bytes: None,
                max_doc_sync_request_doc_ids: None,
            })),
            common: on(READER),
            ..Default::default()
        }
        .into(),
    ];
    for node in [WRITER, READER] {
        actions.push(
            AddCollection {
                sdl: "type Log { n: Int }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        // The writer too, or it would not see the reader join.
        actions.push(
            AddCollectionSubscription {
                collections: vec!["Log".into()],
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        GetCollections {
            collection_name: Some("Log".into()),
            filtered: true,
            common: Common {
                capture: captures([("collection", "/collections/0/CollectionID")]),
                ..on(WRITER)
            },
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: READER.into(),
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            topics: Some(vec![Topic {
                topic: Text::reference("collection"),
                peers: vec![READER.into()],
            }]),
            event_type: Some(EventType::Joined),
            millis: Some(10_000),
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
    ]);
    for batch in 0..BATCHES {
        let inputs: Vec<String> = (batch * BATCH_DOCS..(batch + 1) * BATCH_DOCS)
            .map(|n| format!("{{n: {n}}}"))
            .collect();
        actions.push(
            Request {
                request: format!(
                    "mutation {{ add_Log(input: [{}]) {{ __typename }} }}",
                    inputs.join(", ")
                )
                .into(),
                common: on(WRITER),
                ..Default::default()
            }
            .into(),
        );
    }
    let written = BATCHES * BATCH_DOCS;
    actions.extend([
        SyncCounters {
            at_most: [("broadcast_failed_total".to_owned(), 0)]
                .into_iter()
                .collect(),
            at_least: [("broadcast_announced_total".to_owned(), written as u64)]
                .into_iter()
                .collect(),
            common: eventually(WRITER),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { COUNT(Log: {}) }".into(),
            expected_data: json!({ "COUNT": written }),
            common: eventually(READER),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        without_db: true,
        ..Default::default()
    }
    .execute();
}
