//! A block backup holds the chunk collection with its vectors
//! (`defra.chunk.embed.backup`). A JSON backup without them embeds the chunks
//! again on import, and a failing model fails that import
//! (`defra.chunk.embed.backup_reembeds`).

use integration_test::actions::{
    Actions, AddCollection, ExportBackup, ImportBackup, NewNode, ReadBackup, Request,
};
use integration_test::m;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_failure::{model_fails, MODEL_FAILED};
use super::embed_support::{
    chunks_have_vectors, chunks_of, embedded_schema, embedding_input, model_embedded,
};
use super::support::{add_article_on, body, no_chunks, on};

const PARAGRAPHS: usize = 3;

/// Two nodes with the embedded schema and an article on `db0`.
fn an_article() -> Vec<Actions> {
    let chunks = chunks_of(PARAGRAPHS, "rivers");
    let inputs: Vec<String> = chunks.iter().map(|chunk| embedding_input(chunk)).collect();
    let mut actions = vec![model_embedded(&[])];
    for node in ["db0", "db1"] {
        actions.push(
            // A networked node keeps its own embedding cache, so db1 can't reuse db0's vectors.
            NewNode {
                network: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: embedded_schema(None),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        add_article_on(&body(PARAGRAPHS, "rivers"), "article", Some("db0")),
        model_embedded(&inputs),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.backup")]
fn a_backup_of_an_article_holds_its_chunks() {
    let mut actions = an_article();
    actions.extend([
        chunks_have_vectors(&chunks_of(PARAGRAPHS, "rivers"), Some("db0")),
        ExportBackup {
            collections: vec!["Article".into()],
            expected_data: json!({
                "kind": "full",
                "collections": ["Article"],
                "holds": m::unordered(json!([
                    { "name": "Article", "documents": 1 },
                    { "name": "Article__body_chunk", "documents": PARAGRAPHS },
                ])),
            }),
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // The chunks' documents link their vectors: the file holds them.
        ReadBackup {
            expected_data: m::object(json!({
                "fields": m::object(json!({
                    "Article__body_chunk": m::contains(json!(["body_v", "text"])),
                })),
            })),
            ..Default::default()
        }
        .into(),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.execute();
}

/// A backup of one article with no chunk vectors, as a file from before
/// backups kept them.
fn backup_without_vectors() -> Text {
    let file = json!({ "Article": [{ "title": "t", "body": body(PARAGRAPHS, "rivers") }] });
    Text::from(file.to_string())
}

fn import_without_vectors(expected_error: Option<&str>) -> Actions {
    ImportBackup {
        import_content: backup_without_vectors(),
        expected_error: expected_error.map(str::to_owned),
        common: on(Some("db1")),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.backup_reembeds")]
fn importing_a_backup_without_vectors_embeds_the_chunks_again() {
    let chunks = chunks_of(PARAGRAPHS, "rivers");
    let inputs: Vec<String> = chunks.iter().map(|chunk| embedding_input(chunk)).collect();
    let mut actions = an_article();
    actions.extend([
        import_without_vectors(None),
        model_embedded(&inputs),
        chunks_have_vectors(&chunks, Some("db1")),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.backup_reembeds")]
fn importing_a_backup_without_vectors_while_the_model_fails_reports_it() {
    let mut actions = an_article();
    actions.extend([
        model_fails().into(),
        import_without_vectors(Some(MODEL_FAILED)),
        Request {
            request: "query { Article { _docID } }".into(),
            expected_data: json!({ "Article": [] }),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        no_chunks(Some("db1")),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.execute();
}
