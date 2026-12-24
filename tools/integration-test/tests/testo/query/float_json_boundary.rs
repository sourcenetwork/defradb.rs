//! Check the signed boundary and negative zero on Rust clients after JSON
//! parsing, without pinning wire tokens. Go's `encoding/json` spells both
//! boundary projections differently.

use integration_test::actions::{AddCollection, AddDoc, NewNode, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.query.aggregate.sum.signed_boundary")]
fn top_level_sum_signed_boundary() {
    check_top_level_sum_boundary(true);
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.sum.signed_boundary")]
fn top_level_sum_signed_boundary_volcano() {
    check_top_level_sum_boundary(false);
}

fn check_top_level_sum_boundary(compiled_queries: bool) {
    TestCase {
        id: if compiled_queries {
            "query.sum-boundary-compiled"
        } else {
            "query.sum-boundary-volcano"
        },
        actions: vec![
            NewNode {
                compiled_queries: Some(compiled_queries),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Value { amount: Float integer: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Value".into(),
                doc_map: Some(json!({
                    "amount": (1_u64 << 63) as f64, "integer": i64::MAX
                })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { f: SUM(Value: {field: amount}) i: SUM(Value: {field: integer}) }"
                    .into(),
                expected_data: json!({"f": m::number_text(&json!((1_u64 << 63) as f64).to_string()), "i": i64::MAX}),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.float_json_boundary")]
fn float_json_boundary_preserves_value_and_zero_sign() {
    check_float_json_boundary("query.float-json-boundary", true);
}

#[test]
#[mantra_macros::req_test("defra.query.float_json_boundary")]
fn volcano_float_sum_can_return_to_the_signed_range() {
    check_float_json_boundary("query.float-json-boundary-volcano", false);
}

fn check_float_json_boundary(id: &'static str, compiled_queries: bool) {
    let boundary = (1_u64 << 63) as f64;
    let half_boundary = (1_u64 << 62) as f64;
    let grouped_sum = m::number_text(&json!(boundary).to_string());
    TestCase {
        id,
        actions: vec![
            NewNode {
                compiled_queries: Some(compiled_queries),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type Reading {
                        batch: String
                        sample: Int
                        boundary: Float
                        negativeZero: Float
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Reading".into(),
                doc_map: Some(json!({
                    "batch": "direct",
                    "sample": i64::MAX,
                    "boundary": boundary,
                    "negativeZero": -0.0,
                })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Reading { boundary negativeZero } }".into(),
                expected_data: json!({ "Reading": [{
                    "boundary": m::number_text("9223372036854775808"),
                    "negativeZero": m::number_text("-0.0"),
                }] }),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Reading".into(),
                doc_map: Some(
                    json!({ "batch": "split", "sample": i64::MAX, "boundary": half_boundary }),
                ),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Reading".into(),
                doc_map: Some(json!({ "batch": "split", "sample": 0, "boundary": half_boundary })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Reading".into(),
                docs: Some(vec![
                    json!({ "batch": "inside", "sample": i64::MAX, "boundary": boundary }),
                    json!({ "batch": "inside", "sample": 0, "boundary": -half_boundary }),
                    json!({ "batch": "fractional", "sample": i64::MAX, "boundary": 1.25 }),
                    json!({ "batch": "fractional", "sample": 0, "boundary": 1.25 }),
                ]),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Reading(groupBy: [batch]) {
                            batch
                            f: SUM(GROUP: {field: boundary})
                            i: SUM(GROUP: {field: sample})
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "Reading": m::unordered(json!([
                    { "batch": "direct", "f": grouped_sum, "i": i64::MAX },
                    { "batch": "split", "f": grouped_sum, "i": i64::MAX },
                    { "batch": "inside", "f": m::number_text("4611686018427387904"), "i": i64::MAX },
                    { "batch": "fractional", "f": m::number_text("2.5"), "i": i64::MAX },
                ])) }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
