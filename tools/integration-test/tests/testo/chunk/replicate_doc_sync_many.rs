//! An article with more chunks than one DocSync reply holds still syncs every
//! chunk (`defra.chunk.replicate.doc_sync_many`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AdmissionSpec, ConnectPeers, NewNode, Request, SyncDocs,
    WaitForPeersEvents,
};
use integration_test::scenario::{captures, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::{body, eventually_with_timeout, on, CHUNKS, SCHEMA};

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.doc_sync_many")]
fn a_document_sync_pages_an_article_with_many_chunks() {
    // More followers than one pubsub reply can decode, forcing the real
    // continuation path rather than merely exercising a smaller page size.
    const PARAGRAPHS: usize = p2p::message::MAX_DOC_IDS + 1;

    let mut actions: Vec<Actions> = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                admission: (node == "db0").then_some(AdmissionSpec {
                    max_pending_dags: 256,
                    rate_limit_burst: 1_000,
                    rate_limit_rate: 1_000.0,
                    max_doc_sync_request_doc_ids: Some(p2p::message::MAX_DOC_IDS),
                    deferral_peer_bytes: None,
                }),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: SCHEMA.into(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        ConnectPeers {
            target: "db1".into(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "book", "body": body(PARAGRAPHS, "rivers") })),
            common: integration_test::scenario::Common {
                retry: true,
                capture: captures([("article", "/docID")]),
                ..on(Some("db0"))
            },
            ..Default::default()
        }
        .into(),
        SyncDocs {
            collection: "Article".into(),
            doc_ids: vec![Text::reference("article")],
            concurrency: 1,
            within_millis: Some(30_000),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        eventually_with_timeout(
            Request {
                request: format!("query {{ Article {{ title }} COUNT({CHUNKS}: {{}}) }}").into(),
                expected_data: json!({
                    "Article": [{ "title": "book" }],
                    "COUNT": PARAGRAPHS,
                }),
                common: on(Some("db1")),
                ..Default::default()
            }
            .into(),
            Some(30_000),
        ),
    ]);

    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}
