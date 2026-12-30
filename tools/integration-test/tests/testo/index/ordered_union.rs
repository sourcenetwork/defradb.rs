use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.index.order.union")]
fn branch_order_cannot_choose_the_first_row() {
    let mut actions = vec![AddCollection {
        sdl: "type User { age: Int @index }".into(),
        ..Default::default()
    }
    .into()];
    for age in [55, 19, 31] {
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"age":age})),
                ..Default::default()
            }
            .into(),
        );
    }
    for branches in [
        "[{age:{_eq:55}},{age:{_eq:19}}]",
        "[{age:{_eq:19}},{age:{_eq:55}}]",
        "[{age:{_eq:55}},{age:{_eq:19}},{age:{_eq:55}}]",
    ] {
        for (direction, first, second) in [("ASC", 19, 55), ("DESC", 55, 19)] {
            let args = format!("filter:{{_or:{branches}}},order:{{age:{direction}}}");
            actions.push(Request {
                request: format!("{{ all:User({args}){{age}} first:User({args},limit:1){{age}} second:User({args},offset:1,limit:1){{age}} }}").into(),
                expected_data: json!({"all":[{"age":first},{"age":second}],"first":[{"age":first}],"second":[{"age":second}]}),
                ..Default::default()
            }.into());
        }
    }
    actions.push(Request {
        request: "query @explain(type: execute) { User(filter:{_or:[{age:{_eq:55}},{age:{_eq:19}}]},order:{age:ASC},limit:1){age} }".into(),
        expected_data: m::explain_scan(json!({"indexFetches":2})),
        ..Default::default()
    }.into());
    TestCase::from_actions(actions).execute();
}
