use integration_test::actions::{
    Actions, AddCollection, AddDoc, PatchCollection, Request, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn user(name: &str) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": name })),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn increment(delta: i64) -> Actions {
    UpdateDoc {
        collection: "Users".into(),
        doc_id: Text::reference("John"),
        doc_map: json!({ "points": delta }),
        expected_data: json!({}),
        ..Default::default()
    }
    .into()
}

fn users(points: Option<i64>) -> Actions {
    Request {
        request: "query { Users(order: {name: ASC}) { _docID name points } }".into(),
        expected_data: json!({ "Users": [
            { "_docID": m::r("John"), "name": "John", "points": points },
            { "_docID": m::r("Meg"), "name": "Meg", "points": null }
        ] }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.crdt.valid")]
fn a_counter_added_to_existing_documents_accumulates_from_zero() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Users { name: String }".into(),
            ..Default::default()
        }
        .into(),
        user("Meg"),
        user("John"),
        PatchCollection {
            patch: r#"[{
                "op": "add", "path": "/Users/Fields/-",
                "value": {"Name": "points", "Kind": "Int", "Typ": 4}
            }]"#
            .into(),
            ..Default::default()
        }
        .into(),
        users(None),
        increment(5),
        users(Some(5)),
        increment(-2),
        users(Some(3)),
    ])
    .execute();
}
