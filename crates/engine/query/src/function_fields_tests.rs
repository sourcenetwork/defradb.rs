use super::FunctionFields;
use crate::query_parse::parse_query;

fn of(query: &str) -> FunctionFields {
    let selects = parse_query(query).unwrap_or_else(|error| panic!("{query}: {error}"));
    selects
        .iter()
        .map(FunctionFields::of_select)
        .fold(FunctionFields::None, FunctionFields::and)
}

#[test]
fn a_request_that_names_no_function_field_computes_none() {
    let fields = of("query { Users { name } }");
    assert!(!fields.computes("score"));
}

#[test]
fn selection_alias_filter_order_group_and_aggregate_reference_a_field() {
    for query in [
        "query { Users { points: score } }",
        "query { Users(filter: {score: {_gt: 1}}) { name } }",
        "query { Users(filter: {_or: [{name: {_eq: \"a\"}}, {score: {_eq: 1}}]}) { name } }",
        "query { Users(order: {score: ASC}) { name } }",
        "query { Users(groupBy: [score]) { score } }",
        "query { Users { COUNT(Books: {filter: {score: {_eq: 1}}}) } }",
        "query { Users(groupBy: [name]) { name SUM(_group: {field: score}) } }",
        "query { SUM(Users: {field: score}) }",
        "query { Books { author(filter: {score: {_eq: 1}}) { name } } }",
        "query { Books(filter: {author: {score: {_eq: 1}}}) { name } }",
    ] {
        assert!(of(query).computes("score"), "{query} references score");
    }
}

#[test]
fn a_joins_on_pair_references_the_parent_and_target_fields() {
    let fields = of(
        r#"query { Book { author: _join(collection: "Users", on: {authorName: "displayName"}) { name } } }"#,
    );
    assert!(fields.computes("authorName"), "the parent's on field");
    assert!(fields.computes("displayName"), "the target's on field");
    assert!(!fields.computes("score"));
}

#[test]
fn a_view_source_names_its_fields_and_a_fetcher_computes_none_by_default() {
    let source = serde_json::json!({
        "Name": "Users",
        "Fields": [{ "Name": "name" }],
        "Filter": { "Conditions": { "score": { "_gt": 1 } } }
    });
    assert!(FunctionFields::of_source(&source).computes("score"));
    assert!(!FunctionFields::of_source(&source).computes("displayName"));
    assert!(!FunctionFields::default().computes("score"));
    assert!(FunctionFields::named(["score"])
        .and(FunctionFields::None)
        .computes("score"));
}

#[test]
fn a_view_filter_literal_is_not_a_function_field_reference() {
    let source = serde_json::json!({
        "Name": "Users",
        "Fields": [{ "Name": "name" }],
        "Filter": { "Conditions": { "name": { "_eq": "score" } } }
    });

    let fields = FunctionFields::of_source(&source);
    assert!(fields.computes("name"));
    assert!(!fields.computes("score"));
}
