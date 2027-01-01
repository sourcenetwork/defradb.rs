use super::*;
use serde_json::json;

#[test]
fn repeated_scalars_preserve_unaliased_mutation_fields() {
    for (fields, bare) in [
        ("_docID: _docID _docID", true),
        ("_docID _docID: _docID", true),
        ("_docID _docID", true),
        ("_docID: _docID _docID: _docID", false),
        ("id: _docID id: _docID", false),
    ] {
        let request = format!("mutation {{ create_Users(input: {{}}) {{ {fields} }} }}");
        let mutations = parse_mutations(&request).unwrap();
        let projection = &mutations[0].fields;
        assert_eq!(projection.len(), 1, "{fields}");
        assert_eq!(
            crate::mapper::valid_unaliased_doc_id_selection(projection),
            bare,
            "{fields}"
        );
    }
}

#[test]
fn repeated_aggregate_keeps_the_first_target_order_and_filters() {
    let variables = RapidHashMap::from_iter([("f".to_string(), json!({}))]);
    let selects = parse_query_with_variables(
        "query($f: BookFilterArg) { Author {
            total: COUNT(books: {filter: $f}, articles: {limit: 1})
            total: COUNT(articles: {limit: 1}, books: {filter: $f})
        } }",
        Some(&variables),
    )
    .unwrap();
    let [Requestable::Aggregate(total)] = selects[0].fields.as_slice() else {
        panic!("expected one aggregate");
    };
    let [books, articles] = total.targets.as_slice() else {
        panic!("expected both targets exactly once");
    };
    assert_eq!(books.host_name, "books");
    assert_eq!(
        books.filter.as_ref().unwrap().source(),
        &FilterSource::Variable("f".into())
    );
    assert_eq!(articles.host_name, "articles");
    assert_eq!(articles.limit, Some(Limit::limit_only(1)));
}

#[test]
fn repeated_aggregate_requires_a_distinct_match_for_every_target() {
    for (first, repeat) in [
        ("books: {}, articles: {}", "books: {}"),
        ("books: {}, books: {}", "books: {}, articles: {}"),
        ("books: {}, articles: {}", "books: {}, books: {}"),
        (
            "books: {limit: 1}, articles: {}",
            "articles: {limit: 1}, books: {}",
        ),
    ] {
        let query = format!("{{ Author {{ total: COUNT({first}) total: COUNT({repeat}) }} }}");
        let error = parse_query(&query).unwrap_err().to_string();
        assert!(
            error.contains(r#"Fields "total" conflict because they have differing arguments."#),
            "{error}"
        );
    }
}

#[test]
fn repeated_aggregate_cannot_hide_a_variable_filter() {
    for input in [json!({}), json!(1)] {
        let variables = RapidHashMap::from_iter([("f".to_string(), input)]);
        let error = parse_query_with_variables(
            "query($f: BookFilterArg) { Author {
                total: COUNT(books: {filter: {}})
                total: COUNT(books: {filter: $f})
            } }",
            Some(&variables),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains(r#"Fields "total" conflict because they have differing arguments."#),
            "{error}"
        );
    }
}

#[test]
fn a_bare_field_and_a_selection_conflict_in_either_order() {
    for fields in ["books { title } books", "books books { title }"] {
        let error = parse_query(&format!("{{ Author {{ {fields} }} }}"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(r#"Fields "books" conflict because only one has a sub selection."#),
            "{error}"
        );
    }
}
