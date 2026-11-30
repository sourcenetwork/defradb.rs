//! Prediction-mode validation matches execution.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{AddCollection, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn invalid_request_is_rejected_like_execution() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query @explain(type: predict) { User { missing } }"#.into(),
                expected_error: Some("Cannot query field \"missing\" on type \"User\".".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
