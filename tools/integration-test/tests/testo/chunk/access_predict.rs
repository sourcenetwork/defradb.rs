//! A prediction over a chunk collection whose parent is under a policy
//! reports the cap, not a count of chunks the caller may not read
//! (`defra.explain.predict`).

use integration_test::actions::Request;
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::access_support::alice_owns_an_article;
use super::support::CHUNKS;

#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn a_chunk_prediction_under_a_gated_parent_reports_the_cap() {
    let mut actions = alice_owns_an_article();
    actions.push(
        Request {
            request: format!("query @explain(type: predict) {{ {CHUNKS} {{ hash }} }}").into(),
            expected_data: json!({
                "explain": m::object(json!({
                    "prediction": m::object(json!({ "rowsScanned": 1024, "bounded": true }))
                }))
            }),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
