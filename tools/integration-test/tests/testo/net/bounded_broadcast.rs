//! Bounded broadcast topics, peerless early return, topic-limit validation,
//! and broadcast-drop event reporting (#3940).

use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, ConnectPeers, NewNode, Request,
    SyncCounters, WaitForPeersEvents, WaitForSync,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn request(node: &str, query: &str, expected: Value) -> Actions {
    Request {
        request: query.into(),
        expected_data: expected,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn sync_counters(
    node: &str,
    announced: u64,
    failed_max: Option<u64>,
    failed_min: Option<u64>,
) -> Actions {
    let mut at_least = vec![("broadcast_announced_total".to_owned(), announced)];
    if let Some(min) = failed_min {
        at_least.push(("broadcast_failed_total".to_owned(), min));
    }
    let at_most = failed_max
        .into_iter()
        .map(|max| ("broadcast_failed_total".to_owned(), max))
        .collect();
    SyncCounters {
        at_most,
        at_least: at_least.into_iter().collect(),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(10_000),
                interval_millis: Some(100),
            }),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// With `publish_document_topics = false`, publishing many distinct documents
/// stays within a small `max_topics`, delivers every document to a subscribed
/// peer, and leaves topic slots free for new collections afterwards.
#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn collection_only_broadcast_replicates_past_topic_limit() {
    const DOC_COUNT: usize = 16;
    let mut actions: Vec<Actions> = vec![
        NewNode {
            network: true,
            pinc_max_topics: Some(10),
            publish_document_topics: Some(false),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            pinc_max_topics: Some(10),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String  seq: Int }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String  seq: Int }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["User".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ];

    for idx in 0..DOC_COUNT {
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": format!("u{idx}"), "seq": idx })),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        );
    }

    let expected_users: Vec<_> = (0..DOC_COUNT)
        .map(|idx| json!({ "name": format!("u{idx}"), "seq": idx }))
        .collect();
    actions.extend([
        Request {
            request: "query { User(order: {seq: ASC}) { name seq } }".into(),
            expected_data: json!({ "User": expected_users }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(15_000),
                    interval_millis: Some(100),
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        sync_counters("db0", DOC_COUNT as u64, Some(0), None),
        // A second collection still fits in the bounded topic table and replicates.
        AddCollection {
            sdl: "type Post { title: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Post { title: String }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["Post".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Post".into(),
            doc_map: Some(json!({ "title": "after-burst" })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Post { title } }".into(),
            expected_data: json!({ "Post": [{ "title": "after-burst" }] }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(15_000),
                    interval_millis: Some(100),
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        sync_counters("db0", (DOC_COUNT + 1) as u64, Some(0), None),
    ]);

    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

/// Out-of-range `max_topics` values are refused explicitly rather than clamped.
#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn invalid_max_topics_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                pinc_max_topics: Some(0),
                expected_error: Some(
                    "the pinc topic limit must be between 1 and 4096, not 0".into(),
                ),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                pinc_max_topics: Some(4097),
                expected_error: Some(
                    "the pinc topic limit must be between 1 and 4096, not 4097".into(),
                ),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

/// A standalone node with no connected peers short-circuits broadcasts before
/// touching pinc's topic table (staying bounded even with default per-document
/// topics enabled), and automatically resumes announcing once a peer connects.
#[test]
#[mantra_macros::req_test("defra.p2p.peerless_broadcast")]
fn peerless_writes_stay_bounded_under_small_topic_limit_and_resume_when_peer_connects() {
    const PEERLESS_DOCS: usize = 14;
    let mut actions: Vec<Actions> = vec![
        NewNode {
            network: true,
            pinc_max_topics: Some(10),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ];

    for idx in 0..PEERLESS_DOCS {
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": format!("alone-{idx}") })),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        );
    }

    actions.extend([
        sync_counters("db0", PEERLESS_DOCS as u64, Some(0), None),
        NewNode {
            network: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["User".into()],
            common: on("db1"),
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
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "after-peer-joined" })),
            common: Common {
                capture: captures([("live_doc", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("live_doc")),
            common: Common {
                capture: captures([("live_head", "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("live_doc")),
            cid: Some(Text::reference("live_head")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        request(
            "db1",
            "query { User { name } }",
            json!({ "User": [{ "name": "after-peer-joined" }] }),
        ),
        sync_counters("db0", (PEERLESS_DOCS + 1) as u64, Some(0), None),
    ]);

    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

/// When a broadcast fails because the endpoint's topic table is full
/// (`TopicsFull`), the node increments `broadcast_failed_total` and emits
/// `p2p-broadcast-dropped` on its event bus so catch-up observers see the
/// unannounced head.
#[test]
#[mantra_macros::req_test("defra.p2p.broadcast_drop_reporting")]
fn broadcast_failure_emits_p2p_broadcast_dropped() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                // A full node subscribes to startup system topics (KMS,
                // default sync, and compiled-query sharing), so max_topics = 8
                // leaves room for the User collection topic and overflows once
                // per-document topics are published.
                pinc_max_topics: Some(8),
                publish_document_topics: Some(true),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["User".into()],
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["User".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db0".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            // Publishing 3 distinct per-document topics overflows db0's 8-topic
            // table (startup topics + User + doc topics > 8) -> TopicsFull.
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "Bob" })),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "Cy" })),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                broadcast_dropped: Some(1),
                millis: Some(10_000),
                expected_data: json!({ "dropped": 1 }),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            sync_counters("db0", 0, None, Some(1)).into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}
