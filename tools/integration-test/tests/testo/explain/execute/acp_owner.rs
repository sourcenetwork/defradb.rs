use integration_test::actions::Request;
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::acp_support::{private_collection, private_doc, private_policy};

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
fn execute_explain_owner_keeps_ordinary_scan_counters() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            private_policy().into(),
            private_collection().into(),
            private_doc("secret", "secret").into(),
            private_doc("a", "a").into(),
            private_doc("b", "b").into(),
            Request {
                request:
                    "query @explain(type: execute) { Users(filter: {name: {_eq: \"a\"}}) { name } }"
                        .into(),
                expected_data: json!(m::explain_scan(json!({
                    "filterMatches": 1,
                    "docFetches": 3,
                    "fieldFetches": 3,
                    "iterations": 2,
                    "indexFetches": 0,
                    "sizeOfResult": 1,
                }))),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
