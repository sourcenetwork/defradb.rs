use integration_test::actions::{Actions, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{add_embedded_collection, model_embedded, paragraph, vectors_written};
use super::rank_support::{add_article, body_about, score};
use super::support::CHUNKS;

#[test]
#[mantra_macros::req_test("defra.chunk.rank.grouped")]
fn grouped_similarity_limits_books_and_passages() {
    let first = ["rivers", "rivers rivers engines", "rivers engines"];
    let second = ["rivers engines music"];
    let third = ["music"];

    let article = |name: &str, topics: &[&str]| {
        add_article(
            json!({"title": name, "body": body_about(topics)}),
            None,
            Some(name),
        )
    };
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        article("third", &third),
        article("second", &second),
        article("first", &first),
        add_article(json!({"title": "empty"}), None, None),
        vectors_written(None),
        Request {
            request: format!(
                "query {{ {CHUNKS}(groupBy: [_sourceID], limit: 2) {{
                    book: _sourceID
                    passages: GROUP(limit: 2, order: {{_alias: {{score: DESC}}}}) {{
                        text score: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
                    }}
                }} }}"
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                { "book": m::r("first"), "passages": [
                    { "text": paragraph(0, first[0], false), "score": score([1.0, 0.0, 0.0]) },
                    { "text": paragraph(1, first[1], false), "score": score([2.0, 1.0, 0.0]) },
                ] },
                { "book": m::r("second"), "passages": [
                    { "text": paragraph(0, second[0], true), "score": score([1.0, 1.0, 1.0]) },
                ] },
            ] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.rank.grouped")]
fn grouped_similarity_breaks_ties_by_document_ids() {
    let topics = ["rivers", "rivers", "rivers"];
    let books = ["alpha", "beta", "gamma"].map(|title| {
        add_article(
            json!({"title": title, "body": body_about(&topics)}),
            None,
            None,
        )
    });
    let mut actions = vec![model_embedded(&[]), add_embedded_collection(None)];
    actions.extend(books);
    actions.push(vectors_written(None));
    let requests = [
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: [{{_sourceID: ASC}}, {{_docID: ASC}}], limit: 5) {{
                    _sourceID _docID
                }} }}"
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                { "_sourceID": m::nonempty_string(), "_docID": m::nonempty_string() },
                { "_sourceID": m::nonempty_string(), "_docID": m::nonempty_string() },
                { "_sourceID": m::nonempty_string(), "_docID": m::nonempty_string() },
                { "_sourceID": m::nonempty_string(), "_docID": m::nonempty_string() },
                { "_sourceID": m::nonempty_string(), "_docID": m::nonempty_string() },
            ] }),
            common: Common {
                capture: captures([
                    ("book1", &format!("/data/{CHUNKS}/0/_sourceID")),
                    ("book2", &format!("/data/{CHUNKS}/3/_sourceID")),
                    ("passage1", &format!("/data/{CHUNKS}/0/_docID")),
                    ("passage2", &format!("/data/{CHUNKS}/1/_docID")),
                    ("passage3", &format!("/data/{CHUNKS}/3/_docID")),
                    ("passage4", &format!("/data/{CHUNKS}/4/_docID")),
                ]),
                ..Default::default()
            },
            ..Default::default()
        },
        Request {
            request: format!(
                "query {{ {CHUNKS}(groupBy: [_sourceID], limit: 2) {{
                    _sourceID
                    GROUP(limit: 2, order: {{_alias: {{score: DESC}}}}) {{
                        _docID score: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
                    }}
                }} }}"
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                { "_sourceID": m::r("book1"), "GROUP": [
                    { "_docID": m::r("passage1"), "score": score([1.0, 0.0, 0.0]) },
                    { "_docID": m::r("passage2"), "score": score([1.0, 0.0, 0.0]) },
                ] },
                { "_sourceID": m::r("book2"), "GROUP": [
                    { "_docID": m::r("passage3"), "score": score([1.0, 0.0, 0.0]) },
                    { "_docID": m::r("passage4"), "score": score([1.0, 0.0, 0.0]) },
                ] },
            ] }),
            ..Default::default()
        },
    ];
    actions.extend(requests.map(Actions::from));
    TestCase::from_actions(actions).execute();
}
