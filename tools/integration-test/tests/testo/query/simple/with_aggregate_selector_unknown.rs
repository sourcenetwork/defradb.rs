//! An aggregate over a field it can't calculate, or a selector with a key its
//! input type lacks, fails validation with graphql-go's text instead of
//! returning a value. Every text was measured on Go DefraDB fae152e2.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const SDL: &str = r#"
    type Author { name: String age: Int born: DateTime scores: [Int] tags: [String] books: [Book] }
    type Book { title: String rating: Float author: Author }
"#;

/// The clients a Rust node serves, for the forms Go has no equivalent of.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn run(id: &'static str, clients: Option<&'static [ClientType]>, request: Request) {
    TestCase {
        id,
        client_types: clients,
        actions: vec![
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({
                    "name": "A",
                    "age": 30,
                    "born": "1996-01-01T00:00:00Z",
                    "scores": [1, 2],
                })),
                ..Default::default()
            }
            .into(),
            request.into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn refuses(id: &'static str, request: &str, variables: Option<Value>, error: &str) {
    run(
        id,
        None,
        Request {
            request: request.into(),
            variables,
            expected_error: Some(error.into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_average_of_a_date_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { AVG(Author: {field: born}) }",
        None,
        "Argument \"Author\" has invalid value {field: born}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found born.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_sum_of_text_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { SUM(Author: {field: name}) }",
        None,
        "Argument \"Author\" has invalid value {field: name}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found name.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_minimum_of_a_date_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { MIN(Author: {field: born}) }",
        None,
        "Argument \"Author\" has invalid value {field: born}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found born.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_maximum_of_a_date_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { MAX(Author: {field: born}) }",
        None,
        "Argument \"Author\" has invalid value {field: born}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found born.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_sum_of_a_list_of_text_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { SUM(Author: {field: tags}) }",
        None,
        "Argument \"Author\" has invalid value {field: tags}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found tags.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_sum_of_a_relation_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { SUM(Author: {field: books}) }",
        None,
        "Argument \"Author\" has invalid value {field: books}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found books.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_date_under_group_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author(groupBy: [name]) { name AVG(GROUP: {field: born}) } }",
        None,
        "Argument \"GROUP\" has invalid value {field: born}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found born.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_field_under_group_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author(groupBy: [name]) { name AVG(GROUP: {field: nope}) } }",
        None,
        "Argument \"GROUP\" has invalid value {field: nope}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found nope.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_date_under_an_inner_group_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author(groupBy: [name]) { name GROUP(groupBy: [age]) { AVG(GROUP: {field: born}) } } }",
        None,
        "Argument \"GROUP\" has invalid value {field: born}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found born.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_group_aggregate_without_a_field_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author(groupBy: [name]) { name AVG(GROUP: {}) } }",
        None,
        "Argument \"GROUP\" has invalid value {}.\nIn field \"field\": Expected \"AuthorNumericFieldsArg!\", found null.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn text_of_a_relation_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { AVG(books: {field: title}) } }",
        None,
        "Argument \"books\" has invalid value {field: title}.\nIn field \"field\": Expected type \"BookNumericFieldsArg\", found title.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_relation_aggregate_without_a_field_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { AVG(books: {}) } }",
        None,
        "Argument \"books\" has invalid value {}.\nIn field \"field\": Expected \"BookNumericFieldsArg!\", found null.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn text_of_a_relation_two_levels_down_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { books { author { SUM(books: {field: title}) } } } }",
        None,
        "Argument \"books\" has invalid value {field: title}.\nIn field \"field\": Expected type \"BookNumericFieldsArg\", found title.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_document_aggregate_of_text_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { SUM(name: {}) } }",
        None,
        "Unknown argument \"name\" on field \"SUM\" of type \"Author\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_document_aggregate_of_a_date_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { SUM(born: {}) } }",
        None,
        "Unknown argument \"born\" on field \"SUM\" of type \"Author\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_document_aggregate_of_a_list_of_text_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { SUM(tags: {}) } }",
        None,
        "Unknown argument \"tags\" on field \"SUM\" of type \"Author\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_beside_a_number_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { AVG(Author: {field: age, junk: 1}) }",
        None,
        "Argument \"Author\" has invalid value {field: age, junk: 1}.\nIn field \"junk\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn group_by_in_a_numeric_selector_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { SUM(Author: {field: age, groupBy: [name]}) }",
        None,
        "Argument \"Author\" has invalid value {field: age, groupBy: [name]}.\nIn field \"groupBy\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_for_a_list_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { SUM(scores: {junk: 1}) } }",
        None,
        "Argument \"scores\" has invalid value {junk: 1}.\nIn field \"junk\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_key_for_a_single_number_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { SUM(age: {field: x}) } }",
        None,
        "Argument \"age\" has invalid value {field: x}.\nIn field \"field\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_in_a_count_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { COUNT(Author: {junk: 1}) }",
        None,
        "Argument \"Author\" has invalid value {junk: 1}.\nIn field \"junk\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_in_a_relation_count_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { COUNT(books: {junk: 1}) } }",
        None,
        "Argument \"books\" has invalid value {junk: 1}.\nIn field \"junk\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn text_in_a_selector_variable_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query($s: Author__NumericSelector) { SUM(Author: $s) }",
        Some(json!({ "s": { "field": "name" } })),
        "Variable \"$s\" got invalid value {\"field\":\"name\"}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found \"name\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_in_a_selector_variable_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query($s: Author__NumericSelector) { SUM(Author: $s) }",
        Some(json!({ "s": { "field": "age", "junk": 1 } })),
        "Variable \"$s\" got invalid value {\"field\":\"age\",\"junk\":1}.\nIn field \"junk\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_bad_filter_and_a_bad_field_are_reported_together() {
    run(
        integration_test::scenario_id!(),
        // Go prints the keys as written, and its order of errors varies.
        Some(RUST_CLIENTS),
        Request {
            request: "query { SUM(Author: {field: name, junk: 1, filter: {zzz: {_eq: 1}}}) }".into(),
            expected_error: Some("Argument \"Author\" has invalid value {field: name, filter: {zzz: {_eq: 1}}, junk: 1}.\nIn field \"junk\": Unknown field.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found name.\nIn field \"filter\": In field \"zzz\": Unknown field.".into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn the_field_shorthand_refuses_text() {
    run(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        Request {
            request: "query { Author(groupBy: [age]) { age SUM(field: name) } }".into(),
            expected_error: Some("Argument \"field\" has invalid value name.\nExpected type \"AuthorNumericFieldsArg\", found name.".into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_quoted_number_field_is_still_accepted() {
    run(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        Request {
            request: r#"query { SUM(Author: {field: "age"}) }"#.into(),
            expected_data: json!({ "SUM": 30 }),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_aggregate_over_an_inner_number_alias_answers() {
    run(
        integration_test::scenario_id!(),
        // Go refuses it: its enum lists no alias.
        Some(RUST_CLIENTS),
        Request {
            request: "query { Author(groupBy: [name]) { name SUM(GROUP: {field: years}) GROUP { years: age } } }".into(),
            expected_data: json!({ "Author": [{ "name": "A", "SUM": 30, "GROUP": [{ "years": 30 }] }] }),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn valid_selectors_still_answer() {
    run(
        integration_test::scenario_id!(),
        None,
        Request {
            request: r#"query { Author { SUM(scores: {filter: {_gt: 1}, limit: 5}) MAX(age: {}) AVG(books: {field: rating}) COUNT(books: {filter: {title: {_eq: "x"}}}) } }"#.into(),
            expected_data: json!({ "Author": [{ "SUM": 2, "MAX": 30, "AVG": 0.0, "COUNT": 0 }] }),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_sum_of_a_list_of_numbers_across_documents_is_refused() {
    run(
        integration_test::scenario_id!(),
        // Go accepts it and answers 0.
        Some(RUST_CLIENTS),
        Request {
            request: "query { SUM(Author: {field: scores}) }".into(),
            expected_error: Some("Argument \"Author\" has invalid value {field: scores}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found scores.".into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_aggregate_name_without_that_aggregate_below_is_refused() {
    run(
        integration_test::scenario_id!(),
        // Go fails it with "unable to identify aggregate child".
        Some(RUST_CLIENTS),
        Request {
            request: "query { Author { MIN(books: {field: SUM}) } }".into(),
            expected_error: Some("Argument \"books\" has invalid value {field: SUM}.\nIn field \"field\": Expected type \"BookNumericFieldsArg\", found SUM.".into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_missing_field_is_reported_with_the_unknown_key() {
    refuses(
        integration_test::scenario_id!(),
        "query { AVG(Author: {junk: 1}) }",
        None,
        "Argument \"Author\" has invalid value {junk: 1}.\nIn field \"junk\": Unknown field.\nIn field \"field\": Expected \"AuthorNumericFieldsArg!\", found null.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_number_as_the_field_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { AVG(Author: {field: 1}) }",
        None,
        "Argument \"Author\" has invalid value {field: 1}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found 1.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_count_of_a_text_field_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { COUNT(name: {}) } }",
        None,
        "Unknown argument \"name\" on field \"COUNT\" of type \"Author\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_count_of_one_related_document_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Book { COUNT(author: {}) } }",
        None,
        "Unknown argument \"author\" on field \"COUNT\" of type \"Book\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_sum_of_one_related_document_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Book { author { age } SUM(author: {field: age}) } }",
        None,
        "Unknown argument \"author\" on field \"SUM\" of type \"Book\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_count_selector_variable_that_is_no_object_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query($s: Author__CountSelector) { COUNT(Author: $s) }",
        Some(json!({ "s": 7 })),
        "Variable \"$s\" got invalid value 7.\nExpected \"Author__CountSelector\", found not an object.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_relation_selector_variable_that_is_no_object_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query($s: Book__NumericSelector) { Author { AVG(books: $s) } }",
        Some(json!({ "s": 7 })),
        "Variable \"$s\" got invalid value 7.\nExpected \"Book__NumericSelector\", found not an object.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_list_selector_variable_that_is_no_object_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query($s: Author__scores__NumericSelector) { Author { SUM(scores: $s) } }",
        Some(json!({ "s": "bad" })),
        "Variable \"$s\" got invalid value \"bad\".\nExpected \"Author__scores__NumericSelector\", found not an object.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_null_selector_variable_leaves_the_argument_out() {
    refuses(
        integration_test::scenario_id!(),
        "query($s: Author__CountSelector) { COUNT(Author: $s) }",
        Some(json!({ "s": null })),
        "aggregate must be provided with a property to aggregate",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_bad_field_and_a_filter_that_is_no_object_are_reported_together() {
    refuses(
        integration_test::scenario_id!(),
        "query($s: Author__NumericSelector) { SUM(Author: $s) }",
        Some(json!({ "s": { "field": "name", "filter": 7 } })),
        "Variable \"$s\" got invalid value {\"field\":\"name\",\"filter\":7}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found \"name\".\nIn field \"filter\": Expected \"AuthorFilterArg\", found not an object.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_aggregate_over_text_of_commits_is_refused() {
    run(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        Request {
            request: "query { _commits { AVG(field: cid) } }".into(),
            expected_error: Some("Argument \"field\" has invalid value cid.\nExpected type \"commitNumericFieldArg\", found cid.".into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_aggregate_over_text_of_a_documents_commits_is_refused() {
    run(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        Request {
            request: "query { Author { _version { SUM(field: cid) } } }".into(),
            expected_error: Some("Argument \"field\" has invalid value cid.\nExpected type \"commitNumericFieldArg\", found cid.".into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_argument_below_a_relation_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { books { SUM(nope: {}) } } }",
        None,
        "Unknown argument \"nope\" on field \"SUM\" of type \"Book\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn the_collection_as_an_argument_inside_its_documents_is_refused() {
    refuses(
        integration_test::scenario_id!(),
        "query { Author { SUM(Author: {field: age}) } }",
        None,
        "Unknown argument \"Author\" on field \"SUM\" of type \"Author\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_bad_variable_repeating_a_valid_count_is_refused() {
    run(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        Request {
            request: "query($s: Book__CountSelector) { Author { COUNT(books: {filter: {}}) COUNT(books: $s) } }".into(),
            variables: Some(json!({ "s": { "filter": 7 } })),
            expected_error: Some("Variable \"$s\" got invalid value {\"filter\":7}.\nIn field \"filter\": Expected \"BookFilterArg\", found not an object.".into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_sum_of_an_argument_commits_do_not_have_is_refused() {
    run(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        Request {
            request: "query { _commits { SUM(cid: {}) } }".into(),
            expected_error: Some(
                "Unknown argument \"cid\" on field \"SUM\" of type \"Commit\".".into(),
            ),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_count_of_text_of_commits_is_refused() {
    run(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        Request {
            request: "query { _commits { COUNT(field: cid) } }".into(),
            expected_error: Some("Argument \"field\" has invalid value cid.\nExpected type \"commitCountFieldArg\", found cid.".into()),
            ..Default::default()
        },
    );
}

fn refuses_on_rust(id: &'static str, request: &str, variables: Option<Value>, error: &str) {
    run(
        id,
        Some(RUST_CLIENTS),
        Request {
            request: request.into(),
            variables,
            expected_error: Some(error.into()),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_in_the_selector_of_a_commit_aggregate_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query { _commits { COUNT(links: {junk: 1}) } }",
        None,
        "Argument \"links\" has invalid value {junk: 1}.\nIn field \"junk\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_in_the_selector_of_a_documents_commit_aggregate_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query { Author { _version { COUNT(heads: {limit: 1, junk: 1, other: 2}) } } }",
        None,
        "Argument \"heads\" has invalid value {junk: 1, limit: 1, other: 2}.\nIn field \"junk\": Unknown field.\nIn field \"other\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_commit_aggregate_selector_that_is_no_object_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query($s: JSON) { _commits { COUNT(links: $s) } }",
        Some(json!({ "s": 7 })),
        "Variable \"$s\" got invalid value 7.\nExpected a selector, found not an object.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_commit_aggregate_selector_with_valid_keys_still_runs() {
    run(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        Request {
            request: "query { Author { _version { n: COUNT(links: {limit: 5, offset: 0}) m: COUNT(field: heads) } } }".into(),
            expected_data: json!({ "Author": [{ "_version": [{ "n": 4, "m": 0 }] }] }),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_in_a_count_of_whole_commits_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query { COUNT(_commits: {junk: 1}) }",
        None,
        "Argument \"_commits\" has invalid value {junk: 1}.\nIn field \"junk\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_in_a_count_of_grouped_commits_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query { _commits(groupBy: [height]) { height COUNT(GROUP: {junk: 1}) } }",
        None,
        "Argument \"GROUP\" has invalid value {junk: 1}.\nIn field \"junk\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_key_beside_the_height_of_grouped_commits_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query { _commits(groupBy: [height]) { height SUM(GROUP: {field: height, junk: 1}) } }",
        None,
        "Argument \"GROUP\" has invalid value {field: height, junk: 1}.\nIn field \"junk\": Unknown field.",
    );
}

/// Runs `requests` once the author's name and age were updated: five commits at
/// height 1 and three at height 2.
fn over_two_heights(id: &'static str, requests: Vec<Request>) {
    let update = Request {
        request: "mutation { update_Author(input: {name: \"B\", age: 31}) { name } }".into(),
        expected_data: json!({ "update_Author": [{ "name": "B" }] }),
        ..Default::default()
    };
    let mut actions = vec![
        AddCollection {
            sdl: SDL.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({
                "name": "A",
                "age": 30,
                "born": "1996-01-01T00:00:00Z",
                "scores": [1, 2],
            })),
            ..Default::default()
        }
        .into(),
        update.into(),
    ];
    actions.extend(requests.into_iter().map(Into::into));
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn the_height_of_grouped_commits_is_still_calculated() {
    let changed =
        |field: &str| json!({ "fieldName": field, "sum": 3, "max": 2, "min": 1, "avg": 1.5 });
    let once = |field: &str| json!({ "fieldName": field, "sum": 1, "max": 1, "min": 1, "avg": 1 });
    over_two_heights(
        integration_test::scenario_id!(),
        vec![Request {
            request: "query { _commits(groupBy: [fieldName], order: {fieldName: ASC}) { fieldName sum: SUM(GROUP: {field: height}) max: MAX(GROUP: {field: height}) min: MIN(GROUP: {field: height}) avg: AVG(GROUP: {field: height}) } }".into(),
            expected_data: json!({ "_commits": [
                changed("_C"), changed("age"), once("born"), changed("name"), once("scores"),
            ] }),
            ..Default::default()
        }],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn the_height_of_all_commits_is_still_calculated() {
    let root = |aggregate: &str, value: Value| Request {
        request: format!("query {{ {aggregate}(_commits: {{field: height}}) }}").into(),
        expected_data: json!({ aggregate: [{ aggregate: value }] }),
        ..Default::default()
    };
    over_two_heights(
        integration_test::scenario_id!(),
        vec![
            root("SUM", json!(11)),
            root("MAX", json!(2)),
            root("MIN", json!(1)),
            root("AVG", json!(1.375)),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_variable_repeating_a_written_selector_gives_the_written_ones_error() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query($s: Author__NumericSelector) { Author(groupBy: [name]) { SUM(GROUP: {field: nope}) SUM(GROUP: $s) } }",
        Some(json!({ "s": { "field": "nope" } })),
        "Argument \"GROUP\" has invalid value {field: nope}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found nope.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_written_selector_repeating_a_variable_gives_the_error() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query($s: Author__NumericSelector) { Author(groupBy: [name]) { SUM(GROUP: $s) SUM(GROUP: {field: nope}) } }",
        Some(json!({ "s": { "field": "nope" } })),
        "Argument \"GROUP\" has invalid value {field: nope}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found nope.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_written_selector_repeating_a_variable_below_a_relation_gives_the_error() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query($s: Book__NumericSelector) { Book { author { SUM(books: $s) } author { SUM(books: {field: title}) } } }",
        Some(json!({ "s": { "field": "title" } })),
        "Argument \"books\" has invalid value {field: title}.\nIn field \"field\": Expected type \"BookNumericFieldsArg\", found title.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_written_filter_repeating_a_selector_variable_gives_the_error() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query($s: Book__CountSelector) { Author { COUNT(books: $s) COUNT(books: {filter: {title: {nope: 1}}}) } }",
        Some(json!({ "s": { "filter": { "title": { "nope": 1 } } } })),
        "Argument \"books\" has invalid value {filter: {title: {nope: 1}}}.\nIn field \"filter\": In field \"title\": In field \"nope\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_written_filter_repeating_a_filter_variable_gives_the_error() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query($f: BookFilterArg) { Author { COUNT(books: {filter: $f}) COUNT(books: {filter: {title: {nope: 1}}}) } }",
        Some(json!({ "f": { "title": { "nope": 1 } } })),
        "Argument \"books\" has invalid value {filter: {title: {nope: 1}}}.\nIn field \"filter\": In field \"title\": In field \"nope\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_written_filter_repeating_a_variable_inside_it_gives_the_error() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query($t: StringOperatorBlock) { Author { COUNT(books: {filter: {title: $t}}) COUNT(books: {filter: {title: {nope: 1}}}) } }",
        Some(json!({ "t": { "nope": 1 } })),
        "Argument \"books\" has invalid value {filter: {title: {nope: 1}}}.\nIn field \"filter\": In field \"title\": In field \"nope\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn an_unknown_argument_beside_the_height_of_commits_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query { Author { _version { SUM(junk: {field: height}) } } }",
        None,
        "Unknown argument \"junk\" on field \"SUM\" of type \"Commit\".",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_filter_in_a_count_of_grouped_commits_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query { _commits(groupBy: [height]) { height COUNT(GROUP: {filter: {height: {_eq: 1}}}) } }",
        None,
        "Argument \"GROUP\" has invalid value {filter: {height: {_eq: 1}}}.\nIn field \"filter\": Unknown field.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_selector_of_all_commits_that_is_no_object_is_refused() {
    refuses_on_rust(
        integration_test::scenario_id!(),
        "query($s: JSON) { COUNT(_commits: $s) }",
        Some(json!({ "s": 7 })),
        "Variable \"$s\" got invalid value 7.\nExpected a selector, found not an object.",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn the_height_of_a_documents_commits_is_still_calculated() {
    let all = "sum: SUM(_version: {field: height}) max: MAX(_version: {field: height}) min: MIN(_version: {field: height}) avg: AVG(_version: {field: height}) short: SUM(field: height) given: SUM(_version: $s)";
    let at = |height: i64| json!({ "height": height, "sum": height, "max": height, "min": height, "avg": height, "short": height, "given": height });
    over_two_heights(
        integration_test::scenario_id!(),
        vec![Request {
            request: format!("query($s: JSON) {{ Author {{ _version {{ height {all} }} }} }}")
                .into(),
            variables: Some(json!({ "s": { "field": "height" } })),
            expected_data: json!({ "Author": [{ "_version": [at(2), at(1)] }] }),
            ..Default::default()
        }],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn the_heads_and_links_of_commits_are_still_counted() {
    let request = |request: &str, expected_data: Value| Request {
        request: request.into(),
        expected_data,
        ..Default::default()
    };
    let group = |field: &str, heads: i64, links: i64| json!({ "fieldName": field, "heads": heads, "links": links });
    over_two_heights(
        integration_test::scenario_id!(),
        vec![
            request(
                "query { COUNT(_commits: {field: heads}) }",
                json!({ "COUNT": [{ "COUNT": 3 }] }),
            ),
            request(
                "query { _commits(groupBy: [fieldName], order: {fieldName: ASC}) { fieldName heads: COUNT(GROUP: {field: heads}) links: COUNT(GROUP: {field: links}) } }",
                json!({ "_commits": [
                    group("_C", 1, 6), group("age", 1, 0), group("born", 0, 0), group("name", 1, 0), group("scores", 0, 0),
                ] }),
            ),
            request(
                "query { Author { _version { height heads: COUNT(_version: {field: heads}) links: COUNT(links: {field: links}) } } }",
                json!({ "Author": [{ "_version": [
                    { "height": 2, "heads": 1, "links": 2 }, { "height": 1, "heads": 0, "links": 4 },
                ] }] }),
            ),
        ],
    );
}
