use std::sync::Arc;

use serde_json::{json, Value};

use super::QueryRunner;
use crate::executor::{QueryExecutor, QueryRequest};
use crate::test_utils::MockFetcher;
use crate::{limits::QueryLimits, StaticCollectionProvider};

const VALIDATION_SUFFIX: &str = if cfg!(feature = "introspection") {
    "."
} else {
    ""
};

fn runner() -> QueryRunner {
    QueryRunner::with_provider(
        MockFetcher::new(),
        Arc::new(StaticCollectionProvider::new(vec![
            schema::CollectionVersion::new("User", "user", "user", vec![]),
        ])),
    )
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn registered_fragment_conditions_match_native() {
    workers::block_on(async {
        let runner = runner();
        for condition in ["Ordering", "UserFilterArg", "UserField"] {
            let result = runner.execute(QueryRequest::new(format!(
                "{{ __typename ... on {condition} {{ __typename }} }}"
            ))).await;
            let messages = result.errors.iter().map(|error| error.message.as_str()).collect::<Vec<_>>().join(", ");
            assert!(messages.contains(&format!("Fragment cannot condition non composite type \"{condition}\"")), "{messages}");
            assert!(!messages.contains("Unknown type"), "{messages}");
        }
        for condition in ["User", "Mutation"] {
            let result = runner.execute(QueryRequest::new(format!(
                "query A {{ __typename }} query B {{ __type(name: \"User\") {{ ... on {condition} {{ __typename }} }} }}"
            )).with_operation_name("A")).await;
            assert_eq!(result.errors.len(), 1, "{result:?}");
            assert_eq!(result.errors[0].message, format!(
                "introspection error: Fragment cannot be spread here as objects of type \"__Type\" can never be of type \"{condition}\"{VALIDATION_SUFFIX}"
            ));
        }
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn unselected_meta_fields_validate_variable_positions() {
    workers::block_on(async {
        let runner = runner();
        for (other, message) in [
            (r#"query B($n: Int!) { __type(name: $n) { name } }"#,
                r#"Variable "$n" of type "Int!" used in position expecting type "String!"."#),
            (r#"query B($d: String!) { __type(name: "User") { fields(includeDeprecated: $d) { name } } }"#,
                r#"Variable "$d" of type "String!" used in position expecting type "Boolean!"."#),
            (r#"query B($f: Boolean) { __type(name: "User") { name @skip(if: $f) } }"#,
                r#"Variable "$f" of type "Boolean" used in position expecting type "Boolean!"."#),
        ] {
            let query = format!("query A {{ __typename }} {other}");
            let result = runner.execute(QueryRequest::new(query).with_operation_name("A")).await;
            assert_eq!(result.errors.len(), 1, "{result:?}");
            assert_eq!(result.errors[0].message, message);
        }
        let result = runner.execute(QueryRequest::new(
            r#"query A { __typename } query B($name: String!, $deprecated: Boolean, $skip: Boolean!) {
                __type(name: $name) { fields(includeDeprecated: $deprecated) { name @skip(if: $skip) } }
            }"#,
        ).with_operation_name("A")).await;
        assert!(result.errors.is_empty(), "{result:?}");
        assert_eq!(result.data, Some(json!({"__typename": "Query"})));
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn duplicate_fragments_are_rejected_before_depth_analysis() {
    let (send, receive) = regolith::sync::bounded(1);
    let task = std::thread::spawn(move || {
        workers::block_on(async {
            let runner = runner();
            let parsed = "introspection error: fragment A is defined twice";
            let introspected = if cfg!(feature = "introspection") {
                r#"introspection error: There can be only one fragment named "A"."#
            } else {
                parsed
            };
            for (query, expected) in [
                ("{ __typename ...A } fragment A on Query { __typename } fragment A on Query { ...A }", introspected),
                ("{ User { ...A } } fragment A on User { _docID } fragment A on User { ...A }", parsed),
                ("query($x: Int) { User(limit: $x) { ...A } } fragment A on User { _docID } fragment A on User { ...A }", parsed),
            ] {
                let result = runner.execute(QueryRequest::new(query)).await;
                assert_eq!(result.errors.len(), 1, "{query}: {result:?}");
                assert_eq!(
                    result.errors[0].message, expected, "{query}"
                );
            }
            send.try_send(()).unwrap();
        })
        .unwrap();
    });
    let finished = workers::block_on(workers::timeout(
        std::time::Duration::from_secs(2),
        receive.recv_async(),
    ))
    .unwrap()
    .expect("fragment validation did not finish before the deadline");
    task.join().unwrap();
    assert_eq!(finished, Some(()));
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn documents_are_validated_before_inclusion_or_selection() {
    workers::block_on(async {
        let runner = runner();
        #[cfg(not(feature = "introspection"))]
        for query in ["{ __typename { bogus } }", "{ __typename(bogus: 1) }"] {
            let result = runner.execute(QueryRequest::new(query)).await;
            assert!(result.has_errors(), "{query}: {:?}", result.data);
        }
        for query in [
            "{ __typename ...Missing @skip(if: true) }",
            "{ __typename ... on User @skip(if: true) { __typename } }",
            "{ __typename ...Wrong @skip(if: true) } fragment Wrong on User { __typename }",
        ] {
            let result = runner.execute(QueryRequest::new(query)).await;
            assert!(result.has_errors(), "{query}: {:?}", result.data);
        }
        let result = runner
            .execute(
                QueryRequest::new("query A { __typename } query B { ...Missing }")
                    .with_operation_name("A"),
            )
            .await;
        assert!(result.has_errors(), "{:?}", result.data);
    })
    .unwrap();
}

#[cfg(not(feature = "introspection"))]
#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn schema_fragments_keep_the_exact_disabled_response() {
    workers::block_on(async {
        let runner = runner();
        let document = "query Kind { kind: __typename } query Schema { __schema { types { ...T } } } fragment T on __Type { name fields { ...F } } fragment F on __Field { name }";
        for request in [
            QueryRequest::new(document).with_operation_name("Schema"),
            QueryRequest::new(r#"{ __type(name: "Query") { ...T } } fragment T on __Type { name }"#),
            QueryRequest::new(r#"{ ...Root } fragment Root on Query { __type(name: "Query") { ...T } } fragment T on __Type { name }"#),
            QueryRequest::new("{ __typename ... on Query @skip(if: true) { __schema { queryType { name } } } }"),
            QueryRequest::new("{ __typename ...Schema @include(if: false) } fragment Schema on Query { __schema { queryType { name } } }"),
        ] {
            let response = runner.execute(request).await;
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert_eq!(
                response.errors[0].message,
                "introspection error: GraphQL schema introspection is not available in the browser build",
            );
        }
        let response = runner.execute(QueryRequest::new(document).with_operation_name("Kind")).await;
        assert!(response.errors.is_empty(), "{response:?}");
        assert_eq!(response.data, Some(json!({"kind": "Query"})));
        let response = runner.execute(QueryRequest::new(document).with_operation_name("Missing")).await;
        assert_eq!(response.errors.len(), 1, "{response:?}");
        assert!(response.errors[0].message.contains("Unknown operation named \"Missing\""));
    })
    .unwrap();
}

#[cfg(feature = "introspection")]
#[test]
fn native_schema_introspection_routes_root_fragments() {
    workers::block_on(async {
        let response = runner()
            .execute(QueryRequest::new(
                r#"{ ...Root } fragment Root on Query { __type(name: "Query") { ...T } } fragment T on __Type { name }"#,
            ))
            .await;
        assert!(response.errors.is_empty(), "{response:?}");
        assert_eq!(response.data, Some(json!({"__type": {"name": "Query"}})));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn only_selected_ordinary_operation_consumes_fragment_depth() {
    let mut document =
        "query Read($n: Int = 1) { User(limit: $n) { _docID } } query Deep { User { ...F0 } }"
            .to_string();
    for index in 0..32 {
        document.push_str(&format!(
            " fragment F{index} on User {{ ...F{} }}",
            index + 1
        ));
    }
    document.push_str(" fragment F32 on User { _docID }");
    workers::block_on(async {
        let runner = runner();
        let read = QueryRequest::new(&document).with_operation_name("Read");
        assert!(runner.checked_operation(&read, None).await.is_ok());
        let deep = QueryRequest::new(&document).with_operation_name("Deep");
        let Err(error) = runner.checked_operation(&deep, None).await else {
            panic!("selected operation must obey the fragment depth limit");
        };
        assert!(error.to_string().contains("32"), "{error}");

        let data_with_other_schema = r#"query Read { User { _docID } } query Schema { ...Root } fragment Root on Query { __type(name: "Query") { name } }"#;
        let read = QueryRequest::new(data_with_other_schema).with_operation_name("Read");
        assert!(matches!(
            runner.checked_operation(&read, None).await,
            Ok(crate::query_parse::ParsedOperation::Query { .. })
        ));

        #[cfg(not(feature = "introspection"))]
        {
            document.push_str(" query Kind { __typename }");
            let request = QueryRequest::new(document).with_operation_name("Kind");
            let response = runner.execute(request).await;
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert!(response.errors[0].message.contains("32"), "{response:?}");
        }
    })
    .unwrap();
}

#[cfg(not(feature = "introspection"))]
#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn browser_root_width_counts_included_fragment_fields() {
    workers::block_on(async {
        let bounded = runner().with_query_limits(QueryLimits {
            max_query_width: 1,
            ..QueryLimits::default()
        });
        let unlimited = runner().with_query_limits(QueryLimits {
            max_query_width: 0,
            ..QueryLimits::default()
        });
        for query in [
            "{ a: __typename b: __typename }",
            "{ a: __typename ...More } fragment More on Query { b: __typename }",
        ] {
            let response = bounded.execute(QueryRequest::new(query)).await;
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert!(response.errors[0].message.ends_with("query exceeds maximum field width of 1 at depth 1"));
            let response = unlimited.execute(QueryRequest::new(query)).await;
            assert!(response.errors.is_empty(), "{response:?}");
            assert_eq!(response.data, Some(json!({"a": "Query", "b": "Query"})));
        }
        let response = bounded
            .execute(QueryRequest::new("{ a: __typename ...More @skip(if: true) } fragment More on Query { b: __typename }"))
            .await;
        assert!(response.errors.is_empty(), "{response:?}");
        assert_eq!(response.data, Some(json!({"a": "Query"})));
    })
    .unwrap();
}

#[cfg(not(feature = "introspection"))]
#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn unselected_operations_still_validate_directive_arguments_and_meta_field_shapes() {
    workers::block_on(async {
        let runner = runner();
        for directive in ["@skip", "@skip(if: 123)", "@skip(wrong: true)", "@skip(if: true, if: false)"] {
            let query = format!("query A {{ __typename }} query B {{ __typename {directive} }}");
            let response = runner.execute(QueryRequest::new(&query).with_operation_name("A")).await;
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert!(response.errors[0].message.ends_with("@skip requires a boolean if argument"));
        }
        let invalid = r#"query A { __typename } query B { __type(name: "Query") { name { __typename } } }"#;
        let response = runner.execute(QueryRequest::new(invalid).with_operation_name("A")).await;
        assert_eq!(response.errors.len(), 1, "{response:?}");
        assert_eq!(response.errors[0].message, "introspection error: Field \"name\" must not have a selection because it has no subfields.");
        let valid = r#"query A { __typename } query B($show: Boolean!) { __type(name: "Query") @include(if: $show) { name } }"#;
        let response = runner.execute(QueryRequest::new(valid).with_operation_name("A")).await;
        assert!(response.errors.is_empty(), "{response:?}");
        assert_eq!(response.data, Some(json!({"__typename": "Query"})));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn document_guards_validate_hidden_fields_and_fragment_conditions() {
    workers::block_on(async {
        let runner = runner();
        for (query, selected, diagnostic) in [
            ("query A { __typename } query B { bogus }", Some("A"), "Unknown field \"bogus\" on type \"Query\""),
            ("{ __typename ...F @skip(if: true) } fragment F on Query { bogus }", None, "Unknown field \"bogus\" on type \"Query\""),
            ("query A { __typename } query B { User { bogus } }", Some("A"), "Unknown field \"bogus\" on type \"User\""),
            ("query A { __typename } query B { User(bogus: 1) { _docID } }", Some("A"), "Unknown argument \"bogus\" on field \"User\""),
            ("{ __typename ... on Query @skip(if: true) { _commits } }", None, "Field \"_commits\" of type \"Commit\" must have a selection"),
            ("query A { __typename } query B { User }", Some("A"), "Field \"User\" of type \"User\" must have a selection"),
            ("query A { __typename } query B { __schema { ...F } } fragment F on __Type { name }", Some("A"), "can never be of type \"__Type\""),
            (r#"query A { __typename } query B { __type(name: "Query") { types } }"#, Some("A"), "Unknown field \"types\" on type \"__Type\""),
            (r#"query A { __typename } query B { __type(name: "Query") { ...K } } fragment K on __TypeKind { __typename }"#, Some("A"), "cannot condition non composite type \"__TypeKind\""),
            ("{ __typename } query A { __typename }", Some("A"), "document contains multiple operations"),
            ("{ __typename ... @skip(if: false) @skip(if: false) { k: __typename } }", None, "Duplicate directive \"skip\""),
        ] {
            let mut request = QueryRequest::new(query);
            if let Some(name) = selected {
                request = request.with_operation_name(name);
            }
            let response = runner.execute(request).await;
            assert!(response.errors.iter().any(|error| error.message.contains(diagnostic)), "{query}: {response:?}");
        }
        let request = QueryRequest::new(r#"
            query A { kind: __typename @include(if: true) extra: __typename @include(if: true) }
            query B { User(limit: 1) { _version { heads(filter: {height: {_eq: 1}}) { signature { identity } } } }
                      __type(name: "User") { fields(includeDeprecated: true) { args(includeDeprecated: true) { type { name } } } } }
        "#).with_operation_name("A");
        let response = runner.execute(request).await;
        assert!(response.errors.is_empty(), "{response:?}");
        assert_eq!(response.data, Some(json!({"kind": "Query", "extra": "Query"})));
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn typename_directive_validation_is_a_documented_browser_exception() {
    workers::block_on(async {
        let runner = runner();
        for suffix in [
            "",
            "(if: 123)",
            "(if: true, if: false)",
            "(if: false, extra: true)",
            "(if: $missing)",
        ] {
            let query =
                format!("query A {{ __typename }} query B {{ k: __typename @skip{suffix} }}");
            let result = runner
                .execute(QueryRequest::new(query).with_operation_name("A"))
                .await;
            #[cfg(feature = "introspection")]
            {
                let expected = match suffix {
                    "" => "Directive \"@skip\" argument \"if\" of type \"Boolean!\" is required but not provided.",
                    "(if: 123)" => "Invalid value for argument \"if\", expected type \"Boolean\".",
                    "(if: true, if: false)" => "There can be only one argument named \"if\".",
                    "(if: false, extra: true)" => "Unknown argument \"extra\" on directive \"@skip\".",
                    _ => "Variable \"$missing\" is not defined by operation \"B\".",
                };
                assert_eq!(result.errors[0].message, format!("introspection error: {expected}"));
            }
            #[cfg(not(feature = "introspection"))]
            {
                let error = &result
                    .errors
                    .first()
                    .expect("browser document error")
                    .message;
                let expected = if suffix == "(if: $missing)" {
                    "Variable \"$missing\" is not defined by operation \"B\""
                } else {
                    "@skip requires a boolean if argument"
                };
                assert!(error.ends_with(expected), "{result:?}");
            }
        }
    })
    .unwrap();
}

#[cfg(not(feature = "introspection"))]
#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn non_composite_fragment_condition_precedes_parent_compatibility() {
    workers::block_on(async {
        let runner = runner();
        for query in [
            r#"query A { __typename } query B { __type(name: "Query") { ...K } } fragment K on __TypeKind { __typename }"#,
            r#"fragment K on __TypeKind { __typename } query A { __typename } query B { __type(name: "Query") { ...K } }"#,
            r#"query A { __typename } query B { __type(name: "Query") { ... on __TypeKind { __typename } } }"#,
        ] {
            let request = QueryRequest::new(query).with_operation_name("A");
            let response = runner.execute(request).await;
            assert_eq!(response.errors.len(), 1, "{query}: {response:?}");
            assert_eq!(
                response.errors[0].message,
                "introspection error: Fragment cannot condition non composite type \"__TypeKind\"",
                "{query}",
            );
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn known_fragment_types_in_unselected_operations_remain_valid() {
    workers::block_on(async {
        let runner = runner();
        for query in [
            "query A { __typename } query B { _commits { signature { ...S } } } fragment S on Signature { identity }",
            "query A { __typename } query B { User { ... on User { _docID } } }",
            "query A { __typename } query B { _commits { signature { ... on Signature { identity } } } }",
        ] {
        let result = runner.execute(
            QueryRequest::new(query)
                .with_operation_name("A"),
        ).await;
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.data, Some(json!({"__typename": "Query"})));
        }
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn scalar_children_cannot_hide_in_skipped_or_unselected_selections() {
    workers::block_on(async {
        let runner = runner();
        let cases = [
            (
                "{ __typename ... on Query @skip(if: true) { _commits { cid { ...Wrong } } } } fragment Wrong on User { _docID }",
                None,
                "cid",
            ),
            (
                "query A { __typename } query B { _commits { cid { ...Wrong } } } fragment Wrong on User { _docID }",
                Some("A"),
                "cid",
            ),
            (
                "query A { __typename } query B { User { _docID { __typename } } }",
                Some("A"),
                "_docID",
            ),
            (
                "query A { __typename } query B { _jsonConflicts(collection: \"User\", docID: \"123\", field: \"data\") { path { __typename } } }",
                Some("A"),
                "path",
            ),
        ];
        for (query, operation, field) in cases {
            let mut request = QueryRequest::new(query);
            if let Some(operation) = operation {
                request = request.with_operation_name(operation);
            }
            let result = runner.execute(request).await;
            let diagnostic = format!("Field \"{field}\" must not have a selection");
            assert!(
                result.errors.iter().any(|error| error.message.contains(&diagnostic)),
                "{query}: {result:?}"
            );
            #[cfg(not(feature = "introspection"))]
            assert_eq!(
                result.errors[0].message,
                format!("introspection error: {diagnostic} because it has no subfields.")
            );
        }
        let valid = runner
            .execute(
                QueryRequest::new("query A { __typename } query B { User { _docID } _commits { signature { identity } } }")
                    .with_operation_name("A"),
            )
            .await;
        assert!(valid.errors.is_empty(), "{valid:?}");
        assert_eq!(valid.data, Some(json!({"__typename": "Query"})));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn operation_names_are_unique_before_selection() {
    workers::block_on(async {
        let runner = runner();
        for (query, duplicate) in [
            (
                "query A { first: __typename } query A { second: __typename }",
                "A",
            ),
            (
                "query A { kind: __typename } query B { __typename } query B { __typename }",
                "B",
            ),
        ] {
            let result = runner
                .execute(QueryRequest::new(query).with_operation_name("A"))
                .await;
            assert_eq!(result.errors.len(), 1, "{result:?}");
            assert_eq!(
                result.errors[0].message,
                format!("introspection error: operation {duplicate} is defined twice")
            );
        }
        let result = runner
            .execute(
                QueryRequest::new("query A { first: __typename } query B { second: __typename }")
                    .with_operation_name("B"),
            )
            .await;
        assert!(result.errors.is_empty(), "{result:?}");
        assert_eq!(result.data, Some(json!({"second": "Query"})));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn directives_are_checked_before_inclusion_and_selection() {
    workers::block_on(async {
        let runner = runner();
        let cases = [
            #[cfg(not(feature = "introspection"))]
            ("query A { __typename @bogus }", "Unknown directive \"bogus\""),
            (
                "query A { __typename ... on Query @skip(if: true) { _commits @bogus { cid } } }",
                "Unknown directive \"bogus\"",
            ),
            (
                "query A { __typename } query B @skip(if: true) { __typename }",
                "Directive \"skip\" may not be used on \"QUERY\"",
            ),
            (
                "query A { __typename ... on Query @skip(if: true) { _commits @deprecated { cid } } }",
                "Directive \"deprecated\" may not be used on \"FIELD\"",
            ),
        ];
        for (query, message) in cases {
            let result = runner.execute(QueryRequest::new(query).with_operation_name("A")).await;
            assert_eq!(result.errors.len(), 1, "{query}: {result:?}");
            assert_eq!(result.errors[0].message, format!("introspection error: {message}"));
        }
        let result = runner.execute(QueryRequest::new(
            "{ kind: __typename @include(if: true) hidden: __typename @skip(if: true) }",
        )).await;
        assert!(result.errors.is_empty(), "{result:?}");
        assert_eq!(result.data, Some(json!({"kind": "Query"})));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn each_operation_must_use_its_own_variables() {
    workers::block_on(async {
        let runner = runner();
        for (request, message) in [
            (
                QueryRequest::new("query($x: Int = 1) { __typename }"),
                "Variable \"$x\" is not used",
            ),
            (
                QueryRequest::new(
                    "query A($x: Boolean! = true) { __typename ... @include(if: $x) { other: __typename } } query B($x: Boolean! = true) { __typename }",
                ).with_operation_name("A"),
                "Variable \"$x\" is not used by operation \"B\"",
            ),
        ] {
            let result = runner.execute(request).await;
            assert_eq!(result.errors.len(), 1, "{result:?}");
            assert_eq!(result.errors[0].message, format!("introspection error: {message}{VALIDATION_SUFFIX}"));
        }
        for query in [
            "query($x: Boolean! = true) { __typename ...A @skip(if: true) } fragment A on Query { ...B } fragment B on Query { ... @include(if: $x) { other: __typename } }",
            "query A { __typename } query B($id: ID! = \"one\") { User(filter: {_docID: {_in: [$id]}}) { _docID } }",
        ] {
            let mut request = QueryRequest::new(query);
            if query.starts_with("query A") {
                request = request.with_operation_name("A");
            }
            let result = runner.execute(request).await;
            assert!(result.errors.is_empty(), "{result:?}");
            assert_eq!(result.data, Some(json!({"__typename": "Query"})));
        }
    })
    .unwrap();
}

#[cfg(not(feature = "introspection"))]
#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn variable_references_require_unique_local_declarations() {
    workers::block_on(async {
        let runner = runner();
        for (query, message) in [
            (
                "{ kind: __typename @include(if: $show) }",
                "Variable \"$show\" is not defined",
            ),
            (
                "query($x: Boolean!) { kind: __typename @include(if: $show) yes: __typename @include(if: $x) }",
                "Variable \"$show\" is not defined",
            ),
            (
                "query($show: Boolean! = true, $show: Boolean! = false) { kind: __typename @include(if: $show) }",
                "There can only be one variable named \"$show\"",
            ),
        ] {
            let result = runner
                .execute(QueryRequest::new(query).with_variables(json!({"show": true, "x": true})))
                .await;
            assert_eq!(result.errors.len(), 1, "{result:?}");
            assert_eq!(result.errors[0].message, format!("introspection error: {message}"));
        }
        let request = QueryRequest::new(
            "query A($show: Boolean!) { kind: __typename @include(if: $show) } query B($show: Boolean!) { other: __typename @include(if: $show) }",
        )
        .with_operation_name("A")
        .with_variables(json!({"show": true}));
        let result = runner.execute(request).await;
        assert!(result.errors.is_empty(), "{result:?}");
        assert_eq!(result.data, Some(json!({"kind": "Query"})));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn directive_defaults_do_not_replace_supplied_invalid_values() {
    workers::block_on(async {
        let runner = runner();
        let query = "query($skip: Boolean! = false) { __typename ...F @skip(if: $skip) } fragment F on Query { kind: __typename }";
        for value in [Value::Null, json!("bad"), json!(1), json!([]), json!({})] {
            let result = runner
                .execute(QueryRequest::new(query).with_variables(json!({"skip": value})))
                .await;
            assert!(result.has_errors(), "{:?}", result.data);
        }
        for (variables, expected) in [
            (json!({}), json!({"__typename": "Query", "kind": "Query"})),
            (json!({"skip": false}), json!({"__typename": "Query", "kind": "Query"})),
            (json!({"skip": true}), json!({"__typename": "Query"})),
        ] {
            let result = runner
                .execute(QueryRequest::new(query).with_variables(variables))
                .await;
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.data, Some(expected));
        }
        #[cfg(not(feature = "introspection"))]
        {
            let query = "query($skip: Boolean! = false) { __typename @skip(if: $skip) }";
            for value in [Value::Null, json!("bad")] {
                let result = runner.execute(QueryRequest::new(query).with_variables(json!({"skip": value}))).await;
                assert!(result.has_errors(), "{:?}", result.data);
            }
            let result = runner.execute(QueryRequest::new(query)).await;
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.data, Some(json!({"__typename": "Query"})));
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn skipped_fragments_do_not_hide_included_occurrences() {
    workers::block_on(async {
        let runner = runner();
        for query in [
            "{ __typename ...F @skip(if: true) ...F } fragment F on Query { kind: __typename }",
            "{ __typename ...F ...F @skip(if: true) } fragment F on Query { kind: __typename }",
            "{ __typename ...A ...B } fragment A on Query { ...F ...F } fragment B on Query { ...F } fragment F on Query { kind: __typename }",
        ] {
            let result = runner.execute(QueryRequest::new(query)).await;
            assert!(result.errors.is_empty(), "{query}: {:?}", result.errors);
            assert_eq!(result.data, Some(json!({"__typename": "Query", "kind": "Query"})));
        }
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn fragment_depth_is_independent_of_commit_field_nesting() {
    let mut query = "query($skip: Boolean! = false) { _commits {".to_string();
    for _ in 0..15 {
        query.push_str("heads {");
    }
    query.push_str("...F0");
    for _ in 0..17 {
        query.push('}');
    }
    for index in 0..18 {
        query.push_str(&format!(
            " fragment F{index} on Commit {{ ...F{} }}",
            index + 1
        ));
    }
    query.push_str(" fragment F18 on Commit { cid @skip(if: $skip) }");
    let document = graphql_parser::parse_query::<String>(&query).unwrap();
    let collections = [];
    crate::query_parse::fragment_depth::check(
        &document.definitions,
        QueryLimits::default().max_fragment_nesting,
    )
    .unwrap();
    crate::query_parse::variable_positions_disabled::check(&document, &collections).unwrap();
    #[cfg(feature = "introspection")]
    {
        let schema = super::introspection::build_introspection_schema(&collections).unwrap();
        crate::query_parse::variable_positions::check(&document, &schema).unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn unmodeled_roots_are_refused_as_natively() {
    workers::block_on(async {
        let empty = QueryRunner::with_provider(
            MockFetcher::new(),
            Arc::new(StaticCollectionProvider::new(vec![])),
        );
        for (other, message) in [
            (
                "mutation B { __typename }",
                "Schema is not configured for mutations.",
            ),
            (
                "query B { ...F } fragment F on Mutation { __typename }",
                if cfg!(feature = "introspection") {
                    "Unknown type \"Mutation\"."
                } else {
                    "Unknown type \"Mutation\""
                },
            ),
        ] {
            let query = format!("query A {{ __typename }} {other}");
            let result = empty
                .execute(QueryRequest::new(query).with_operation_name("A"))
                .await;
            let error = &result.errors.first().expect("browser refusal").message;
            assert!(error.ends_with(message), "{result:?}");
        }
        for operation in ["A", "B"] {
            let query = "query A { __typename } subscription B { __typename }";
            let result = runner()
                .execute(QueryRequest::new(query).with_operation_name(operation))
                .await;
            assert_eq!(result.errors.len(), 1, "{result:?}");
            assert_eq!(
                result.errors[0].message,
                "Cannot query field \"__typename\" on type \"Subscription\"."
            );
        }
        let result = runner()
            .execute(
                QueryRequest::new("query A { __typename } mutation B { __typename }")
                    .with_operation_name("A"),
            )
            .await;
        assert!(result.errors.is_empty(), "{result:?}");
        assert_eq!(result.data, Some(json!({"__typename": "Query"})));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn empty_operation_name_and_supplied_variables_follow_the_declaration() {
    workers::block_on(async {
        let runner = runner();
        let result = runner
            .execute(QueryRequest::new("{ __typename }").with_operation_name(""))
            .await;
        assert_eq!(
            result.data,
            Some(json!({"__typename":"Query"})),
            "{result:?}"
        );
        let ordinary = runner
            .execute(QueryRequest::new("query Read { User { _docID } }").with_operation_name(""))
            .await;
        assert!(ordinary.has_errors(), "{ordinary:?}");
        #[cfg(feature = "introspection")]
        for value in [json!(1), Value::Null, json!("bad")] {
            let result = runner
                .execute(
                    QueryRequest::new("query($x: Int!) { __typename User(limit: $x) { _docID } }")
                        .with_variables(json!({"x":value})),
                )
                .await;
            if value == json!(1) {
                assert_eq!(
                    result.data,
                    Some(json!({"__typename":"Query", "User":[]})),
                    "{result:?}"
                );
            } else {
                assert_eq!(
                    result.errors[0].message,
                    r#"introspection error: Variable "$x" has an invalid value for type "Int!"."#
                );
            }
        }
    })
    .unwrap();
}
