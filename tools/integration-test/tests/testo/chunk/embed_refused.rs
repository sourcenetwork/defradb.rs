//! Texts the model refuses and vectors that can't be stored hold up no other
//! chunk, and what the model says stays out of the status
//! (`defra.chunk.embed.deferred.refused_text` and its siblings).

use integration_test::actions::{Actions, EmbeddingModel};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, chunks_have_vectors_but, embedding_status_within, model_embedded,
    paragraph, vectors_written,
};
use super::support::add_article;

const REFUSED: &str = "embedding provider returned 400 Bad Request";

/// How long a drain that nothing holds up may take, on a busy machine.
const PROMPT_MILLIS: u64 = 15_000;

fn model(refuses: &str, shortens: &[&str]) -> Vec<Actions> {
    let mut actions = vec![model_embedded(&[])];
    if !refuses.is_empty() {
        actions.push(
            EmbeddingModel {
                refuses: Some(refuses.into()),
                ..Default::default()
            }
            .into(),
        );
    }
    for part in shortens {
        actions.push(
            EmbeddingModel {
                shortens: Some((*part).into()),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(add_embedded_collection(None));
    actions
}

/// `count` paragraphs about `topic` numbered from `first`, as chunks.
fn about(first: usize, count: usize, topic: &str) -> Vec<String> {
    (first..first + count)
        .map(|i| paragraph(i, topic, false))
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.refused_first")]
fn more_refused_texts_than_a_page_hold_up_no_chunk_behind_them() {
    let mut chunks = about(0, 300, "rivers");
    chunks.push(paragraph(300, "music", true));
    let later = paragraph(301, "engines", true);
    let failing = json!({ "pending": 300, "failing": 300, "error": REFUSED });
    let mut all = chunks.clone();
    all.push(later.clone());
    let mut actions = model("rivers", &[]);
    actions.extend([
        add_article(&chunks.concat(), "article"),
        embedding_status_within(failing.clone(), 60_000, None),
        chunks_have_vectors_but(&chunks, &["rivers"]),
        add_article(&later, "later"),
        embedding_status_within(failing, PROMPT_MILLIS, None),
        chunks_have_vectors_but(&all, &["rivers"]),
        EmbeddingModel {
            refuses: Some(String::new()),
            ..Default::default()
        }
        .into(),
        vectors_written(None),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.refused_among")]
fn refused_texts_among_others_are_found_without_waiting_for_retries() {
    let mut chunks = about(0, 40, "rivers");
    for at in [0, 9, 10, 33, 39] {
        chunks[at] = paragraph(at, "engines", false);
    }
    chunks.push(paragraph(40, "music", true));
    let mut actions = model("engines", &[]);
    actions.extend([
        add_article(&chunks.concat(), "article"),
        embedding_status_within(
            json!({ "pending": 5, "failing": 5, "error": REFUSED }),
            3_000,
            None,
        ),
        chunks_have_vectors_but(&chunks, &["engines"]),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.wrong_length")]
fn several_vectors_of_the_wrong_length_hold_up_no_other_chunk() {
    let chunks = vec![
        paragraph(0, "rivers", false),
        paragraph(1, "engines", false),
        paragraph(2, "lakes", false),
        paragraph(3, "music", true),
    ];
    let mut actions = model("", &["rivers", "engines", "lakes"]);
    actions.extend([
        add_article(&chunks.concat(), "article"),
        embedding_status_within(
            json!({
                "pending": 3,
                "failing": 3,
                "error": m::substring("expects 3 dimensions, got 2"),
            }),
            PROMPT_MILLIS,
            None,
        ),
        chunks_have_vectors_but(&chunks, &["rivers", "engines", "lakes"]),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.error_text")]
fn the_status_shows_the_kind_of_failure_and_nothing_the_model_wrote() {
    let chunks = [paragraph(0, "rivers", true)];
    let mut actions = model("rivers", &[]);
    actions.extend([
        add_article(&chunks.concat(), "article"),
        embedding_status_within(
            json!({ "pending": 1, "failing": 1, "error": REFUSED }),
            PROMPT_MILLIS,
            None,
        ),
    ]);
    TestCase::from_actions(actions).execute();
}
