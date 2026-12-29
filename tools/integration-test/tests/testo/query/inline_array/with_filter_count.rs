//! `_count` compares the number of slots in the list, not any of their values.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

type Action = testo::action::ActionInstance<Actions>;

fn entry(doc: Value) -> Action {
    AddDoc {
        collection: "Entry".into(),
        doc_map: Some(doc),
        ..Default::default()
    }
    .into()
}

fn matching(filter: &str, names: &[&str]) -> Action {
    let rows: Vec<_> = names.iter().map(|name| json!({ "name": name })).collect();
    Request {
        request: format!(
            "query {{ Entry(filter: {{{filter}}}, order: {{name: ASC}}) {{ name }} }}"
        )
        .into(),
        expected_data: json!({ "Entry": rows }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.query.inline_array.filter.count")]
fn count_compares_the_length_of_a_scalar_list() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Entry { name: String tags: [String!] }".into(),
                ..Default::default()
            }
            .into(),
            entry(json!({ "name": "A", "tags": ["x", "y"] })),
            entry(json!({ "name": "B", "tags": [] })),
            entry(json!({ "name": "Null", "tags": null })),
            entry(json!({ "name": "Missing" })),
            matching(r#"tags: {_any: {_eq: "y"}}"#, &["A"]),
            matching("tags: {_count: {_eq: 2}}", &["A"]),
            matching("tags: {_count: {_gt: 0}}", &["A"]),
            matching("tags: {_count: {_eq: 0}}", &["B"]),
            matching("tags: {_count: {_lt: 1}}", &["B"]),
            matching("tags: {_count: {_eq: 3}}", &[]),
            matching("tags: {_count: {_gt: 0, _lt: 2}}", &[]),
            matching("tags: {_count: {_neq: 0}}", &["A"]),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.inline_array.filter.count")]
fn indexed_count_includes_null_elements_but_not_null_lists() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Entry { name: String scores: [Int] @index }".into(),
                ..Default::default()
            }
            .into(),
            entry(json!({ "name": "Empty", "scores": [] })),
            entry(json!({ "name": "Null", "scores": null })),
            entry(json!({ "name": "Pair", "scores": [null, 7] })),
            entry(json!({ "name": "Repeated", "scores": [9, 9] })),
            entry(json!({ "name": "Single", "scores": [7] })),
            matching("scores: {_any: {_eq: 7}}", &["Pair", "Single"]),
            matching("scores: {_count: {_eq: 0}}", &["Empty"]),
            matching("scores: {_count: {_eq: 2}}", &["Pair", "Repeated"]),
            matching("scores: {_count: {_in: [0, 1]}}", &["Empty", "Single"]),
            matching("scores: {_count: {_nin: [0, 2]}}", &["Single"]),
            matching("scores: {_any: {_eq: 7}, _count: {_geq: 2}}", &["Pair"]),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.inline_array.filter.count")]
fn relation_aggregate_reads_the_count_property() {
    let mut actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Author { name: String published: [Book] }
                  type Book { metadata: JSON author: Author }"
                .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({"name": "Ada"})),
            common: Common {
                capture: captures([("author", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for count in [7, 8] {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"_authorID": m::r("author"), "metadata": {"_count": count}})),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: r#"query { Author {
                COUNT(published: {filter: {metadata: {_count: {_eq: 7}}}})
                unmatched: COUNT(published: {filter: {metadata: {_count: {_eq: 2}}}})
            } }"#
                .into(),
            expected_data: json!({"Author": [{"COUNT": 1, "unmatched": 0}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}
