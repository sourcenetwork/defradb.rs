//! The bound on embeddings deferred while the provider is down
//! (`defra.mutation.embeddings.async.bound`).

use integration_test::actions::{
    AddCollection, AddDoc, EmbeddingModel, NewNode, Request, EMBEDDING_CAPTURE,
};
use integration_test::scenario::{Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const BACKLOG_FULL: &str = "deferred embeddings are at their cap of 2: async embedding writes are \
                            refused until the embedding provider catches up";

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

fn eventually() -> Common {
    Common {
        eventually: Some(Eventually {
            timeout_millis: Some(30_000),
            interval_millis: Some(100),
        }),
        ..Default::default()
    }
}

fn async_add(name: &str) -> AddDoc {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name })),
        async_embeddings: true,
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.bound")]
fn a_full_backlog_refuses_async_writes_until_the_provider_catches_up() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                async_embedding_cap: Some(2),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(true),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: collection(),
                ..Default::default()
            }
            .into(),
            async_add("rivers").into(),
            async_add("engines").into(),
            AddDoc {
                expected_error: Some(BACKLOG_FULL.into()),
                ..async_add("music")
            }
            .into(),
            // The refused write stored nothing, and the two it admitted stay
            // committed while their embeddings wait.
            Request {
                request: "query { User(order: {name: ASC}) { name name_v } }".into(),
                expected_data: json!({ "User": [
                    { "name": "engines", "name_v": null },
                    { "name": "rivers", "name_v": null },
                ] }),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User(order: {name: ASC}) { name name_v } }".into(),
                expected_data: json!({ "User": [
                    { "name": "engines", "name_v": [0.0, 1.0, 0.0] },
                    { "name": "rivers", "name_v": [1.0, 0.0, 0.0] },
                ] }),
                common: eventually(),
                ..Default::default()
            }
            .into(),
            // Once the backlog drained, async writes are taken again.
            Request {
                request: r#"mutation { add_User(input: [{name: "music"}], asyncEmbeddings: true) { name } }"#
                    .into(),
                expected_data: json!({ "add_User": [{ "name": "music" }] }),
                common: eventually(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User(filter: {name: {_eq: \"music\"}}) { name name_v } }"
                    .into(),
                expected_data: json!({ "User": [{ "name": "music", "name_v": [0.0, 0.0, 1.0] }] }),
                common: eventually(),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}
