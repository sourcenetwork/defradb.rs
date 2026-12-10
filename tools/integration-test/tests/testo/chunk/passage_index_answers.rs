//! The vector index answers a page of passages (`defra.chunk.passage.index_answers`,
//! `defra.chunk.passage.source`, `defra.chunk.passage.offset`,
//! `defra.chunk.passage.order_ties`).

use integration_test::actions::{Actions, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::embed_support::{model_embedded, paragraph, vectors_written};
use super::passage_support::{add_exact_collection, explained_passages, passages, SIM};
use super::rank_support::{add_article_about, score, CHUNK_FIELDS, CHUNK_VECTOR_INDEX};
use super::support::CHUNKS;

/// The music paragraphs after the long article's one about rivers.
const MUSIC_PARAGRAPHS: usize = 40;

fn long_and_half() -> Vec<Actions> {
    let topics: Vec<&str> = std::iter::once("rivers")
        .chain(std::iter::repeat_n("music", MUSIC_PARAGRAPHS))
        .collect();
    vec![
        model_embedded(&[]),
        add_exact_collection(None, None),
        add_article_about("long", &topics, None),
        add_article_about("half", &["rivers and engines"], None),
    ]
}

fn rivers() -> String {
    paragraph(0, "rivers", false)
}

fn half() -> String {
    paragraph(0, "rivers and engines", true)
}

/// A scan that reads the index once and two chunks, and hands up both.
fn two_chunks() -> Value {
    json!({
        "iterations": 3,
        "docFetches": 2,
        "fieldFetches": 2 * CHUNK_FIELDS,
        "indexFetches": 1,
        "vectorIndex": CHUNK_VECTOR_INDEX,
    })
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.index_answers")]
fn a_page_reads_only_the_chunks_the_index_returned() {
    let mut actions = long_and_half();
    actions.push(vectors_written(None));
    actions.extend([
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: {{_alias: {{near: DESC}}}}, limit: 2) {{
                    text near: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
                }} }}"
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                { "text": rivers(), "near": score([1.0, 0.0, 0.0]) },
                { "text": half(), "near": score([1.0, 1.0, 0.0]) },
            ] }),
            ..Default::default()
        }
        .into(),
        explained_passages(", limit: 2", "text", two_chunks(), None),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.source")]
fn a_passage_shows_its_article() {
    let mut actions = long_and_half();
    actions.push(vectors_written(None));
    actions.extend([
        passages(
            ", limit: 2",
            "text source { title }",
            json!([
                { "text": rivers(), "source": { "title": "long" }, "sim": score([1.0, 0.0, 0.0]) },
                { "text": half(), "source": { "title": "half" }, "sim": score([1.0, 1.0, 0.0]) },
            ]),
        )
        .into(),
        explained_passages(", limit: 2", "text source { title }", two_chunks(), None),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.offset")]
fn an_offset_skips_the_nearest_passages() {
    let mut actions = long_and_half();
    actions.push(vectors_written(None));
    actions.extend([
        passages(
            ", limit: 1, offset: 1",
            "text",
            json!([{ "text": half(), "sim": score([1.0, 1.0, 0.0]) }]),
        )
        .into(),
        explained_passages(", limit: 1, offset: 1", "text", two_chunks(), None),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.order_ties")]
fn equal_scores_keep_the_order_of_the_unlimited_query() {
    let place = |i: usize| json!({ "_docID": m::same(format!("place{i}").as_str()), "sim": 1.0 });
    let places = |range: std::ops::Range<usize>| range.map(place).collect::<Vec<_>>();
    let order = "order: {_alias: {sim: DESC}}";
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_exact_collection(None, None),
        add_article_about("one", &["rivers"; 4], None),
        add_article_about("two", &["rivers"; 4], None),
        vectors_written(None),
        Request {
            request: format!(
                "query {{
                    all: {CHUNKS}({order}) {{ _docID {SIM} }}
                    first: {CHUNKS}({order}, limit: 5) {{ _docID {SIM} }}
                    later: {CHUNKS}({order}, limit: 2, offset: 3) {{ _docID {SIM} }}
                }}"
            )
            .into(),
            expected_data: json!({
                "all": places(0..8),
                "first": places(0..5),
                "later": places(3..5),
            }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
