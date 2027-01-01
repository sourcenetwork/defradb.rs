use integration_test::actions::{AddCollection, AddDoc, SubscriptionRequest};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const CLIENTS: &[ClientType] = &[
    ClientType::InProcess,
    ClientType::RustHttp,
    ClientType::GoHttp,
];

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn similarity_subscription_is_refused_on_open() {
    open_refusal(
        integration_test::scenario_id!(),
        "subscription { SIMILARITY { label } }",
        "Cannot query field \"SIMILARITY\" on type \"Subscription\".",
    )
    .execute();
}

fn open_refusal(id: &'static str, request: &str, error: &str) -> TestCase {
    TestCase {
        id,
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
        integration_test::scenario_id!(),
        "subscription { COUNT(Doc: {}) }",
        "Cannot query field \"COUNT\" on type \"Subscription\".",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn document_updates_subscription_is_refused_on_open() {
    open_refusal(
        integration_test::scenario_id!(),
        r#"subscription { _documentUpdates(collection: "Doc") { head entries { cursor } } }"#,
        "Cannot query field \"_documentUpdates\" on type \"Subscription\".",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn cursor_subscription_is_refused_on_open() {
    open_refusal(
        integration_test::scenario_id!(),
        "subscription { _cursor { Doc(order: {label: ASC}) { label } } }",
        "Cannot query field \"_cursor\" on type \"Subscription\".",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn encrypted_query_subscription_is_refused_on_open() {
    open_refusal(
        integration_test::scenario_id!(),
        "subscription { encrypted_Doc { docIDs } }",
        "Cannot query field \"encrypted_Doc\" on type \"Subscription\".",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn unknown_underscore_subscription_is_refused_on_open() {
    open_refusal(
        integration_test::scenario_id!(),
        "subscription { _nope { label } }",
        "Cannot query field \"_nope\" on type \"Subscription\".",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.filter.input-validation")]
fn underscore_collection_filters_are_validated_on_open() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type _Doc { label: String }".into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "stream".into(),
                request: Some("subscription { _Doc(filter: {nope: {_eq: 1}}) { label } }".into()),
                expected_error: Some("In field \"nope\": Unknown field.".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn join_root_subscription_is_refused_on_open() {
    open_refusal(
        integration_test::scenario_id!(),
        "subscription { _join { label } }",
        "Cannot query field \"_join\" on type \"Subscription\".",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.collection.skip-other")]
fn underscore_collection_skips_another_collections_update() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        actions: vec![
            AddCollection {
                sdl: "type _Doc { label: String } type Other { label: String }".into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "stream".into(),
                request: Some("subscription { _Doc { label } }".into()),
                expected_count: Some(1),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Other".into(),
                doc_map: Some(json!({"label": "elsewhere"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "_Doc".into(),
                doc_map: Some(json!({"label": "here"})),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "stream".into(),
                expected_data: json!({"events": [{"data": {"_Doc": [{"label": "here"}]}}]}),
                expected_skipped: Some(1),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn underscore_collection_subscription_delivers_updates() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type _Doc { label: String }".into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "stream".into(),
                request: Some("subscription { _Doc { label } }".into()),
                expected_count: Some(1),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "_Doc".into(),
                doc_map: Some(json!({"label": "here"})),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "stream".into(),
                expected_data: json!({"events": [{"data": {"_Doc": [{"label": "here"}]}}]}),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
