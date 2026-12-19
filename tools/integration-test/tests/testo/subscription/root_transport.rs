use integration_test::actions::{
    Actions, AddCollection, SubscriptionHttpError, SubscriptionRequest, SubscriptionTransport,
};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn multiple_root_subscriptions_keep_plain_json_transport() {
    let cases = [
        ("subscription { Doc { label } Other { label } }", None),
        ("subscription { ...Fields } fragment Fields on Subscription { Doc { label } Other { label } }", None),
        ("subscription { ... on Subscription { Doc { label } Other { label } } }", None),
        ("query Read { Doc { label } } subscription Watch { Doc { label } Other { label } }", Some("Watch")),
    ];
    scenario(
        integration_test::scenario_id!(),
        cases.map(|(query, operation)| SubscriptionRequest {
            request: Some(query.into()),
            expected_http_error: Some(SubscriptionHttpError {
                operation_name: operation.map(str::to_owned),
                transport: SubscriptionTransport::Json,
                message: "parse error: subscription must have exactly one root field".into(),
            }),
            ..Default::default()
        }),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn root_fragment_cycle_and_budget_errors_keep_plain_json_transport() {
    let limit = query::QueryLimits::default().max_fragment_nesting;
    let mut deep = "subscription { ...F0 }".to_owned();
    for depth in 0..limit {
        deep.push_str(&format!(
            " fragment F{depth} on Subscription {{ ...F{} }}",
            depth + 1,
        ));
    }
    deep.push_str(&format!(
        " fragment F{limit} on Subscription {{ Doc {{ label }} }}"
    ));
    scenario(
        integration_test::scenario_id!(),
        [
            (
                "subscription { ...Loop } fragment Loop on Subscription { ...Loop }".into(),
                "parse error: Cannot spread fragment \"Loop\" within itself.".into(),
            ),
            (
                "subscription { Doc { ...A } } fragment A on Doc { ...B } fragment B on Doc { ...A }".into(),
                "parse error: Cannot spread fragment \"A\" within itself via B.".into(),
            ),
            (
                deep,
                format!("parse error: query nests fragments more than {limit} deep; raise the node's api.query_max_fragment_nesting (--query-max-fragment-nesting) to allow it"),
            ),
        ].map(|(query, message)| SubscriptionRequest {
            request: Some(query.into()),
            expected_http_error: Some(SubscriptionHttpError {
                operation_name: None,
                transport: SubscriptionTransport::Json,
                message,
            }),
            ..Default::default()
        }),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn inline_depth_and_missing_roots_keep_sse_error_responses() {
    let depth = query::QueryLimits::default().max_fragment_nesting + 1;
    let deep = format!(
        "subscription {{ {}_join {{ label }}{} }}",
        "... on Subscription { ".repeat(depth),
        " }".repeat(depth),
    );
    scenario(
        integration_test::scenario_id!(),
        [
            (deep, "_join"),
            ("subscription { _nope { label } }".into(), "_nope"),
        ]
        .map(|(query, root)| SubscriptionRequest {
            request: Some(query.into()),
            expected_http_error: Some(SubscriptionHttpError {
                operation_name: None,
                transport: SubscriptionTransport::Sse,
                message: format!("Cannot query field \"{root}\" on type \"Subscription\"."),
            }),
            ..Default::default()
        }),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn nested_fragment_budget_errors_stay_on_sse() {
    let limit = query::QueryLimits::default().max_fragment_nesting;
    let mut document = "subscription { Doc { ...F0 } }".to_owned();
    for depth in 0..limit {
        document.push_str(&format!(
            " fragment F{depth} on Doc {{ ...F{} }}",
            depth + 1
        ));
    }
    document.push_str(&format!(" fragment F{limit} on Doc {{ label }}"));
    scenario(
        integration_test::scenario_id!(),
        [SubscriptionRequest {
            request: Some(document.into()),
            expected_http_error: Some(SubscriptionHttpError {
                operation_name: None,
                transport: SubscriptionTransport::Sse,
                message: format!("parse error: query nests fragments more than {limit} deep; raise the node's api.query_max_fragment_nesting (--query-max-fragment-nesting) to allow it"),
            }),
            ..Default::default()
        }],
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn repeated_root_fragments_keep_sse_transport() {
    let mut dag = "subscription { ...F0 ...F0 }".to_owned();
    for level in 0..8 {
        dag.push_str(&format!(
            " fragment F{level} on Subscription {{ ...F{} ...F{} }}",
            level + 1,
            level + 1,
        ));
    }
    dag.push_str(" fragment F8 on Subscription { _nope { label } }");
    scenario(
        integration_test::scenario_id!(),
        [SubscriptionRequest {
            request: Some(dag.into()),
            expected_http_error: Some(SubscriptionHttpError {
                operation_name: None,
                transport: SubscriptionTransport::Sse,
                message: "Cannot query field \"_nope\" on type \"Subscription\".".into(),
            }),
            ..Default::default()
        }],
    )
    .execute();
}

fn scenario<I>(id: &'static str, requests: I) -> TestCase
where
    I: IntoIterator<Item = SubscriptionRequest>,
{
    let mut actions = vec![AddCollection {
        sdl: "type Doc { label: String } type Other { label: String }".into(),
        ..Default::default()
    }
    .into()];
    actions.extend(requests.into_iter().map(Actions::from));
    TestCase {
        id,
        client_types: Some(&[ClientType::RustHttp]),
        ..TestCase::from_actions(actions)
    }
}
