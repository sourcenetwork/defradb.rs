//! A subscription that carries a client origin tag skips the updates made by
//! requests that carry the same tag, and still receives every other update.
//! Go has no origin tag and ignores the `x-defradb-origin` header, so its
//! tagged subscriber receives its own writes too.

use integration_test::actions::{AddCollection, Request, SubscriptionRequest};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

const SUBSCRIPTION: &str = "subscription { User { _docID name age } }";

fn user(name: &str, age: i64) -> Value {
    json!({ "data": { "User": [{ "_docID": m::doc_id(), "name": name, "age": age }] } })
}

fn add(name: &str, age: i64, origin: Option<&str>) -> Request {
    Request {
        request: format!(
            r#"mutation {{ add_User(input: {{name: "{name}", age: {age}}}) {{ name }} }}"#
        )
        .into(),
        origin: origin.map(str::to_owned),
        expected_data: json!({ "add_User": [{ "name": name }] }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.events.origin.skip-own")]
fn a_subscription_skips_the_updates_its_own_origin_made() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String age: Int }".into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "own".into(),
                request: Some(SUBSCRIPTION.into()),
                origin: Some("writer".into()),
                expected_count: Some(2),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "other".into(),
                request: Some(SUBSCRIPTION.into()),
                expected_count: Some(4),
                ..Default::default()
            }
            .into(),
            add("John", 27, Some("writer")).into(),
            Request {
                request: r#"mutation { update_User(filter: {name: {_eq: "John"}}, input: {age: 28}) { name } }"#
                    .into(),
                origin: Some("writer".into()),
                expected_data: json!({ "update_User": [{ "name": "John" }] }),
                ..Default::default()
            }
            .into(),
            add("Addo", 31, Some("another-writer")).into(),
            add("Kim", 40, None).into(),
            SubscriptionRequest {
                subscription: "other".into(),
                expected_data: json!({
                    "events": [user("John", 27), user("John", 28), user("Addo", 31), user("Kim", 40)],
                }),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "own".into(),
                expected_data: json!({ "events": [user("Addo", 31), user("Kim", 40)] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
