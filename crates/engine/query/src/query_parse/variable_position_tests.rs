#[cfg(feature = "introspection")]
use super::variable_positions::{check, compatible};
#[cfg(not(feature = "introspection"))]
use super::variable_positions_disabled::{check, compatible};
use schema::CollectionVersion;
use std::sync::Arc;

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn undeclared_relation_ids_do_not_invent_positions() {
    let collections: Vec<_> = [
        ("Author", "posts", "Post", true),
        ("Post", "author", "Author", false),
    ]
    .into_iter()
    .map(|(name, field, target, array)| {
        Arc::new(CollectionVersion::new(
            name,
            name,
            name,
            vec![schema::FieldDescription::new(
                "1",
                field,
                schema::FieldKind::named(target, array),
                schema::CType::LwwRegister,
            )],
        ))
    })
    .collect();
    let document = graphql_parser::parse_query::<String>(
        "query($o: AuthorOrderArg) { Post(order: {author: $o}) { _docID } }",
    )
    .unwrap();
    check_document(&document, &collections).unwrap();
    for query in [
        "query($s: String) { Post { author { name @skip(if: $s) } } }",
        "query($o: String) { Post(order: {author: $o}) { _docID } }",
    ] {
        let document = graphql_parser::parse_query::<String>(query).unwrap();
        assert!(check_document(&document, &collections).is_err(), "{query}");
    }
    for (collection, field) in [("Author", "_postsID"), ("Post", "_authorID")] {
        let query = format!("query($x: String) {{ {collection}(filter: {{ {field}: {{ _eq: $x }} }}) {{ _docID }} }}");
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        check_document(&document, &collections).unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn cyclic_sets_keep_their_own_variable_positions() {
    let collections: Vec<_> = crate::sdl_parse::parse_sdl(
        r#"type A { name: String peer: B @relation(name: "ab") }
           type B { name: String peer: A @relation(name: "ba") }
           type X { name: String peer: Y @relation(name: "xy") }
           type Y { name: String peer: X @relation(name: "yx") }"#,
    )
    .unwrap()
    .into_iter()
    .map(Arc::new)
    .collect();
    let member = |name: &str| {
        collections
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .collection_set
            .as_ref()
            .unwrap()
    };
    assert_eq!(member("B").relative_id, member("Y").relative_id);
    assert_ne!(member("B").collection_set_id, member("Y").collection_set_id);
    for (source, target, wrong) in [("A", "B", "Y"), ("X", "Y", "B")] {
        let query = format!(
            "query($f: {target}FilterArg, $o: {target}OrderArg) {{ {source}(order: {{peer: $o}}) {{ peer(filter: $f) {{ name }} }} }}"
        );
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        check_document(&document, &collections).expect("same-set filter and order positions");
        let query = query.replace(&format!("{target}FilterArg"), &format!("{wrong}FilterArg"));
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        let error = check_document(&document, &collections).expect_err("foreign set filter");
        assert_eq!(
            error.to_string(),
            format!("Variable \"$f\" of type \"{wrong}FilterArg\" used in position expecting type \"{target}FilterArg\".")
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn chunk_and_delimited_selectors_keep_native_variable_positions() {
    let collections: Vec<_> = crate::sdl_parse::parse_sdl(
        r#"
        type Article {
            body: String @chunk
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://e") @index(vector: {dimensions: 3})
        }
        type Stats__Daily { totals__value: [Int!] }
        type Stats { label: String }
        "#,
    )
    .unwrap()
    .into_iter()
    .map(Arc::new)
    .collect();
    let chunk = collections
        .iter()
        .find(|collection| collection.chunk_of.is_some())
        .unwrap();
    for (root, selection, actual, expected) in [
        (
            "Article",
            "SIMILARITY(body_v: {vector: $v})",
            "[String!]!",
            "[Float32!]!",
        ),
        (
            chunk.name.as_str(),
            "COUNT(body_v: {limit: $v})",
            "String",
            "Int",
        ),
        (
            "Stats__Daily",
            "SUM(totals__value: {order: $v})",
            "String",
            "Ordering",
        ),
        (
            "Stats__Daily",
            "SIMILARITY(totals__value: {vector: $v})",
            "[String!]!",
            "[Int!]!",
        ),
    ] {
        let query = format!("query($v: {actual}) {{ {root} {{ {selection} }} }}");
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        let error = check_document(&document, &collections).expect_err("wrong selector variable");
        assert_eq!(
            error.to_string(),
            format!("Variable \"$v\" of type \"{actual}\" used in position expecting type \"{expected}\"."),
            "{query}"
        );
        let query = format!("query($v: {expected}) {{ {root} {{ {selection} }} }}");
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        check_document(&document, &collections).expect("compatible selector variable");
    }
}

#[cfg(not(feature = "introspection"))]
#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn colliding_selector_names_keep_their_argument_context() {
    let collections: Vec<_> = crate::sdl_parse::parse_sdl(
        "type A { b: [Int!] b__c: [Int!] } type A__b { n: Int c: [Float32!] }",
    )
    .unwrap()
    .into_iter()
    .map(Arc::new)
    .collect();
    for (selection, correct, wrong) in [
        ("A { SUM(b: {order: $v}) }", "Ordering", "[A__bOrderArg]"),
        (
            "SUM(A__b: {order: $v, field: n})",
            "[A__bOrderArg]",
            "Ordering",
        ),
        (
            "A { COUNT(b: {filter: $v}) }",
            "NotNullIntFilterArg",
            "A__bFilterArg",
        ),
        (
            "A { SIMILARITY(b__c: {vector: $v}) }",
            "[Int!]!",
            "[Float32!]!",
        ),
        (
            "A__b { SIMILARITY(c: {vector: $v}) }",
            "[Float32!]!",
            "[Int!]!",
        ),
    ] {
        let query = format!("query($v: {correct}) {{ {selection} }}");
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        check_document(&document, &collections).expect("the actual selector owns the argument");
        let query = format!("query($v: {wrong}) {{ {selection} }}");
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        let error = check_document(&document, &collections).expect_err("colliding selector type");
        assert_eq!(
            error.to_string(),
            format!("Variable \"$v\" of type \"{wrong}\" used in position expecting type \"{correct}\".")
        );
    }
}

fn check_document(
    document: &graphql_parser::query::Document<'_, String>,
    collections: &[Arc<CollectionVersion>],
) -> crate::error::Result<()> {
    #[cfg(feature = "introspection")]
    {
        let schema =
            crate::runner::introspection::build_introspection_schema(collections).expect("schema");
        check(document, &schema)
    }
    #[cfg(not(feature = "introspection"))]
    {
        check(document, collections)
    }
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
    let user = Arc::new(CollectionVersion::new(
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
    ));
    let collision = Arc::new(CollectionVersion::new(
        "NotNullInt",
        "not-null-int",
        "not-null-int",
        vec![],
    ));
    let collections = [user, collision];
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn commit_positions_match_the_native_schema() {
    let collections = [Arc::new(CollectionVersion::new(
        "User",
        "user",
        "user",
        vec![],
    ))];
    for operator in ["_like", "_nlike", "_ilike", "_nilike"] {
        let query = format!(
            "query($value: ID) {{ _commits(filter: {{fieldName: {{{operator}: $value}}}}) {{ cid }} }}"
        );
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        check_document(&document, &collections).expect("unknown operator has no variable position");
    }
    for field in ["limit", "offset"] {
        for declared in ["Int", "String"] {
            let query = format!(
                "query($value: {declared}) {{ User {{ COUNT(_version: {{{field}: $value}}) }} }}"
            );
            let document = graphql_parser::parse_query::<String>(&query).unwrap();
            let result = check_document(&document, &collections);
            if declared == "Int" {
                result.expect("matching version count position");
            } else {
                assert_eq!(
                    result.expect_err("wrong position").to_string(),
                    "Variable \"$value\" of type \"String\" used in position expecting type \"Int\"."
                );
            }
        }
    }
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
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
