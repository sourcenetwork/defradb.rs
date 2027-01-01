use super::*;

#[test]
#[mantra_macros::req_test("defra.query.cursor.fragment_path")]
fn cursor_wrapper_and_page_info_use_separate_paths() {
    let query = "query { _cursor { ...Page } } fragment Page on CursorQuery { User(first: 1) { name } _pageInfo { ...Status } } fragment Status on PageInfo { hasNext }";
    let limits = crate::QueryLimits {
        max_fragment_nesting: 1,
        ..Default::default()
    };
    super::super::parse_request_with_limits(query, None, None, limits).unwrap();
    let shared = "query { _cursor { ...Page } } fragment Page on CursorQuery { User(first: 1) { ...C ...A } } fragment A on User { ...B } fragment B on User { ...C } fragment C on User { name }";
    let limit = crate::QueryLimits {
        max_fragment_nesting: 2,
        ..Default::default()
    };
    assert!(super::super::parse_request_with_limits(shared, None, None, limit).is_err());
    let limit = crate::QueryLimits {
        max_fragment_nesting: 3,
        ..Default::default()
    };
    super::super::parse_request_with_limits(shared, None, None, limit).unwrap();
    let deep = "query { _cursor { ...Page } } fragment Page on CursorQuery { ...Nested } fragment Nested on CursorQuery { User(first: 1) { name } }";
    assert!(super::super::parse_request_with_limits(deep, None, None, limits).is_err());
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn ordinary_depth_ignores_inline_wrappers() {
    let document = graphql_parser::parse_query::<String>(
        "{ User { ... on User { ... on User { _docID } } } }",
    )
    .unwrap();
    check_selected(&document.definitions, None, 0).unwrap();
    assert!(check(&document.definitions, 1).is_err());
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn ordinary_depth_refuses_duplicate_fragments_before_walking() {
    for body in ["name", "...A"] {
        let query = format!(
            "{{ User {{ ...A }} }} fragment A on User {{ _docID }} fragment A on User {{ {body} }}"
        );
        let document = graphql_parser::parse_query::<String>(&query).unwrap();
        assert_eq!(
            check_selected(&document.definitions, None, 32)
                .unwrap_err()
                .to_string(),
            "introspection error: fragment A is defined twice"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn selected_depth_checks_every_shared_path_but_not_other_operations() {
    let document = graphql_parser::parse_query::<String>(
        "query Read { ...C ...A } query Kind { __typename } fragment A on Query { ...B } fragment B on Query { ...C } fragment C on Query { User { _docID } }",
    ).unwrap();
    check_selected(&document.definitions, Some("Kind"), 0).unwrap();
    assert!(check_selected(&document.definitions, Some("Read"), 2).is_err());
    check_selected(&document.definitions, Some("Read"), 3).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn shared_fragment_bodies_are_summarized_once() {
    let document = graphql_parser::parse_query::<String>(
        "{ ...A ...B } fragment A on Query { ...C ...C } fragment B on Query { ...C } fragment C on Query { __typename }",
    ).unwrap();
    check(&document.definitions, 2).unwrap();
    let depths = analyze(&document.definitions);
    assert_eq!(depths.completed.len(), 3);
    assert_eq!(depths.heights.len(), 3);
    assert_eq!(depths.maximum, 2);
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn fields_do_not_consume_fragment_depth() {
    let document = graphql_parser::parse_query::<String>(
        "{ User { friend { friend { ...A } } } } fragment A on User { ...B } fragment B on User { name }",
    ).unwrap();
    check(&document.definitions, 2).unwrap();
    assert!(check(&document.definitions, 1).is_err());
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn a_deeper_shared_path_is_not_hidden() {
    for query in [
        "{ ...C ...A } fragment A on Query { ...B } fragment B on Query { ...C } fragment C on Query { __typename }",
        "{ ...A ...C } fragment A on Query { ...B } fragment B on Query { ...C } fragment C on Query { __typename }",
    ] {
        let document = graphql_parser::parse_query::<String>(query).unwrap();
        assert!(check(&document.definitions, 2).is_err());
        check(&document.definitions, 3).unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn every_operation_contributes_to_the_maximum() {
    let document = graphql_parser::parse_query::<String>(
        "query A { __typename } query B { ...F } fragment F on Query { ...G } fragment G on Query { __typename }",
    ).unwrap();
    assert!(check(&document.definitions, 1).is_err());
    check(&document.definitions, 2).unwrap();
}
