use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn user(name: &str, points: i64) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": name, "points": points })),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.mutation.counter_result")]
fn a_filtered_counter_update_returns_the_new_total() {
    let mut actions = vec![
        AddCollection {
            sdl: "type Users { name: String points: Int @crdt(type: pncounter) }".into(),
            ..Default::default()
        }
        .into(),
        user("John", 5),
        user("Meg", 11),
    ];
    for (delta, total) in [(3, 8), (-4, 4)] {
        actions.push(Request {
            request: format!(
                r#"mutation {{ update_Users(filter: {{name: {{_eq: "John"}}}}, input: {{points: {delta}}}) {{ _docID points }} }}"#
            ).into(),
            expected_data: json!({ "update_Users": [{ "_docID": m::r("John"), "points": total }] }),
            ..Default::default()
        }.into());
        actions.push(
            Request {
                request: "query { Users(order: {name: ASC}) { _docID name points } }".into(),
                expected_data: json!({ "Users": [
                { "_docID": m::r("John"), "name": "John", "points": total },
                { "_docID": m::r("Meg"), "name": "Meg", "points": 11 }
            ] }),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase::from_actions(actions).execute();
}
