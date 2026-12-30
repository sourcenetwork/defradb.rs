//! Full-text indexes can be added to and removed from a populated collection
//! through the native and HTTP index APIs.

use integration_test::actions::shared::{IndexField, IndexGate, IndexSpec};
use integration_test::actions::{
    AddCollection, AddDoc, Close, DeleteIndex, ListIndexes, NewIndex, NewNode, Request, Restart,
    Start, TxnBegin, TxnCommit, WaitForIndexReady,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const SDL: &str = "type Article { title: String  body: String  rating: Int }";
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];
const RUST_QUERY: &str = r#"query {
    Article(order: {title: ASC}) {
        title
        score: BM25(query: "rust", fields: ["body"])
    }
}"#;

fn article(title: &str, body: &str) -> AddDoc {
    AddDoc {
        collection: "Article".into(),
        doc_map: Some(json!({ "title": title, "body": body })),
        common: Common {
            retry: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn fulltext(field: &str) -> NewIndex {
    NewIndex {
        collection: "Article".into(),
        index: IndexSpec {
            fields: vec![IndexField {
                name: field.into(),
                descending: false,
            }],
            fulltext: Some(json!({ "Language": "english", "K1": 1.4, "B": 0.7 })),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn listing() -> Value {
    json!({
        "indexes": m::unordered(json!([
            m::object(json!({
                "Description": m::object(json!({
                    "Name": "__fulltext__:body",
                    "ID": 1,
                    "Kind": 2,
                    "KindDescription": m::object(json!({
                        "FieldName": "body",
                        "Language": "english",
                        "K1": 1.4,
                        "B": 0.7,
                    })),
                    "Fields": m::unordered(json!([
                        m::object(json!({ "Name": "body", "Descending": false })),
                    ])),
                    "Unique": false,
                })),
                "Execution": m::object(json!({ "Status": 3, "Action": 0 })),
            })),
        ])),
    })
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.manage")]
fn a_populated_collection_gains_lists_and_loses_a_fulltext_index() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            NewNode {
                database_dir: Some(String::new()),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            article("Compiler", "A guide to the rust compiler").into(),
            article("Baking", "Sourdough needs time and warmth").into(),
            NewIndex {
                expected_data: json!({
                    "Name": "__fulltext__:body",
                    "ID": 1,
                    "Fields": [{"Name": "body", "Descending": false}],
                    "Kind": 2,
                    "KindDescription": {
                        "FieldName": "body",
                        "Language": "english",
                        "K1": 1.4,
                        "B": 0.7,
                    },
                    "Unique": false,
                }),
                ..fulltext("body")
            }.into(),
            Request {
                request: r#"query { Article(filter: {body: {_eq: "Sourdough needs time and warmth"}}) { title } }"#.into(),
                expected_data: json!({ "Article": [{ "title": "Baking" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Article(order: {body: ASC}) { title } }".into(),
                expected_data: json!({ "Article": [{ "title": "Compiler" }, { "title": "Baking" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: RUST_QUERY.into(),
                expected_data: json!({ "Article": [
                    { "title": "Baking", "score": 0.0 },
                    { "title": "Compiler", "score": m::positive() },
                ] }),
                ..Default::default()
            }
            .into(),
            article("Ownership", "Rust ownership after the index was built").into(),
            Request {
                request: RUST_QUERY.into(),
                expected_data: json!({ "Article": [
                    { "title": "Baking", "score": 0.0 },
                    { "title": "Compiler", "score": m::positive() },
                    { "title": "Ownership", "score": m::positive() },
                ] }),
                ..Default::default()
            }
            .into(),
            ListIndexes {
                collection: "Article".into(),
                expected_data: listing(),
                ..Default::default()
            }
            .into(),
            Restart {
                ..Default::default()
            }
            .into(),
            Request {
                request: RUST_QUERY.into(),
                expected_data: json!({ "Article": [
                    { "title": "Baking", "score": 0.0 },
                    { "title": "Compiler", "score": m::positive() },
                    { "title": "Ownership", "score": m::positive() },
                ] }),
                ..Default::default()
            }
            .into(),
            DeleteIndex {
                collection: "Article".into(),
                index_name: "__fulltext__:body".into(),
                ..Default::default()
            }
            .into(),
            Restart {
                ..Default::default()
            }
            .into(),
            ListIndexes {
                collection: "Article".into(),
                expected_data: json!({ "indexes": [] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.manage")]
fn a_fulltext_backfill_resumes_after_restart_and_indexes_writes_made_while_gated() {
    let mut index = fulltext("body");
    index.r#async = true;
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            NewNode {
                database_dir: Some(String::new()),
                index_gate: Some(IndexGate::Single),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            article("Compiler", "A guide to the rust compiler").into(),
            index.into(),
            WaitForIndexReady {
                blocked: true,
                ..Default::default()
            }
            .into(),
            Request {
                request: RUST_QUERY.into(),
                expected_error: Some(
                    "fulltext index for field 'body' is not ready on collection 'Article'".into(),
                ),
                ..Default::default()
            }
            .into(),
            article("Ownership", "Rust ownership during a gated backfill").into(),
            Restart {
                ..Default::default()
            }
            .into(),
            ListIndexes {
                collection: "Article".into(),
                expected_data: json!({
                    "indexes": m::unordered(json!([
                        m::object(json!({
                            "Description": m::object(json!({ "Name": "__fulltext__:body", "Kind": 2 })),
                            "Execution": m::object(json!({ "Status": 1, "Action": 3 })),
                        })),
                    ])),
                }),
                ..Default::default()
            }
            .into(),
            WaitForIndexReady {
                release_gate: true,
                ..Default::default()
            }
            .into(),
            WaitForIndexReady {
                collection: Some("Article".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: RUST_QUERY.into(),
                expected_data: json!({ "Article": [
                    { "title": "Compiler", "score": m::positive() },
                    { "title": "Ownership", "score": m::positive() },
                ] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.manage")]
fn a_fulltext_posting_cannot_replace_a_unique_index() {
    let sdl = |name: &str| {
        format!(
            r#"type Article {{ title: String @fulltext code: String @index(name: "{name}", unique: true) }}"#
        )
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: sdl("__fulltext__:title").into(),
                expected_error: Some(
                    "index with name already exists. Name: __fulltext__:title".into(),
                ),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: sdl("title_fulltext").into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({"title": "alpha", "code": "A"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({"title": "bravo", "code": "A"})),
                expected_error: Some(
                    "can not index a doc's field(s) that violates unique index".into(),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"{ Article { title score: BM25(query: "alpha", fields: ["title"]) } }"#
                    .into(),
                expected_data: json!({"Article": [{"title": "alpha", "score": m::positive()}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.manage")]
fn fulltext_creation_validates_requests() {
    let mut non_string = fulltext("rating");
    non_string.expected_error = Some("full-text index field 'rating' must be a String".into());
    let mut named = fulltext("body");
    named.index.name = "by_body".into();
    named.expected_error = Some("full-text index name must be '__fulltext__:body'".into());
    let mut unique = fulltext("body");
    unique.index.unique = true;
    unique.expected_error = Some("full-text index cannot be unique".into());
    let mut multiple = fulltext("body");
    multiple.index.fields.push(IndexField {
        name: "title".into(),
        descending: false,
    });
    multiple.expected_error = Some("full-text index must be on exactly one field, got 2".into());
    let mut mixed = fulltext("body");
    mixed.index.vector = Some(json!({ "Dimensions": 3, "HNSW": {}, "Metric": "COSINE" }));
    mixed.expected_error = Some("index request has more than one kind config".into());
    let mut language = fulltext("body");
    language.index.fulltext = Some(json!({ "Language": "klingon" }));
    language.expected_error = Some("unsupported full-text language 'klingon'".into());
    let mut parameters = fulltext("body");
    parameters.index.fulltext = Some(json!({ "K1": 0.0, "B": 2.0 }));
    parameters.expected_error = Some("full-text k1 must be finite and greater than zero; full-text b must be finite and between zero and one".into());

    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            non_string.into(),
            named.into(),
            unique.into(),
            multiple.into(),
            mixed.into(),
            language.into(),
            parameters.into(),
            ListIndexes {
                collection: "Article".into(),
                expected_data: json!({ "indexes": [] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.manage")]
fn sdl_index_can_be_replaced_with_a_transactional_index_using_defaults() {
    let mut replacement = fulltext("body");
    replacement.txn = Some(0);
    replacement.index.fulltext = Some(json!({}));
    let default_listing = json!({
        "indexes": m::unordered(json!([
            m::object(json!({
                "Description": m::object(json!({
                    "Name": "__fulltext__:body",
                    "Kind": 2,
                    "KindDescription": m::object(json!({
                        "FieldName": "body", "Language": "english", "K1": 1.2, "B": 0.75,
                    })),
                })),
                "Execution": m::object(json!({ "Status": 3, "Action": 0 })),
            })),
        ])),
    });
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            NewNode { database_dir: Some(String::new()), ..Default::default() }.into(),
            AddCollection {
                sdl: "type Article { title: String body: String @fulltext }".into(),
                ..Default::default()
            }.into(),
            article("Compiler", "A guide to the rust compiler").into(),
            ListIndexes {
                collection: "Article".into(),
                expected_data: default_listing.clone(),
                ..Default::default()
            }.into(),
            DeleteIndex {
                collection: "Article".into(),
                index_name: "__fulltext__:body".into(),
                ..Default::default()
            }.into(),
            Restart::default().into(),
            ListIndexes {
                collection: "Article".into(),
                expected_data: json!({ "indexes": [] }),
                ..Default::default()
            }.into(),
            TxnBegin::default().into(),
            replacement.into(),
            TxnCommit { txn: 0, ..Default::default() }.into(),
            WaitForIndexReady { collection: Some("Article".into()), ..Default::default() }.into(),
            ListIndexes {
                collection: "Article".into(),
                expected_data: default_listing,
                ..Default::default()
            }.into(),
            Request {
                request: RUST_QUERY.into(),
                expected_data: json!({ "Article": [{ "title": "Compiler", "score": m::positive() }] }),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }.execute();
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.manage")]
fn fulltext_creation_requires_node_authorization() {
    let mut denied = fulltext("body");
    denied.expected_error = Some("not authorized to perform operation. Permission:".into());
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                node_identity_seed: Some(0),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: SDL.into(),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            denied.into(),
        ],
        ..Default::default()
    }
    .execute();
}
