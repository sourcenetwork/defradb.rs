use super::*;

#[test]
fn shared_fragments_are_expanded_once() {
    let document = crate::query_parse::parse_document(
        "{ __typename ...A ...B } fragment A on Query { ...F ...F } fragment B on Query { ...F } fragment F on Query { kind: __typename }",
    ).unwrap();
    let execution = execute_inner(&document, None, None, &[], QueryLimits::default()).unwrap();
    assert_eq!(execution.expansions, 3);
    assert_eq!(
        execution.data,
        serde_json::json!({"__typename": "Query", "kind": "Query"})
    );
}
