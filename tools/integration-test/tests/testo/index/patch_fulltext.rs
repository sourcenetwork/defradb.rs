use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{AddCollection, AddDoc, PatchCollection, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn refused(patch: &str) -> PatchCollection {
    PatchCollection {
        patch: patch.into(),
        expected_error: Some(
            "collection full-text indexes cannot be mutated. CollectionID:".into(),
        ),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.patch-immutable")]
fn a_patch_cannot_rewrite_a_fulltext_index() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Article { title: String body: String @fulltext }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({"title": "Rust", "body": "compiler"})),
                ..Default::default()
            }
            .into(),
            refused(r#"[{"op":"replace","path":"/Article/FullTextIndexes/0/FieldName","value":"title"}]"#).into(),
            refused(r#"[{"op":"replace","path":"/Article/FullTextIndexes/0/Language","value":"german"}]"#).into(),
            refused(r#"[{"op":"replace","path":"/Article/FullTextIndexes/0/K1","value":2.0}]"#).into(),
            refused(r#"[{"op":"replace","path":"/Article/FullTextIndexes/0/B","value":0.5}]"#).into(),
            refused(r#"[{"op":"remove","path":"/Article/FullTextIndexes/0"}]"#).into(),
            Request {
                request: r#"query { Article { title score: BM25(query: "compiler", fields: ["body"]) } }"#.into(),
                expected_data: json!({"Article": [{"title": "Rust", "score": m::positive()}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.patch-immutable")]
fn a_lensed_rename_preserves_fulltext_analysis() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"type Article { body: String @fulltext(language: "spanish") }"#.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({"body": "Los gatos caminan"})),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op":"replace","path":"/Article/Fields/body/Name","value":"content"}]"#
                    .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({"src": "body", "dst": "content"}),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"{ Article {
                    content
                    stem: BM25(query: "gato", fields: ["content"])
                    stop: BM25(query: "los", fields: ["content"])
                } }"#
                    .into(),
                expected_data: json!({"Article": [{
                    "content": "Los gatos caminan", "stem": m::positive(), "stop": 0.0
                }]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.patch-immutable")]
fn a_patch_cannot_add_a_fulltext_index() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Article { body: String }".into(),
                ..Default::default()
            }
            .into(),
            refused(r#"[{"op":"add","path":"/Article/FullTextIndexes","value":[{"FieldName":"body"}]}]"#).into(),
        ],
        ..Default::default()
    }
    .execute();
}
