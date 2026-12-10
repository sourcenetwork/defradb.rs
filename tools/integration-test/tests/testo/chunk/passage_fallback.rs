//! A page the chunk index can't fill falls back to every chunk, and only such
//! a page shows a chunk the index doesn't hold (`defra.chunk.passage.fallback`,
//! `defra.chunk.passage.not_indexed`).

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::embed_support::{model_embedded, paragraph, vectors_written};
use super::passage_support::{add_exact_collection, explained_passages, passages};
use super::rank_support::{add_article_about, score, CHUNK_FIELDS, CHUNK_VECTOR_INDEX};

#[test]
#[mantra_macros::req_test("defra.chunk.passage.fallback")]
fn an_index_that_cannot_fill_the_page_falls_back_to_every_chunk() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_exact_collection(None, None),
        add_article_about("late", &["music", "rivers"], None),
        add_article_about("half", &["rivers and engines"], None),
        vectors_written(None),
        passages(
            ", limit: 5",
            "text",
            json!([
                { "text": paragraph(1, "rivers", true), "sim": score([1.0, 0.0, 0.0]) },
                { "text": paragraph(0, "rivers and engines", true), "sim": score([1.0, 1.0, 0.0]) },
                { "text": paragraph(0, "music", false), "sim": score([0.0, 0.0, 1.0]) },
            ]),
        )
        .into(),
        // The index names its three chunks, two short of the page, and then each is read again.
        explained_passages(
            ", limit: 5",
            "text",
            json!({
                "iterations": 4,
                "docFetches": 6,
                "fieldFetches": 6 * CHUNK_FIELDS,
                "indexFetches": 1,
                "vectorIndex": CHUNK_VECTOR_INDEX,
                "fallback": "ranOut",
            }),
            None,
        ),
    ])
    .execute();
}

/// The topics of three chunks or documents, in write order. Only gardens has a zero vector.
const TOPICS: [&str; 3] = ["gardens", "rivers", "engines"];

/// The topics each page shows, with their similarity to rivers: the unlimited
/// query, a page the index fills and one it can't.
fn pages() -> [(&'static str, Vec<(&'static str, f64)>); 3] {
    [
        (
            "",
            vec![("rivers", 1.0), ("gardens", 0.0), ("engines", 0.0)],
        ),
        (", limit: 2", vec![("rivers", 1.0), ("engines", 0.0)]),
        (
            ", limit: 3",
            vec![("rivers", 1.0), ("gardens", 0.0), ("engines", 0.0)],
        ),
    ]
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.not_indexed")]
fn a_chunk_the_index_does_not_hold_fills_only_a_short_page() {
    let mut actions = vec![model_embedded(&[]), add_exact_collection(None, None)];
    actions.extend(TOPICS.map(|topic| add_article_about(topic, &[topic], None)));
    actions.push(vectors_written(None));
    for (arguments, rows) in pages() {
        let rows: Vec<Value> = rows
            .into_iter()
            .map(|(topic, sim)| json!({ "source": { "title": topic }, "sim": sim }))
            .collect();
        actions.push(passages(arguments, "source { title }", json!(rows)).into());
    }
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.not_indexed")]
fn a_single_vector_field_shows_unindexed_documents_the_same_way() {
    let mut actions = vec![AddCollection {
        sdl: r#"type Note {
            title: String
            v: [Float32!] @index(vector: {dimensions: 3, flat: {metric: COSINE}})
        }"#
        .into(),
        ..Default::default()
    }
    .into()];
    actions.extend(TOPICS.map(|topic| {
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({
                "title": topic,
                "v": integration_test::actions::embedding_of(topic),
            })),
            ..Default::default()
        }
        .into()
    }));
    for (arguments, mut rows) in pages() {
        // Among equal scores a document scan lists the ones its index returned first.
        if arguments == ", limit: 3" {
            rows.swap(1, 2);
        }
        let rows: Vec<Value> = rows
            .into_iter()
            .map(|(topic, sim)| json!({ "title": topic, "sim": sim }))
            .collect();
        actions.push(
            Request {
                request: format!(
                    "query {{ Note(order: {{_alias: {{sim: DESC}}}}{arguments}) {{
                        title sim: SIMILARITY(v: {{vector: [1, 0, 0]}})
                    }} }}"
                )
                .into(),
                expected_data: json!({ "Note": rows }),
                ..Default::default()
            }
            .into(),
        );
    }
    let mut case = TestCase::from_actions(actions);
    // Go has no flat vector index.
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}
