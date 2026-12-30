use integration_test::actions::{AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn read_list(expected: Value) -> Request {
    Request {
        request: Text::concat([
            Text::from(r#"query { Item(docID: ""#),
            Text::reference("doc"),
            Text::from(r#"") { _docID values } }"#),
        ]),
        expected_data: json!({ "Item": [{ "_docID": m::r("doc"), "values": expected }] }),
        common: Common {
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn clear_list(id: &'static str, kind: &str, initial: Value) {
    let mut actions = vec![
        AddCollection {
            sdl: format!("type Item {{ values: [{kind}] }}").into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "values": initial })),
            common: Common {
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        read_list(initial).into(),
    ];
    for values in [Value::Null, json!([]), json!([null]), Value::Null] {
        actions.push(
            UpdateDoc {
                collection: "Item".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({ "values": values }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
        );
        actions.push(read_list(values).into());
    }
    TestCase {
        id,
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.mutation.update.nillable_arrays")]
fn clear_boolean_list() {
    clear_list(
        integration_test::scenario_id!(),
        "Boolean",
        json!([true, null, false]),
    );
}

#[test]
#[mantra_macros::req_test("go.mutation.update.nillable_arrays")]
fn clear_float_list() {
    clear_list(
        integration_test::scenario_id!(),
        "Float",
        json!([1.5, null, 2.5]),
    );
}

#[test]
#[mantra_macros::req_test("go.mutation.update.nillable_arrays")]
fn clear_int_list() {
    clear_list(integration_test::scenario_id!(), "Int", json!([1, null, 3]));
}

#[test]
#[mantra_macros::req_test("go.mutation.update.nillable_arrays")]
fn clear_string_list() {
    clear_list(
        integration_test::scenario_id!(),
        "String",
        json!(["a", null, "b"]),
    );
}
