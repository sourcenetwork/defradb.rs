use super::{selected_operation_is_subscription, selected_operation_is_subscription_with_limits};

#[test]
fn semantic_errors_do_not_change_the_selected_operation_kind() {
    assert!(selected_operation_is_subscription(
        "subscription { _join { label } }",
        None,
    ));
    assert!(selected_operation_is_subscription(
        "subscription { _nope { label } }",
        None,
    ));
}

#[test]
fn routing_uses_the_selected_operation_not_the_first_keyword() {
    let document = "query Read { Doc { label } } subscription Watch { _join { label } }";
    assert!(selected_operation_is_subscription(document, Some("Watch")));
    assert!(!selected_operation_is_subscription(document, Some("Read")));
    assert!(!selected_operation_is_subscription(
        document,
        Some("Missing")
    ));
    assert!(!selected_operation_is_subscription(document, None));
    assert!(!selected_operation_is_subscription(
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
        assert!(!selected_operation_is_subscription(document, None));
    }
}

#[test]
fn multiple_expanded_roots_keep_plain_transport() {
    for document in [
        "subscription { Doc { label } Other { label } }",
        "subscription { ...Fields } fragment Fields on Subscription { Doc { label } Other { label } }",
        "subscription { ... on Subscription { Doc { label } Other { label } } }",
    ] {
        assert!(!selected_operation_is_subscription(document, None), "{document}");
    }
    assert!(!selected_operation_is_subscription(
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
        assert!(
            selected_operation_is_subscription(document, None),
            "{document}"
        );
    }
}

#[test]
fn routing_honors_fragment_cycles_and_the_nodes_nesting_limit() {
    assert!(!selected_operation_is_subscription(
        "subscription { ...Loop } fragment Loop on Subscription { ...Loop }",
        None,
    ));
    let document = "subscription { ...Outer } fragment Outer on Subscription { ...Inner } fragment Inner on Subscription { Doc { label } }";
    assert!(selected_operation_is_subscription(document, None));
    assert!(!selected_operation_is_subscription_with_limits(
        document,
        None,
        crate::QueryLimits {
            max_fragment_nesting: 1,
            ..Default::default()
        },
    ));
}
