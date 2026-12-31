//! A block backup holds the chunk collection with its vectors, and an
//! import brings them back without the model (`defra.chunk.embed.backup`).

use integration_test::actions::{
    Actions, AddCollection, DamageBackup, ExportBackup, ImportBackup, NewNode, ReadBackup, Request,
    WaitForBlocks,
};
use integration_test::m;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_failure::model_fails;
use super::embed_support::{
    chunks_have_vectors, chunks_of, embedded_schema, embedding_input, model_embedded,
    vectors_written,
};
use super::support::{add_article_on, body, chunk_texts_are, on, update_article_on, CHUNKS};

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
        vectors_written(Some("db0")),
        model_embedded(&inputs),
    ]);
    actions
}

/// The chunk IDs on `node`, in text order, captured as `chunk0`, `chunk1`, ...
fn capture_chunk_ids(node: &str) -> Actions {
    Request {
        request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID }} }}").into(),
        common: Common {
            node: Some(node.into()),
            capture: (0..PARAGRAPHS)
                .map(|i| (format!("chunk{i}"), format!("/data/{CHUNKS}/{i}/_docID")))
                .collect(),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The chunks `node` holds under the IDs captured as `chunk0`, `chunk1`, ...,
/// in text order: each keeps its text when it kept its `_docID`.
fn same_chunk_ids(node: &str, chunks: &[String]) -> Actions {
    let mut parts = vec![Text::from(format!(
        "query {{ {CHUNKS}(order: {{text: ASC}}, docID: ["
    ))];
    for i in 0..PARAGRAPHS {
        parts.push(Text::from("\""));
        parts.push(Text::reference(&format!("chunk{i}")));
        parts.push(Text::from("\","));
    }
    parts.push(Text::from("]) { text } }"));
    let mut sorted = chunks.to_vec();
    sorted.sort();
    let expected: Vec<serde_json::Value> =
        sorted.iter().map(|text| json!({ "text": text })).collect();
    Request {
        request: Text::concat(parts),
        expected_data: json!({ CHUNKS: expected }),
        common: on(Some(node)),
        ..Default::default()
    }
    .into()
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

/// An article's backup imported into another node brings its chunks with
/// their vectors: the import asks no model, so it lands while the model
/// fails every request.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.backup")]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn importing_an_articles_backup_brings_its_chunk_vectors_without_the_model() {
    let chunks = chunks_of(PARAGRAPHS, "rivers");
    let mut actions = an_article();
    actions.extend([
        ExportBackup {
            collections: vec!["Article".into()],
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        model_fails().into(),
        ImportBackup {
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Article { title } }".into(),
            expected_data: json!({ "Article": [{ "title": "t" }] }),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        chunks_have_vectors(&chunks, Some("db1")),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.execute();
}

/// An article's body changed to another topic and back before the export: the
/// article keeps its `_docID`, and its chunks name the commit that changed it
/// back. The import brings them back under the same `_docID`.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.backup")]
fn importing_an_edited_articles_backup_keeps_its_chunk_ids() {
    let chunks = chunks_of(PARAGRAPHS, "rivers");
    let lakes: Vec<String> = chunks_of(PARAGRAPHS, "lakes")
        .iter()
        .map(|chunk| embedding_input(chunk))
        .collect();
    let mut actions = an_article();
    actions.extend([
        vectors_written(Some("db0")),
        update_article_on("article", &body(PARAGRAPHS, "lakes"), Some("db0")),
        vectors_written(Some("db0")),
        model_embedded(&lakes),
        // The node's embedding cache answers the texts it embedded before.
        update_article_on("article", &body(PARAGRAPHS, "rivers"), Some("db0")),
        vectors_written(Some("db0")),
        model_embedded(&[]),
        capture_chunk_ids("db0"),
        ExportBackup {
            collections: vec!["Article".into()],
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        model_fails().into(),
        ImportBackup {
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        chunks_have_vectors(&chunks, Some("db1")),
        same_chunk_ids("db1", &chunks),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.execute();
}

/// An article whose body changed has chunks its old body made and its new
/// one deleted: the chunks' deletes come at the file's end, after every
/// document, so the import merges each when it arrives, after the article's
/// last commit merged. The importing node holds the new body's chunks only.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn an_articles_backup_brings_back_the_chunks_its_body_deleted_as_deleted() {
    let (old, new) = (body(3, "rivers"), body(2, "lakes"));
    let mut actions = Vec::new();
    for node in ["db0", "db1"] {
        actions.extend([
            NewNode {
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: super::support::SCHEMA.into(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions.extend([
        add_article_on(&old, "article", Some("db0")),
        update_article_on("article", &new, Some("db0")),
        ExportBackup {
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            expected_data: json!({}),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        chunk_texts_are(&[&new], Some("db1")),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[
        integration_test::ClientType::InProcess,
        integration_test::ClientType::RustHttp,
        integration_test::ClientType::Cli,
    ]);
    case.without_db = true;
    case.execute();
}

/// The chunks' deletes close the last document's span, so a block the file
/// holds after them is held with no span open: the import still stores it
/// before it records the backup as imported.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn a_block_after_the_chunk_deletes_is_stored_before_the_import_is_recorded() {
    let (old, new) = (body(3, "rivers"), body(2, "lakes"));
    let mut actions = Vec::new();
    for node in ["db0", "db1"] {
        actions.extend([
            NewNode {
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: super::support::SCHEMA.into(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions.extend([
        add_article_on(&old, "article", Some("db0")),
        update_article_on("article", &new, Some("db0")),
        ExportBackup {
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        DamageBackup {
            late_block: true,
            ..Default::default()
        }
        .into(),
        ImportBackup {
            expected_data: json!({}),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        WaitForBlocks {
            cids: vec![Text::reference("lateBlock")],
            expected_data: json!({}),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[integration_test::ClientType::InProcess]);
    case.without_db = true;
    case.execute();
}
