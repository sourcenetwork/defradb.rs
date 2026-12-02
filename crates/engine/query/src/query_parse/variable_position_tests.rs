use super::variable_positions::{check, compatible};
use crate::runner::introspection::build_introspection_schema;
use schema::CollectionVersion;
use std::sync::Arc;

#[test]
fn wrappers_follow_graphql_subtyping() {
    for (actual, expected, allowed) in [
        ("ID", "[ID!]", false),
        ("[ID]", "[ID!]", false),
        ("[ID!]", "[ID!]", true),
        ("[ID!]!", "[ID!]", true),
        ("[ID!]", "[ID!]!", false),
        ("Int!", "Int", true),
        ("Int", "Int!", false),
        ("String", "Int", false),
    ] {
        assert_eq!(
            compatible(actual, expected),
            allowed,
            "{actual} -> {expected}"
        );
    }
}

#[test]
fn every_operation_is_checked_even_when_another_would_be_selected() {
    let collection = Arc::new(CollectionVersion::new("User", "user", "user", vec![]));
    let schema = build_introspection_schema(&[collection]).expect("schema");
    let document = graphql_parser::parse_query::<String>(
        "query Good { User { _docID } } query Bad($id: ID) { User(docID: $id) { _docID } }",
    )
    .expect("document");
    assert_eq!(
        check(&document, schema.registry())
            .expect_err("bad position")
            .to_string(),
        "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\"."
    );
}

#[test]
fn defaults_include_null_for_position_validation() {
    let schema = build_introspection_schema(&[]).expect("schema");
    for default in ["null", "\"Query\""] {
        let document = graphql_parser::parse_query::<String>(&format!(
            "query($name: String = {default}) {{ __type(name: $name) {{ name }} }}"
        ))
        .expect("document")
        .into_static();
        check(&document, schema.registry()).expect("a default permits the non-null position");
    }
}
