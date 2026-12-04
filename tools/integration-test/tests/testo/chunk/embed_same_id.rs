//! Two nodes embedding the same chunk under the same generation derive the
//! exact same `_docID` even when their vectors differ (`defra.chunk.embed.same_id`).

use integration_test::actions::{
    AddCollection, ConnectPeers, EmbeddingModel, NewNode, Request, SyncDocs, MODEL_CAPTURE,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{add_article_on, body, on, CHUNKS};

fn node_configured_schema() -> Text {
    Text::concat([
        Text::from(
            r#"type Article {
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: ""#,
        ),
        Text::reference(MODEL_CAPTURE),
        Text::from(
            r#"") @index(vector: {dimensions: 3})
            }"#,
        ),
    ])
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.same_id")]
fn two_nodes_with_different_vectors_share_one_chunk_id() {
    let text = body(1, "rivers");
    TestCase::from_actions(vec![
        EmbeddingModel::default().into(),
        NewNode {
            network: true,
            embedding_shift: Some(0),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            embedding_shift: Some(1),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: node_configured_schema(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: node_configured_schema(),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        // Both nodes write the exact same article while disconnected, getting
        // shifted vectors ([1, 0, 0] vs [2, 1, 1]) but the exact same chunk DocID.
        add_article_on(&text, "a0", Some("db0")),
        add_article_on(&text, "a1", Some("db1")),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{ "_docID": integration_test::m::nonempty(), "body_v": [1.0, 0.0, 0.0] }]
            }),
            common: Common {
                node: Some("db0".into()),
                capture: captures([("c0", format!("/data/{CHUNKS}/0/_docID").as_str())]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{ "_docID": Text::reference("c0"), "body_v": [2.0, 1.0, 1.0] }]
            }),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db1".into(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        SyncDocs {
            collection: CHUNKS.into(),
            doc_ids: vec![Text::reference("c0")],
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        // After syncing, db0 still holds exactly one chunk document (no duplicate).
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID }} }}").into(),
            expected_data: json!({
                CHUNKS: [{ "_docID": Text::reference("c0") }]
            }),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
