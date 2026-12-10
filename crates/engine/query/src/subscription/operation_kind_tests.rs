use super::selected_operation_is_subscription;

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
