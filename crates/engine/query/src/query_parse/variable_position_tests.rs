#[cfg(feature = "introspection")]
use super::variable_positions::{check, compatible};
#[cfg(not(feature = "introspection"))]
use super::variable_positions_disabled::{check, compatible};
#[cfg(not(feature = "introspection"))]
use crate::limits::QueryLimits;
use schema::CollectionVersion;
use std::sync::Arc;

fn check_document(
    document: &graphql_parser::query::Document<'_, String>,
    collections: &[Arc<CollectionVersion>],
) -> crate::error::Result<()> {
    #[cfg(feature = "introspection")]
    {
        let schema =
            crate::runner::introspection::build_introspection_schema(collections).expect("schema");
        check(document, schema.registry())
    }
    #[cfg(not(feature = "introspection"))]
    {
        check(document, collections, QueryLimits::default())
    }
}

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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn inline_array_comparisons_keep_the_native_scalar_types() {
    let collections = [Arc::new(CollectionVersion::new(
        "User",
        "user",
        "user",
        vec![
            schema::FieldDescription::new(
                "1",
                "tags",
                schema::FieldKind::int_array(),
                schema::CType::LwwRegister,
            ),
            schema::FieldDescription::new(
                "2",
                "names",
                schema::FieldKind::string_array(),
                schema::CType::LwwRegister,
            ),
        ],
    ))];
    for operator in ["_gt", "_geq", "_lt", "_leq"] {
        for declared in ["Int", "String"] {
            let query = format!("query($n: {declared}) {{ User {{ COUNT(tags: {{filter: {{{operator}: $n}}}}) }} }}");
            let document = graphql_parser::parse_query::<String>(&query).unwrap();
            let result = check_document(&document, &collections);
            if declared == "Int" {
                result.expect("matching array comparison");
            } else {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "Variable \"$n\" of type \"String\" used in position expecting type \"Int\"."
                );
            }
        }
    }
    for operator in ["_like", "_nlike", "_ilike", "_nilike"] {
        for declared in ["String", "Int"] {
            let query = format!("query($n: {declared}) {{ User {{ COUNT(names: {{filter: {{{operator}: $n}}}}) }} }}");
            let document = graphql_parser::parse_query::<String>(&query).unwrap();
            let result = check_document(&document, &collections);
            if declared == "String" {
                result.expect("matching array string operator");
            } else {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "Variable \"$n\" of type \"Int\" used in position expecting type \"String\"."
                );
            }
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn journal_entry_directives_keep_the_native_boolean_position() {
    for root in ["_documentArrivals", "_documentUpdates"] {
        for declared in ["Boolean!", "String"] {
            let query = format!("query($skip: {declared}) {{ {root}(collection: \"User\") {{ entries {{ docID @skip(if: $skip) }} }} }}");
            let document = graphql_parser::parse_query::<String>(&query).unwrap();
            let result = check_document(&document, &[]);
            if declared == "Boolean!" {
                result.expect("matching directive position");
            } else {
                assert_eq!(result.unwrap_err().to_string(), "Variable \"$skip\" of type \"String\" used in position expecting type \"Boolean!\".");
            }
        }
    }
}

#[test]
fn commit_positions_match_the_native_schema() {
    let collections = [Arc::new(CollectionVersion::new(
        "User",
        "user",
        "user",
        vec![],
    ))];
    for parent in ["_commits", "User { _version"] {
        let closing = if parent == "_commits" { "" } else { "}" };
        for (selection, variable, expected) in [
            ("COUNT(field: $value)", "String", "commitCountFieldArg"),
            ("SUM(field: $value)", "String", "commitNumericFieldArg"),
            ("AVG(field: $value)", "String", "commitNumericFieldArg"),
            ("MIN(field: $value)", "String", "commitNumericFieldArg"),
            ("MAX(field: $value)", "String", "commitNumericFieldArg"),
            (
                "signature { identity @skip(if: $value) }",
                "String",
                "Boolean!",
            ),
            (
                "signature { identity @include(if: $value) }",
                "String",
                "Boolean!",
            ),
            ("GROUP { heads(cid: $value) { cid } }", "ID", "[ID!]"),
            ("GROUP { links(docID: $value) { cid } }", "ID", "[ID!]"),
        ] {
            for (declared, allowed) in [(variable, false), (expected, true)] {
                let query =
                    format!("query($value: {declared}) {{ {parent} {{ {selection} }} {closing} }}");
                let document = graphql_parser::parse_query::<String>(&query).expect("document");
                let result = check_document(&document, &collections);
                if allowed {
                    result.unwrap_or_else(|error| panic!("{query}: {error}"));
                } else {
                    assert_eq!(
                        result.expect_err(&query).to_string(),
                        format!(
                            "Variable \"$value\" of type \"{declared}\" used in position expecting type \"{expected}\"."
                        ),
                        "{query}",
                    );
                }
            }
        }
    }
}

#[test]
fn every_operation_is_checked_even_when_another_would_be_selected() {
    let collection = Arc::new(CollectionVersion::new("User", "user", "user", vec![]));
    let collections = [collection];
    let document = graphql_parser::parse_query::<String>(
        "query Good { User { _docID } } query Bad($id: ID) { User(docID: $id) { _docID } }",
    )
    .expect("document");
    assert_eq!(
        check_document(&document, &collections)
            .expect_err("bad position")
            .to_string(),
        "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\"."
    );
}

#[test]
fn views_do_not_invent_version_argument_positions() {
    let mut view = CollectionVersion::new("User", "user", "user", vec![]);
    view.query = Some(schema::QuerySource::new(serde_json::json!({})));
    let collections = [Arc::new(view)];
    for query in [
        "query($id: ID) { User { _version { heads(cid: $id) { cid } } } }",
        "query($n: String) { User { COUNT(_version: {limit: $n}) } }",
    ] {
        let document = graphql_parser::parse_query::<String>(query).expect("document");
        // Field existence is checked elsewhere; neither schema defines these positions on a view.
        check_document(&document, &collections).expect("no version argument position on a view");
    }
}

#[cfg(feature = "introspection")]
#[test]
fn defaults_include_null_for_position_validation() {
    for default in ["null", "\"Query\""] {
        let document = graphql_parser::parse_query::<String>(&format!(
            "query($name: String = {default}) {{ __type(name: $name) {{ name }} }}"
        ))
        .expect("document")
        .into_static();
        check_document(&document, &[]).expect("a default permits the non-null position");
    }
}

#[cfg(not(feature = "introspection"))]
#[test]
fn disabled_check_applies_defaults_to_directive_positions() {
    let collection = Arc::new(CollectionVersion::new("User", "user", "user", vec![]));
    let with_default = graphql_parser::parse_query::<String>(
        "query($skip: Boolean = true) { User @skip(if: $skip) { name } }",
    )
    .expect("document");
    check_document(&with_default, std::slice::from_ref(&collection))
        .expect("a default permits the non-null position");

    let without_default = graphql_parser::parse_query::<String>(
        "query($skip: Boolean) { User @skip(if: $skip) { name } }",
    )
    .expect("document");
    let error = check_document(&without_default, &[collection])
        .expect_err("a nullable declaration cannot fill a required position");
    assert_eq!(
        error.to_string(),
        "Variable \"$skip\" of type \"Boolean\" used in position expecting type \"Boolean!\"."
    );
}

#[cfg(not(feature = "introspection"))]
#[test]
fn disabled_check_accepts_compatible_wrappers() {
    let collection = Arc::new(CollectionVersion::new("User", "user", "user", vec![]));
    let document = graphql_parser::parse_query::<String>(
        "query($ids: [ID!]!, $limit: Int!) { User(docID: $ids, limit: $limit) { name } }",
    )
    .expect("document");
    check_document(&document, &[collection]).expect("compatible wrappers");
}

#[cfg(not(feature = "introspection"))]
#[test]
fn disabled_check_matches_native_nullable_lists_and_named_doc_ids() {
    let collection = Arc::new(CollectionVersion::new("User", "user", "user", vec![]));
    for query in [
        "query($f: [UserFilterArg!], $g: [UserField!]) { User(filter: {_and: $f}, groupBy: $g) { _docID } }",
        "mutation($ids: [ID]) { delete_User(docIDs: $ids) { _docID } }",
    ] {
        let document = graphql_parser::parse_query::<String>(query).expect("document");
        check_document(&document, std::slice::from_ref(&collection)).expect(query);
    }
}

#[cfg(not(feature = "introspection"))]
#[test]
fn disabled_check_uses_inline_array_selector_positions() {
    let collection = Arc::new(CollectionVersion::new(
        "User",
        "user",
        "user",
        vec![schema::FieldDescription::new(
            "1",
            "tags",
            schema::FieldKind::int_array(),
            schema::CType::LwwRegister,
        )],
    ));
    for (query, expected) in [
        (
            "query($filter: User__tagsFilterArg) { User { COUNT(tags: {filter: $filter}) } }",
            "NotNullIntFilterArg",
        ),
        (
            "query($order: [User__tagsOrderArg]) { User { SUM(tags: {order: $order}) } }",
            "Ordering",
        ),
    ] {
        let document = graphql_parser::parse_query::<String>(query).expect("document");
        let error = check_document(&document, std::slice::from_ref(&collection))
            .expect_err("inline selector mismatch");
        assert!(error.to_string().contains(expected), "{query}: {error}");
    }
}

#[cfg(not(feature = "introspection"))]
#[test]
fn disabled_check_resolves_collection_set_relative_ids() {
    let collection = Arc::new(
        CollectionVersion::new(
            "User",
            "user",
            "user",
            vec![schema::FieldDescription::new(
                "1",
                "friend",
                schema::FieldKind::self_ref("1", false),
                schema::CType::LwwRegister,
            )],
        )
        .with_collection_set(schema::CollectionSetDescription::new("set", 1)),
    );
    let document = graphql_parser::parse_query::<String>(
        "query($filter: UserFilterArg) { User { friend(filter: $filter) { name } } }",
    )
    .expect("document");
    check_document(&document, &[collection]).expect("relative id resolves to the collection name");
}
