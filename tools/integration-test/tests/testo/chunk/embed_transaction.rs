//! An explicit transaction's chunks are embedded once it commits
//! (`defra.chunk.embed.transaction` and its siblings).

use integration_test::actions::{Actions, AddCollection, Request, TxnBegin, TxnCommit, TxnDiscard};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, article_schema, chunks_have_vectors, chunks_of, embedding_input,
    embedding_status, model_embedded, vectors_written,
};
use super::support::{add_article, body, gql, no_chunks};

const PARAGRAPHS: usize = 3;

fn add_article_in_txn() -> Actions {
    Request {
        request: format!(
            r#"mutation {{ add_Article(input: {{title: "t", body: "{}"}}) {{ _docID }} }}"#,
            gql(&body(PARAGRAPHS, "engines"))
        )
        .into(),
        txn: Some(0),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.transaction")]
fn an_explicit_transaction_embeds_its_chunks() {
    let chunks = chunks_of(PARAGRAPHS, "engines");
    let inputs: Vec<String> = chunks.iter().map(|chunk| embedding_input(chunk)).collect();
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        TxnBegin::default().into(),
        add_article_in_txn(),
        model_embedded(&[]),
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
        vectors_written(None),
        model_embedded(&inputs),
        chunks_have_vectors(&chunks, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.transaction_discard")]
fn a_discarded_transaction_leaves_nothing_owed() {
    let later = chunks_of(1, "music");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        TxnBegin::default().into(),
        add_article_in_txn(),
        TxnDiscard {
            txn: 0,
            ..Default::default()
        }
        .into(),
        embedding_status(json!({ "pending": 0, "failing": 0 }), None),
        no_chunks(None),
        // Once a later write's chunk is embedded, the drain has been round.
        add_article(&body(1, "music"), "later"),
        vectors_written(None),
        model_embedded(&[embedding_input(&later[0])]),
        chunks_have_vectors(&later, None),
    ])
    .execute();
}

/// Adds an article for each ISBN, with one paragraph about `topic`, in the transaction.
fn add_with_isbns(isbns: &[&str], topic: &str, expected_error: Option<&str>) -> Actions {
    let inputs: Vec<String> = isbns
        .iter()
        .enumerate()
        .map(|(i, isbn)| {
            let body = gql(&body(1, topic));
            format!(r#"{{title: "{i}", isbn: "{isbn}", body: "{body}"}}"#)
        })
        .collect();
    Request {
        request: format!(
            "mutation {{ add_Article(input: [{}]) {{ _docID }} }}",
            inputs.join(", ")
        )
        .into(),
        txn: Some(0),
        expected_error: expected_error.map(str::to_owned),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.transaction_statement")]
fn a_failed_statement_leaves_nothing_owed() {
    let chunks = chunks_of(1, "engines");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        AddCollection {
            sdl: article_schema(
                None,
                "dimensions: 3",
                "isbn: String @index(unique: true)",
                "",
            ),
            ..Default::default()
        }
        .into(),
        TxnBegin::default().into(),
        add_with_isbns(&["first"], "engines", None),
        add_with_isbns(&["same", "same"], "rivers", Some("violates unique index")),
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
        vectors_written(None),
        model_embedded(&[embedding_input(&chunks[0])]),
        chunks_have_vectors(&chunks, None),
    ])
    .execute();
}
