use super::*;

#[test]
fn shared_fragments_are_expanded_once() {
    let execution = execute_inner(
        "{ __typename ...A ...B } fragment A on Query { ...F ...F } fragment B on Query { ...F } fragment F on Query { kind: __typename }",
        None, None, &[], QueryLimits::default(),
    ).unwrap();
    assert_eq!(execution.expansions, 3);
    assert_eq!(
        execution.data,
        serde_json::json!({"__typename": "Query", "kind": "Query"})
    );
}
