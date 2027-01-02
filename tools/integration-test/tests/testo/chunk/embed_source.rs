use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{NewIndex, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, model_embedded, paragraph, source_scan, vectors_written,
};
use super::rank_support::{add_article, add_article_about, score, CHUNK_FIELDS};
use super::support::CHUNKS;

#[test]
#[mantra_macros::req_test("defra.chunk.embed.search_source")]
fn passage_search_reads_only_chunks_of_matching_sources() {
    let mut actions = vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_about("kept", &["music", "rivers and engines"], None),
        add_article_about("elsewhere", &["rivers", "engines"], None),
        add_article_about("kept", &["rivers"], None),
        vectors_written(None),
    ];
    let query = |title: &str, projection: &str| {
        format!(
            r#"{{ {CHUNKS}(filter: {{source: {{title: {{_eq: "{title}"}}}}}}, order: {{_alias: {{sim: DESC}}}}, limit: 2) {{
                text sim: SIMILARITY(body_v: {{vector: [1, 0, 0]}}) {projection}
            }} }}"#
        )
    };
    let explain = |title, projection, directives, doc_fetches, index_fetches| Request {
        request: format!(
            "query @explain(type: execute){directives} {}",
            query(title, projection)
        )
        .into(),
        expected_data: source_scan(doc_fetches, doc_fetches * CHUNK_FIELDS, index_fetches),
        ..Default::default()
    };
    for indexed in [false, true] {
        if indexed {
            actions.push(
                NewIndex {
                    collection: "Article".into(),
                    index: IndexSpec {
                        fields: vec![IndexField {
                            name: "title".into(),
                            descending: false,
                        }],
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .into(),
            );
        } else {
            actions.push(explain("kept", "", " @exhaustive", 5, 0).into());
        }
        for projection in ["", "source { title }"] {
            let mut expected = json!([
                {"text": paragraph(0, "rivers", true), "sim": score([1.0, 0.0, 0.0])},
                {"text": paragraph(1, "rivers and engines", true), "sim": score([1.0, 1.0, 0.0])}
            ]);
            if !projection.is_empty() {
                for row in expected.as_array_mut().unwrap() {
                    row["source"] = json!({"title": "kept"});
                }
            }
            actions.push(
                Request {
                    request: query("kept", projection).into(),
                    expected_data: json!({CHUNKS: expected}),
                    expected_extensions: json!(m::object(json!({
                        "warnings": [m::object(json!({
                            "code": "VECTOR_INDEX_UNUSED",
                            "detail": {"field": "body_v", "reason": "filter"},
                            "message": m::nonempty_string()
                        }))]
                    }))),
                    ..Default::default()
                }
                .into(),
            );
            actions.push(explain("kept", projection, "", 3, 3).into());
            actions.push(explain("absent", projection, "", 0, 0).into());
        }
    }
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.search_source")]
fn passage_search_keeps_storage_order_for_tied_sources() {
    let mut actions = vec![model_embedded(&[]), add_embedded_collection(None)];
    for i in 0..6 {
        actions.push(add_article(
            json!({"title": "kept", "body": paragraph(i, "rivers", true)}),
            None,
            None,
        ));
    }
    actions.push(vectors_written(None));

    let query = |filter: &str| {
        format!(
            r#"{{ {CHUNKS}({filter}order: {{_alias: {{sim: DESC}}}}, limit: 6) {{
                _docID text sim: SIMILARITY(body_v: {{vector: [1, 0, 0]}}) source {{ title }}
            }} }}"#
        )
    };
    actions.push(
        Request {
            request: query("").into(),
            expected_data: json!({CHUNKS: m::nonempty()}),
            common: Common {
                capture: captures([("ordered", &format!("/data/{CHUNKS}"))]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: query(r#"filter: {source: {title: {_eq: "kept"}}}, "#).into(),
            expected_data: json!({CHUNKS: m::r("ordered")}),
            ..Default::default()
        }
        .into(),
    );

    TestCase::from_actions(actions).execute();
}
