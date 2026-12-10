//! A passage search the vector index cannot answer scores every chunk and says
//! why (`defra.chunk.passage.unrouted`).

use integration_test::actions::{Actions, AddDoc, Request};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::embed_support::{model_embedded, vectors_written};
use super::passage_support::{add_exact_collection, index_unused, SIM};
use super::rank_support::{add_article_about, body_about, score};
use super::support::CHUNKS;

/// The chunks under `arguments`, which no index answered, for `reason`.
fn unrouted(arguments: Text, expected: &[&str], reason: &str) -> Actions {
    let row = |topic: &&str| match *topic {
        "rivers" => json!({ "source": { "title": "rivers" }, "sim": score([1.0, 0.0, 0.0]) }),
        other => json!({ "source": { "title": other }, "sim": score([0.0, 1.0, 0.0]) }),
    };
    let rows: Vec<Value> = expected.iter().map(row).collect();
    Request {
        request: Text::concat([
            Text::from(format!("query {{ {CHUNKS}(")),
            arguments,
            Text::from(format!(") {{ source {{ title }} {SIM} }} }}")),
        ]),
        expected_data: json!({ CHUNKS: rows }),
        expected_extensions: index_unused(reason),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.unrouted")]
fn other_passage_queries_score_every_chunk_and_say_why() {
    const BEST: &str = "order: {_alias: {sim: DESC}}";
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_exact_collection(None, None),
        add_article_about("rivers", &["rivers"], None),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "engines", "body": body_about(&["engines"]) })),
            ..Default::default()
        }
        .into(),
        vectors_written(None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(filter: {{text: {{_like: "%engines%"}}}}) {{ _docID }} }}"#
            )
            .into(),
            common: Common {
                capture: captures([("engines", &format!("/data/{CHUNKS}/0/_docID"))]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        unrouted(
            format!(r#"{BEST}, limit: 1, filter: {{text: {{_like: "%engines%"}}}}"#).into(),
            &["engines"],
            "filter",
        ),
        unrouted(
            Text::concat([
                Text::from(format!(r#"{BEST}, limit: 1, docID: [""#)),
                Text::reference("engines"),
                Text::from(r#""]"#),
            ]),
            &["engines"],
            "filter",
        ),
        unrouted(BEST.into(), &["rivers", "engines"], "noLimit"),
        unrouted(
            "order: {_alias: {sim: ASC}}, limit: 1".into(),
            &["engines"],
            "notOrderedBySimilarityDesc",
        ),
        unrouted(
            format!("{BEST}, limit: 1, showDeleted: true").into(),
            &["rivers"],
            "showDeleted",
        ),
    ])
    .execute();
}
