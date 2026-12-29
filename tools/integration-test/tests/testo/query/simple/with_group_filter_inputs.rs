use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.query.simple.group.filter_inputs")]
fn group_predicates_do_not_require_a_member_projection() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { Age: Int Name: String Points: Int }".into(),
                ..Default::default()
            }.into(),
            AddDoc {
                collection:"Users".into(),
                docs:Some(vec![
                    json!({"Age":32,"Name":"Bob","Points":50}),
                    json!({"Age":32,"Name":"John","Points":10}),
                    json!({"Age":19,"Name":"Alice","Points":80}),
                ]),
                ..Default::default()
            }.into(),
            Request {
                request:r#"{ Users(groupBy: [Age]) { Age COUNT(GROUP: {filter: {Name: {_eq: "John"}}}) } }"#.into(),
                expected_data:json!({"Users":m::unordered(json!([{"Age":32,"COUNT":1},{"Age":19,"COUNT":0}]))}),
                ..Default::default()
            }.into(),
            Request {
                request:r#"{ Users(groupBy: [Age]) { Age COUNT(GROUP: {filter: {Name: {_eq: "John"}}}) GROUP { Name } } }"#.into(),
                expected_data:json!({"Users":m::unordered(json!([
                    {"Age":32,"COUNT":1,"GROUP":m::unordered(json!([{"Name":"Bob"},{"Name":"John"}]))},
                    {"Age":19,"COUNT":0,"GROUP":[{"Name":"Alice"}]}
                ]))}),
                ..Default::default()
            }.into(),
            Request {
                request:r#"{ Users(groupBy: [Age]) {
                    Age mean: AVG(GROUP: {field: Points, filter: {_or: [{Name: {_eq: "John"}}, {Name: {_eq: "Alice"}}]}})
                } }"#.into(),
                expected_data:json!({"Users":m::unordered(json!([{"Age":32,"mean":10.0},{"Age":19,"mean":80.0}]))}),
                ..Default::default()
            }.into(),
            Request {
                request:r#"{ Users(groupBy: [Age]) { Age COUNT(GROUP: {filter: {Missing: {_eq: "John"}}}) } }"#.into(),
                expected_error:Some("In field \"Missing\": Unknown field.".into()),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }.execute();
}
