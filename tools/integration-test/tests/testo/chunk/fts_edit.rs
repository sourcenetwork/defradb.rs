//! An edit re-indexes the chunks it changes and leaves the others
//! (`defra.chunk.fts.edit`).

use integration_test::actions::{Actions, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::paragraph;
use super::fts_support::{add_article_captured, add_indexed_collection, indexed_schema};
use super::support::CHUNKS;

const PARAGRAPHS: usize = 40;
const EDITED: usize = 20;

/// [`PARAGRAPHS`] paragraphs, the one at [`EDITED`] about `verb`.
fn book(verb: &str) -> String {
    (0..PARAGRAPHS)
        .map(|i| {
            let topic = if i == EDITED { verb } else { "idle" };
            paragraph(i, topic, i + 1 == PARAGRAPHS)
        })
        .collect()
}

/// The chunk holding paragraph [`EDITED`], and every other one.
fn read_chunks(common: Common, expected: serde_json::Value) -> Actions {
    Request {
        request: format!(
            r#"query {{
                target: {CHUNKS}(filter: {{text: {{_like: "%Paragraph {EDITED} %"}}}}) {{ _docID }}
                others: {CHUNKS}(filter: {{_not: {{text: {{_like: "%Paragraph {EDITED} %"}}}}}}) {{ _docID }}
            }}"#
        )
        .into(),
        expected_data: expected,
        common,
        ..Default::default()
    }
    .into()
}

/// The passages whose score for `term` is above zero, with that score.
fn scoring_passages(term: &str, expected: serde_json::Value) -> Actions {
    Request {
        request: format!(
            r#"query {{ {CHUNKS}(filter: {{_alias: {{score: {{_gt: 0}}}}}}) {{
                text
                score: BM25(query: "{term}", fields: ["text"])
            }} }}"#
        )
        .into(),
        expected_data: json!({ CHUNKS: expected }),
        common: Common {
            unordered_documents: vec![format!("/data/{CHUNKS}")],
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn one_passage(verb: &str) -> serde_json::Value {
    json!([{
        "text": paragraph(EDITED, verb, EDITED + 1 == PARAGRAPHS),
        "score": m::positive(),
    }])
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.edit")]
fn editing_one_paragraph_reindexes_only_its_chunk() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_captured(&book("talks"), "article"),
        read_chunks(
            Common {
                capture: captures([("others_before", "/data/others")]),
                ..Default::default()
            },
            json!({ "target": [{ "_docID": m::unique("ids") }], "others": m::nonempty() }),
        ),
        scoring_passages("talks", one_passage("talks")),
        UpdateDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            doc_map: json!({ "body": book("walks") }),
            ..Default::default()
        }
        .into(),
        scoring_passages("talks", json!([])),
        scoring_passages("walks", one_passage("walks")),
        read_chunks(
            Common {
                unordered: vec!["/data/others".into()],
                ..Default::default()
            },
            json!({
                "target": [{ "_docID": m::unique("ids") }],
                "others": m::r("others_before"),
            }),
        ),
    ])
    .execute();
}
