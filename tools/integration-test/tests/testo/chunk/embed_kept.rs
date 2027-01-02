//! A local write that keeps a chunk another node wrote owes it a vector when
//! it has none (`defra.chunk.embed.deferred.kept`).

use integration_test::actions::{Actions, Close, TxnBegin, TxnCommit};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::embed_failure::{model_answers, model_fails, MODEL_FAILED};
use super::embed_support::{
    chunks_have_no_vectors, chunks_have_vectors, chunks_of, embedded_schema, embedding_status,
    embedding_status_becomes, model_embedded, model_holds, paragraph, vectors_written,
};
use super::support::{
    add_article_on, body, eventually, in_txn, on, replicated_pair_with, update_article_on, CHUNKS,
};

fn pending(pending: usize) -> Value {
    json!({ "pending": pending, "failing": 0 })
}

/// Every chunk owed on `node` fails, as the model does.
fn failing(owed: usize, node: &str) -> Actions {
    embedding_status_becomes(
        json!({ "pending": owed, "failing": owed, "error": MODEL_FAILED }),
        Some(node),
    )
}

/// `db1` holds the chunks of `db0`'s article, none with a vector, and `db0` is gone.
fn chunks_whose_writer_is_gone(chunks: &[String]) -> Vec<Actions> {
    let mut actions = vec![model_embedded(&[])];
    actions.extend(replicated_pair_with(
        embedded_schema(None),
        &["Article", CHUNKS],
    ));
    actions.extend([
        model_fails().into(),
        add_article_on(&body(2, "rivers"), "article", Some("db0")),
        eventually(chunks_have_no_vectors(chunks, Some("db1"))),
        embedding_status(pending(0), Some("db1")),
        failing(2, "db0"),
        Close {
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

fn run(actions: Vec<Actions>) {
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    // Replicating chunks is defradb.rs only.
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn an_edit_owes_the_vectors_of_the_chunks_it_keeps() {
    let old = chunks_of(2, "rivers");
    let new = vec![paragraph(7, "music", false), old[0].clone(), old[1].clone()];
    let mut actions = chunks_whose_writer_is_gone(&old);
    actions.extend([
        update_article_on("article", &new.concat(), Some("db1")),
        failing(3, "db1"),
        // A second edit owes nothing twice.
        update_article_on("article", &old.concat(), Some("db1")),
        update_article_on("article", &new.concat(), Some("db1")),
        failing(3, "db1"),
        model_answers().into(),
        vectors_written(Some("db1")),
        chunks_have_vectors(&new, Some("db1")),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn an_edit_in_a_transaction_owes_the_vectors_of_the_chunks_it_keeps() {
    let old = chunks_of(2, "rivers");
    let new = vec![paragraph(7, "music", false), old[0].clone(), old[1].clone()];
    let mut actions = chunks_whose_writer_is_gone(&old);
    actions.extend([
        TxnBegin {
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        in_txn(update_article_on("article", &new.concat(), Some("db1")), 0),
        embedding_status(pending(0), Some("db1")),
        TxnCommit {
            txn: 0,
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        failing(3, "db1"),
        model_answers().into(),
        vectors_written(Some("db1")),
        chunks_have_vectors(&new, Some("db1")),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn a_merge_owes_the_chunks_it_keeps_nothing() {
    let chunks = chunks_of(3, "rivers");
    let shorter = chunks_of(2, "rivers");
    let mut actions = vec![model_embedded(&[])];
    actions.extend(replicated_pair_with(
        embedded_schema(None),
        &["Article", CHUNKS],
    ));
    actions.extend([
        model_holds(true),
        add_article_on(&body(3, "rivers"), "article", Some("db0")),
        eventually(chunks_have_no_vectors(&chunks, Some("db1"))),
        update_article_on("article", &body(2, "rivers"), Some("db0")),
        eventually(chunks_have_no_vectors(&shorter, Some("db1"))),
        embedding_status(pending(0), Some("db1")),
        model_holds(false),
    ]);
    run(actions);
}
