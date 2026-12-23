use integration_test::actions::{EmbeddingModel, Outcome};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, chunks_have_vectors, chunks_of, embedding_input,
    embedding_status_within, model_embedded, vectors_written,
};
use super::support::{add_article, update_article};

/// Long enough for every page of the slow model to come back.
const SLOW_EDIT_MILLIS: u64 = 300_000;

#[test]
#[mantra_macros::req_test("defra.chunk.embed.batches")]
fn a_large_edit_embeds_all_its_chunks_in_bounded_batches() {
    let initial = chunks_of(1, "music");
    let edited = chunks_of(1025, "rivers");
    let expected: Vec<_> = edited.iter().map(|chunk| embedding_input(chunk)).collect();
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article(&initial.concat(), "article"),
        vectors_written(None),
        model_embedded(&[embedding_input(&initial[0])]),
        update_article("article", &edited.concat()),
        vectors_written(None),
        EmbeddingModel {
            expected_max_batch: Some(256),
            expected_data: json!({ "embedded": expected }),
            common: Common {
                unordered: vec!["/embedded".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        chunks_have_vectors(&edited, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.batches")]
fn a_failed_call_of_a_write_embeds_no_text_twice() {
    // Entries land on requests in arrival order: the only request left in
    // flight takes all three fails, so its texts stay owed on their own.
    let initial = chunks_of(1, "music");
    let edited = chunks_of(512, "rivers");
    let expected: Vec<_> = edited.iter().map(|chunk| embedding_input(chunk)).collect();
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article(&initial.concat(), "article"),
        vectors_written(None),
        model_embedded(&[embedding_input(&initial[0])]),
        EmbeddingModel {
            outcomes: vec![Outcome::Ok, Outcome::Fail, Outcome::Fail, Outcome::Fail],
            ..Default::default()
        }
        .into(),
        update_article("article", &edited.concat()),
        vectors_written(None),
        // Each text once: a failed call answered none of its texts, after
        // the page it was asked for failed all three of its attempts.
        EmbeddingModel {
            counts_requests: true,
            expected_data: m::object(json!({
                "embedded": m::unordered(json!(expected)),
                "failedRequests": m::length(3),
            })),
            ..Default::default()
        }
        .into(),
        chunks_have_vectors(&edited, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.batches")]
fn each_window_of_a_slow_edit_gets_its_own_deadline() {
    // 13 requests of 256 at 25 s each: longer than one 75 s deadline in all.
    let initial = chunks_of(1, "music");
    let edited = chunks_of(3073, "rivers");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: [
            model_embedded(&[]),
            add_embedded_collection(None),
            add_article(&initial.concat(), "article"),
            EmbeddingModel {
                delay_ms: Some(25_000),
                ..Default::default()
            }
            .into(),
            update_article("article", &edited.concat()),
            embedding_status_within(
                json!({ "pending": 0, "failing": 0 }),
                SLOW_EDIT_MILLIS,
                None,
            ),
            chunks_have_vectors(&edited, None),
        ]
        .into_iter()
        .map(Into::into)
        .collect(),
        // Only the in-process client, so the test pays the slow model once.
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}
