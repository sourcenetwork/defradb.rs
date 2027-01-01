use super::selected_operation_is_subscription_with_limits;

fn routes_to_stream(query: &str, operation_name: Option<&str>) -> bool {
    selected_operation_is_subscription_with_limits(
        query,
        operation_name,
        crate::QueryLimits::default(),
    )
}

#[test]
fn semantic_errors_do_not_change_the_selected_operation_kind() {
    assert!(routes_to_stream("subscription { _join { label } }", None,));
    assert!(routes_to_stream("subscription { _nope { label } }", None,));
}

#[test]
fn routing_uses_the_selected_operation_not_the_first_keyword() {
    let document = "query Read { Doc { label } } subscription Watch { _join { label } }";
    assert!(routes_to_stream(document, Some("Watch")));
    assert!(!routes_to_stream(document, Some("Read")));
    assert!(!routes_to_stream(document, Some("Missing")));
    assert!(!routes_to_stream(document, None));
    assert!(!routes_to_stream(
        "subscription Watch { Doc { label } } query Watch { Doc { label } }",
        Some("Watch"),
    ));
}

#[test]
fn malformed_and_non_subscription_documents_do_not_select_a_stream() {
    for document in [
        "subscription {",
        "{ Doc { label } }",
        "query { Doc { label } }",
    ] {
        assert!(!routes_to_stream(document, None));
    }
}

#[test]
fn multiple_expanded_roots_keep_plain_transport() {
    for document in [
        "subscription { Doc { label } Other { label } }",
        "subscription { ...Fields } fragment Fields on Subscription { Doc { label } Other { label } }",
        "subscription { ... on Subscription { Doc { label } Other { label } } }",
    ] {
        assert!(!routes_to_stream(document, None), "{document}");
    }
    assert!(!routes_to_stream(
        "query Read { Doc { label } } subscription Watch { Doc { label } Other { label } }",
        Some("Watch"),
    ));
}

#[test]
fn single_fragment_roots_keep_semantic_errors_on_sse() {
    for document in [
        "subscription { ...Fields } fragment Fields on Subscription { _join { label } }",
        "subscription { ... on Subscription { SIMILARITY { label } } }",
    ] {
        assert!(routes_to_stream(document, None), "{document}");
    }
}

#[test]
fn routing_honors_fragment_cycles_and_the_nodes_nesting_limit() {
    assert!(!routes_to_stream(
        "subscription { ...Loop } fragment Loop on Subscription { ...Loop }",
        None,
    ));
    assert!(!routes_to_stream(
        "subscription { Doc { ...A } } fragment A on Doc { ...B } fragment B on Doc { ...A }",
        None,
    ));
    let document = "subscription { ...Outer } fragment Outer on Subscription { ...Inner } fragment Inner on Subscription { Doc { label } }";
    assert!(routes_to_stream(document, None));
    assert!(!selected_operation_is_subscription_with_limits(
        document,
        None,
        crate::QueryLimits {
            max_fragment_nesting: 1,
            ..Default::default()
        },
    ));
}

#[test]
fn inline_wrappers_do_not_use_the_named_fragment_budget() {
    let limits = crate::QueryLimits::default();
    let depth = limits.max_fragment_nesting + 1;
    let document = format!(
        "subscription {{ {}Doc {{ label }}{} }}",
        "... on Subscription { ".repeat(depth),
        " }".repeat(depth),
    );
    assert!(selected_operation_is_subscription_with_limits(
        &document, None, limits
    ));
    crate::subscription::validate_subscription_with_limits(&document, None, limits).unwrap();
}

#[test]
fn nested_fragment_depth_is_checked_after_routing() {
    let limits = crate::QueryLimits {
        max_fragment_nesting: 1,
        ..Default::default()
    };
    let document = "subscription { Doc { ...Outer } } fragment Outer on Doc { ...Inner } fragment Inner on Doc { label }";
    assert!(selected_operation_is_subscription_with_limits(
        document, None, limits
    ));
    crate::subscription::validate_subscription_with_limits(document, None, limits).unwrap();
    let error =
        crate::query_parse::parse_request_with_limits(document, None, None, limits).unwrap_err();
    assert_eq!(
        error.to_string(),
        crate::query_parse::fragment_nesting_error(1).to_string()
    );
}

#[test]
fn repeated_root_spreads_count_every_repeat_like_the_parser() {
    assert!(routes_to_stream(
        "subscription { ...F } fragment F on Subscription { Doc { label } }",
        None,
    ));
    assert!(!routes_to_stream(
        "subscription { ...F ...F } fragment F on Subscription { Doc { label } }",
        None,
    ));
    assert!(!routes_to_stream(
        "subscription { Doc { label } Doc { label } }",
        None,
    ));
}

#[test]
fn a_subscription_of_the_wrong_arity_keeps_the_whole_document_on_the_plain_path() {
    let document =
        "subscription Watch { Doc { label } } subscription Bad { Doc { label } Other { label } }";
    assert!(!routes_to_stream(document, Some("Watch")));
    assert!(!routes_to_stream(document, Some("Bad")));
    assert!(routes_to_stream(
        "subscription Watch { Doc { label } } subscription Other { Other { label } }",
        Some("Watch"),
    ));
}
