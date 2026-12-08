//! An article with more chunks than one DocSync reply holds still syncs every
//! chunk (`defra.chunk.replicate.doc_sync_many`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AdmissionSpec, ConnectPeers, NewNode, Request, SyncDocs,
    WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::{body, eventually_with_timeout, on, CHUNKS, SCHEMA};

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.doc_sync_many")]
fn a_document_sync_pages_an_article_with_many_chunks() {
    const PAGE_SIZE: usize = 16;
    const PARAGRAPHS: usize = 2 * PAGE_SIZE + 1;

    let mut actions: Vec<Actions> = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                kms: true,
                admission: (node == "db0").then_some(Box::new(AdmissionSpec {
                    max_pending_dags: 256,
                    rate_limit_burst: 1_000,
                    rate_limit_rate: 1_000.0,
                    max_active_car_serves: None,
                    max_doc_sync_request_doc_ids: Some(PAGE_SIZE),
                    deferral_peer_bytes: None,
                })),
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
            encrypted_fields: Some(vec!["body".into()]),
            common: Common {
                retry: true,
                capture: captures([("article", "/docID")]),
                ..on(Some("db0"))
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: {{_docID: DESC}}, limit: 1) {{ _docID }} }}"
            )
            .into(),
            common: Common {
                capture: captures([("last_follower", &format!("/data/{CHUNKS}/0/_docID"))]),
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
                request: format!(
                    "query {{ Article {{ title }} COUNT({CHUNKS}: {{}}) {CHUNKS}(order: {{_docID: DESC}}, limit: 1) {{ _docID }} }}"
                )
                .into(),
                expected_data: json!({
                    "Article": [{ "title": "book" }],
                    "COUNT": PARAGRAPHS,
                    CHUNKS: [{ "_docID": m::r("last_follower") }],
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
