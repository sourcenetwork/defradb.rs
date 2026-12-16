//! A document's state that changes because a block's verdict changed reaches
//! its subscribers as an ordinary update event.

use integration_test::actions::SubscriptionRequest;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::common::{grant, judged, revoke, start, write, Action, CLIENTS};

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.events")]
fn a_verdict_change_reaches_a_subscriber_as_an_update() {
    let mut actions = start(1, "draft");
    actions.extend([
        grant(1, "n", "writer", 2, Ok(false)),
        write(2, "first", None),
        SubscriptionRequest {
            subscription: "sub0".into(),
            request: Some("subscription { Notes { text } }".into()),
            expected_count: Some(1),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        revoke(1, "n", "writer", 2, true),
        judged(),
        SubscriptionRequest {
            subscription: "sub0".into(),
            expected_data: json!({
                "events": [{ "data": { "Notes": [{ "text": "draft" }] } }],
            }),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}
