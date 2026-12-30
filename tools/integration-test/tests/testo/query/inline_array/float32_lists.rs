use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.query.inline_array.filter.any")]
#[mantra_macros::req_test("go.query.inline_array.filter.all")]
#[mantra_macros::req_test("go.query.inline_array.filter.none")]
fn float32_list_quantifiers_distinguish_empty_lists_null_lists_and_null_elements() {
    let mut actions = vec![AddCollection {
        sdl: "type Users { name: String requiredElements: [Float32!] nullableElements: [Float32] }"
            .into(),
        ..Default::default()
    }
    .into()];
    let users = [
        json!({ "name": "A", "requiredElements": [2],    "nullableElements": [2] }),
        json!({ "name": "B", "requiredElements": [0, 2], "nullableElements": [0, 2] }),
        json!({ "name": "C", "requiredElements": [0],    "nullableElements": [0] }),
        json!({ "name": "D", "requiredElements": [],     "nullableElements": [] }),
        json!({ "name": "E", "requiredElements": null,   "nullableElements": [null, 2] }),
        json!({ "name": "F", "requiredElements": null,   "nullableElements": null }),
    ];
    let stored_lists = Request {
        request: "{ Users(order: {name: ASC}) { name requiredElements nullableElements } }".into(),
        expected_data: json!({ "Users": users }),
        ..Default::default()
    };
    for user in users.into_iter().rev() {
        actions.push(
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(user),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(stored_lists.into());

    for (filter, names) in [
        ("requiredElements: {_any: {_gt: 1}}", &["A", "B"][..]),
        ("requiredElements: {_all: {_gt: 1}}", &["A", "D"]),
        ("requiredElements: {_none: {_gt: 1}}", &["C", "D"]),
        ("nullableElements: {_any: {_gt: 1}}", &["A", "B", "E"]),
        ("nullableElements: {_all: {_gt: 1}}", &["A", "D"]),
        ("nullableElements: {_none: {_gt: 1}}", &["C", "D"]),
    ] {
        let rows: Vec<_> = names.iter().map(|name| json!({ "name": name })).collect();
        actions.push(
            Request {
                request: format!(
                    "{{ Users(filter: {{{filter}}}, order: {{name: ASC}}) {{ name }} }}"
                )
                .into(),
                expected_data: json!({ "Users": rows }),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}
