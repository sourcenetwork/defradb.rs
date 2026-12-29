use integration_test::actions::{AddCollection, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.mutation.field_kinds.float32_range")]
fn overflowing_float32_inputs_leave_no_writes() {
    let mut actions = vec![
        AddCollection {
            sdl: "type Sample { label: String score: Float32 required: [Float32!] optional: [Float32] wide: Float64 }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_Sample(input: {label: "original", score: 1, required: [2], optional: [null, 3], wide: 1e39}) { label wide } }"#.into(),
            expected_data: json!({"add_Sample": [{"label": "original", "wide": 1e39}]}),
            ..Default::default()
        }
        .into(),
    ];
    for number in ["1e39", "-1e39"] {
        for (field, value, position) in [
            ("score", number.to_owned(), ""),
            ("required", format!("[1, {number}]"), "In element #1: "),
            ("optional", format!("[null, {number}]"), "In element #1: "),
        ] {
            for op in ["add_Sample(", "update_Sample(filter: {}, "] {
                actions.push(
                    Request {
                        request: format!(r#"mutation {{ {op}input: {{label: "changed", {field}: {value}}}) {{ label }} }}"#).into(),
                        expected_error: Some(format!(r#"In field "{field}": {position}Expected type "Float32", found {number}."#).into()),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }
    }
    actions.push(
        Request {
            request: "query { Sample { label score required optional wide } }".into(),
            expected_data: json!({"Sample": [{"label": "original", "score": 1, "required": [2], "optional": [null, 3], "wide": 1e39}]}),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "mutation { update_Sample(filter: {}, input: {wide: -1e39}) { wide } }".into(),
            expected_data: json!({"update_Sample": [{"wide": -1e39}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}
