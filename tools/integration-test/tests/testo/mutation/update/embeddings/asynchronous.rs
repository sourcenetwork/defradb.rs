//! Async embedding regeneration on update (`defra.mutation.embeddings.async.update`).

use integration_test::actions::{
    AddCollection, AddDoc, EmbeddingModel, Request, EMBEDDING_CAPTURE,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];
const RUST_HTTP_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

fn collection() -> Text {
    Text::concat([
        Text::from(
            r#"type User {
                name: String
                name_v: [Float32!] @embedding(fields: ["name"], "#,
        ),
        Text::reference(EMBEDDING_CAPTURE),
        Text::from(
            r#") @index(vector: {dimensions: 3, hnsw: {metric: COSINE}})
            }"#,
        ),
    ])
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.update")]
fn an_update_clears_the_old_vector_and_embeds_after_commit() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: collection(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "rivers" })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(true),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation {
                    update_User(
                        filter: {name: {_eq: "rivers"}},
                        input: {name: "music"},
                        asyncEmbeddings: true
                    ) { _docID }
                }"#
                .into(),
                expected_data: json!({ "update_User": [{ "_docID": m::r("doc") }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name name_v } }".into(),
                expected_data: json!({ "User": [{ "name": "music", "name_v": null }] }),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name sim: SIMILARITY(name_v: {vector: [0, 0, 1]}) } }"
                    .into(),
                expected_data: json!({ "User": [{ "name": "music", "sim": 1.0 }] }),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(20_000),
                        interval_millis: Some(100),
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// A save over an existing document that makes a signing choice goes to the
/// HTTP document routes as a GET and a PATCH; the PATCH carries the deferral.
#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.update")]
fn a_save_with_a_signing_choice_defers_its_update() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: collection(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "rivers" })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(true),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_id: Some(Text::reference("doc")),
                doc_map: Some(json!({ "name": "music" })),
                enable_signing: Some(false),
                async_embeddings: true,
                upsert: true,
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name name_v } }".into(),
                expected_data: json!({ "User": [{ "name": "music", "name_v": null }] }),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name sim: SIMILARITY(name_v: {vector: [0, 0, 1]}) } }"
                    .into(),
                expected_data: json!({ "User": [{ "name": "music", "sim": 1.0 }] }),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(20_000),
                        interval_millis: Some(100),
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_HTTP_CLIENTS),
        ..Default::default()
    }
    .execute();
}
