use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn user(id: &str, name: &str, age: i32) -> AddDoc {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "Name": name, "Age": age })),
        common: Common {
            capture: captures([(id, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn quoted_id(id: &str) -> Text {
    Text::concat([Text::from("\""), Text::reference(id), Text::from("\"")])
}

fn id_list(ids: &[&str]) -> Text {
    let mut parts = vec![Text::from("[")];
    for (index, id) in ids.iter().enumerate() {
        if index != 0 {
            parts.push(Text::from(", "));
        }
        parts.push(quoted_id(id));
    }
    parts.push(Text::from("]"));
    Text::concat(parts)
}

fn filtered(operator: &str, operand: Text, users: Value) -> Request {
    Request {
        request: Text::concat([
            Text::from("query { Users(filter: {_docID: {"),
            Text::from(operator),
            Text::from(": "),
            operand,
            Text::from("}}) { _docID Name } }"),
        ]),
        expected_data: json!({ "Users": users }),
        common: Common {
            unordered_documents: vec!["/data/Users".into()],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("go.query.simple.doc-id.filter")]
fn negated_filters_return_the_complement() {
    let john = json!({ "_docID": m::r("doc0"), "Name": "John" });
    let bob = json!({ "_docID": m::r("doc1"), "Name": "Bob" });
    let alice = json!({ "_docID": m::r("doc2"), "Name": "Alice" });
    let selected = ["doc0", "doc2"];

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { Name: String Age: Int }".into(),
                ..Default::default()
            }
            .into(),
            user("doc0", "John", 21).into(),
            user("doc1", "Bob", 32).into(),
            user("doc2", "Alice", 40).into(),
            filtered("_neq", quoted_id("doc0"), json!([bob, alice])).into(),
            filtered("_in", id_list(&selected), json!([john, alice])).into(),
            filtered("_nin", id_list(&selected), json!([bob])).into(),
            filtered("_nin", id_list(&[]), json!([john, bob, alice])).into(),
            filtered("_nin", id_list(&["doc0", "doc1", "doc2"]), json!([])).into(),
        ],
        ..Default::default()
    }
    .execute();
}
