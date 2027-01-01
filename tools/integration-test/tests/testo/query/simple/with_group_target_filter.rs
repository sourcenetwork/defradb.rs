//! A predicate on one target must not filter its siblings or the member list.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn check(id: &'static str, request: &str, group: Value) {
    let user = |age: i64, selected: bool| AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({
            "Name":"Alice", "Verified":true, "Team":"A", "Age":age, "Selected":selected
        })),
        ..Default::default()
    };
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: "type Users { Name: String Verified: Boolean Team: String Age: Int Selected: Boolean }".into(),
                ..Default::default()
            }.into(),
            user(10, false).into(),
            user(30, true).into(),
            Request {
                request: request.into(),
                expected_data: json!({"Users":[{"Name":"Alice", "GROUP":[group]}]}),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }.execute();
}

#[test]
#[mantra_macros::req_test("defra.query.group.target_filter")]
fn a_regrouped_sum_keeps_its_own_members() {
    check(
        integration_test::scenario_id!(),
        "{ Users(groupBy: [Name]) { Name GROUP(groupBy: [Verified]) {
            Verified
            older: SUM(GROUP: {field: Age, filter: {Age: {_gt: 20}}})
            all: SUM(GROUP: {field: Age})
            younger: SUM(GROUP: {field: Age, filter: {Age: {_lt: 20}}})
            none: SUM(GROUP: {field: Age, filter: {Age: {_gt: 40}}})
            GROUP(order: {Age: ASC}) { Age }
        } } }",
        json!({"Verified":true, "older":30, "all":40, "younger":10, "none":0,
               "GROUP":[{"Age":10},{"Age":30}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.group.target_filter")]
fn third_level_sums_keep_independent_filters() {
    check(
        integration_test::scenario_id!(),
        "{ Users(groupBy: [Name]) { Name GROUP(groupBy: [Verified]) {
            Verified GROUP(groupBy: [Team]) {
                Team
                older: SUM(GROUP: {field: Age, filter: {Age: {_gt: 20}}})
                younger: SUM(GROUP: {field: Age, filter: {Age: {_lt: 20}}})
                none: SUM(GROUP: {field: Age, filter: {Age: {_gt: 40}}})
                all: SUM(GROUP: {field: Age})
                members: COUNT(GROUP: {})
            }
        } } }",
        json!({"Verified":true, "GROUP":[{"Team":"A", "older":30, "younger":10,
               "none":0, "all":40, "members":2}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.group.target_filter")]
fn each_nested_reducer_filters_before_reading_its_field() {
    check(
        integration_test::scenario_id!(),
        "{ Users(groupBy: [Name]) { Name GROUP(groupBy: [Verified]) {
            Verified
            picked: COUNT(GROUP: {filter: {Selected: {_eq: true}}})
            mean: AVG(GROUP: {field: Age, filter: {Selected: {_eq: true}}})
            least: MIN(GROUP: {field: Age, filter: {Selected: {_eq: true}}})
            most: MAX(GROUP: {field: Age, filter: {Selected: {_eq: false}}})
            missing: MIN(GROUP: {field: Age, filter: {Age: {_gt: 40}}})
            members: COUNT(GROUP: {})
        } } }",
        json!({"Verified":true, "picked":1, "mean":30, "least":30, "most":10,
               "missing":null, "members":2}),
    );
}
