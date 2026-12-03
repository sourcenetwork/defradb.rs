//! Embeddings generated after the write commits (`defra.mutation.embeddings.async`).

use integration_test::actions::{
    AddCollection, AddDoc, EmbeddingModel, NewNode, Request, Restart, TxnBegin, TxnCommit,
    EMBEDDING_CAPTURE,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];
const RUST_HTTP_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

const MODEL_FAILED: &str = "embedding error: embedding provider returned 500 Internal Server Error";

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
            timeout_millis: Some(20_000),
            interval_millis: Some(100),
        }),
        ..Default::default()
    }
}

fn similarity(vector: [u8; 3], name: &str, similarity: f64) -> Request {
    Request {
        request: format!(
            "query {{ User {{ name sim: SIMILARITY(name_v: {{vector: {vector:?}}}) }} }}"
        )
        .into(),
        expected_data: json!({ "User": [{ "name": name, "sim": similarity }] }),
        common: eventually(),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.default")]
fn a_provider_failure_fails_a_write_without_the_async_option() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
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
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "rivers" })),
                expected_error: Some(MODEL_FAILED.into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name } }".into(),
                expected_data: json!({ "User": [] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.deferred")]
fn a_document_written_with_async_embeddings_becomes_searchable() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            // The provider is down when the write commits, so the write cannot
            // have asked it.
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
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "rivers" })),
                async_embeddings: true,
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name name_v } }".into(),
                expected_data: json!({ "User": [{ "name": "rivers", "name_v": null }] }),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            similarity([1, 0, 0], "rivers", 1.0).into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.deferred")]
fn an_async_add_in_an_explicit_transaction_commits_without_the_provider() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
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
            TxnBegin::default().into(),
            Request {
                request: r#"mutation { add_User(input: [{name: "rivers"}], asyncEmbeddings: true) { name } }"#
                    .into(),
                txn: Some(0),
                expected_data: json!({ "add_User": [{ "name": "rivers" }] }),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            similarity([1, 0, 0], "rivers", 1.0).into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.deferred")]
fn async_embeddings_can_come_from_a_variable() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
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
            Request {
                request: r#"mutation($a: Boolean) { add_User(input: [{name: "rivers"}], asyncEmbeddings: $a) { name } }"#
                    .into(),
                variables: Some(json!({ "a": true })),
                expected_data: json!({ "add_User": [{ "name": "rivers" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_User(input: [{name: "music"}], asyncEmbeddings: "yes") { name } }"#
                    .into(),
                expected_error: Some(
                    "Argument 'asyncEmbeddings' of add mutation on 'User' must be a Boolean".into(),
                ),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            similarity([1, 0, 0], "rivers", 1.0).into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.deferred")]
fn a_later_explicit_vector_is_not_overwritten_by_the_deferred_answer() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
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
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "rivers" })),
                async_embeddings: true,
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { update_User(filter: {name: {_eq: "rivers"}}, input: {name_v: [0, 1, 0]}) { name } }"#
                    .into(),
                expected_data: json!({ "update_User": [{ "name": "rivers" }] }),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            // A second deferred write, waited for, so the drain has answered
            // the first one by the time it is checked.
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "music" })),
                async_embeddings: true,
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { User(filter: {name: {_eq: "music"}}) { name sim: SIMILARITY(name_v: {vector: [0, 0, 1]}) } }"#
                    .into(),
                expected_data: json!({ "User": [{ "name": "music", "sim": 1.0 }] }),
                common: eventually(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { User(filter: {name: {_eq: "rivers"}}) { name sim: SIMILARITY(name_v: {vector: [0, 1, 0]}) } }"#
                    .into(),
                expected_data: json!({ "User": [{ "name": "rivers", "sim": 1.0 }] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.upsert")]
fn an_async_upsert_creates_the_document_before_the_vector() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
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
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "rivers" })),
                async_embeddings: true,
                upsert: true,
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name } }".into(),
                expected_data: json!({ "User": [{ "name": "rivers" }] }),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            similarity([1, 0, 0], "rivers", 1.0).into(),
        ],
        client_types: Some(RUST_HTTP_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.retry")]
fn a_provider_failure_leaves_the_write_committed_and_is_retried() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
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
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "rivers" })),
                async_embeddings: true,
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name } }".into(),
                expected_data: json!({ "User": [{ "name": "rivers" }] }),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            similarity([1, 0, 0], "rivers", 1.0).into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.embeddings.async.restart")]
fn pending_embedding_survives_a_restart() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                database_dir: Some("".into()),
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
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "rivers" })),
                async_embeddings: true,
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Restart::default().into(),
            EmbeddingModel {
                failing: Some(false),
                ..Default::default()
            }
            .into(),
            similarity([1, 0, 0], "rivers", 1.0).into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}
