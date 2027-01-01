use super::{around, capture_end, collection, doc, page, query, rows};
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn traverse(a: Value, b: Value) {
    let first = json!({"name":"A","custom":a});
    let second = json!({"name":"B","custom":b});
    let mut actions = vec![
        collection("type User { name: String custom: JSON @index }"),
        doc(second.clone()),
        doc(first.clone()),
        query(
            "{ User(order:{custom:ASC}) { name custom } }",
            json!({"User":[first,second]}),
        )
        .into(),
    ];
    let forward = "first:1, order:{custom:ASC}";
    let fields = "name custom";
    actions.extend([
        capture_end(
            page(forward, None, fields, rows(json!([first]), true, false)),
            "a",
        ),
        page(
            forward,
            Some(Text::reference("a")),
            fields,
            rows(json!([second]), false, true),
        )
        .into(),
        capture_end(
            page(
                "last:1, order:{custom:ASC}",
                None,
                fields,
                rows(json!([second]), false, true),
            ),
            "b",
        ),
        query(
            around(
                "{ _cursor { User(last:1,before:\"",
                "b",
                "\",order:{custom:ASC}) { name custom }
                 _pageInfo { hasNext hasPrev startCursor endCursor } } }",
            ),
            rows(json!([first]), true, false),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.json_boundary")]
fn a_boolean_token_does_not_repeat_its_boundary() {
    traverse(json!(false), json!(true));
}

#[test]
#[mantra_macros::req_test("defra.cursor.json_boundary")]
fn an_object_token_resumes_in_both_directions() {
    traverse(json!({"x":1}), json!({"x":2}));
}

#[test]
#[mantra_macros::req_test("defra.cursor.json_boundary")]
fn multiple_json_leaves_still_make_one_row() {
    traverse(json!([1, 2, 3]), json!([5, 6]));
}
