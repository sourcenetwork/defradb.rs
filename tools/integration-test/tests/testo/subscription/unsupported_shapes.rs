use integration_test::actions::{AddCollection, SubscriptionRequest};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

const CLIENTS: &[ClientType] = &[
    ClientType::InProcess,
    ClientType::RustHttp,
    ClientType::GoHttp,
];

fn open_refusal(request: &str, error: &str) -> TestCase {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Doc { label: String }".into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "stream".into(),
                request: Some(request.into()),
                expected_error: Some(error.into()),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn top_level_aggregate_subscription_is_refused_on_open() {
    open_refusal(
        "subscription { COUNT(Doc: {}) }",
        "Cannot query field \"COUNT\" on type \"Subscription\".",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn document_updates_subscription_is_refused_on_open() {
    open_refusal(
        r#"subscription { _documentUpdates(collection: "Doc") { head entries { cursor } } }"#,
        "Cannot query field \"_documentUpdates\" on type \"Subscription\".",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn cursor_subscription_is_refused_on_open() {
    open_refusal(
        "subscription { _cursor { Doc(order: {label: ASC}) { label } } }",
        "Cannot query field \"_cursor\" on type \"Subscription\".",
    )
    .execute();
}
