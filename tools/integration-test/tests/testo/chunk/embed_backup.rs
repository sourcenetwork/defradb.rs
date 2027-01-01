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
use super::support::{add_article_on, body, chunk_texts_are, on, update_article_on};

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
