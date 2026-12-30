use integration_test::actions::{AddCollection, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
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
                        expected_error: Some(format!(r#"In field "{field}": {position}Expected type "Float32", found {number}."#)),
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
            request: "mutation { update_Sample(filter: {}, input: {required: [-3.4028234663852886e38, 3.4028234663852886e38], wide: -1e39}) { required wide } }".into(),
            expected_data: json!({"update_Sample": [{"required": [-3.4028235e38, 3.4028235e38], "wide": -1e39}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.field_kinds.float32_range")]
fn float32_overflow_names_the_first_element_zero() {
    TestCase {
        id: integration_test::scenario_id!(),
        // Go v1.2.0 reports #1 for this input. Rust reports the list index.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Sample { required: [Float32!] }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "mutation { add_Sample(input: {required: [1e39]}) { required } }".into(),
                expected_error: Some(
                    r#"In field "required": In element #0: Expected type "Float32", found 1e39."#
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Sample { required } }".into(),
                expected_data: json!({"Sample": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
