use integration_test::actions::{AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn read(fields: &str, expected: Value) -> Request {
    Request {
        request: format!("{{ Sample {{ {fields} }} }}").into(),
        expected_data: json!({"Sample": [expected]}),
        ..Default::default()
    }
}

fn update(patch: Value) -> UpdateDoc {
    UpdateDoc {
        collection: "Sample".into(),
        doc_id: Text::reference("row"),
        doc_map: patch,
        expected_data: json!({}),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.query.inline_array.aggregate_inputs")]
fn array_sum_ignores_a_colliding_alias() {
    let fields = "scores: marker total: SUM(scores: {})";
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Sample { scores: [Int!] marker: Int extras: [Int!] }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Sample".into(),
                doc_map: Some(json!({"scores":[2,3], "marker":40, "extras":[7]})),
                common: Common {
                    capture: captures([("row", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read(fields, json!({"scores":40,"total":5})).into(),
            read(
                "total: SUM(scores: {}) scores: marker",
                json!({"scores":40,"total":5}),
            )
            .into(),
            read(
                "tag: marker total: SUM(scores: {})",
                json!({"tag":40,"total":5}),
            )
            .into(),
            read(
                "scores: marker values: scores total: SUM(scores: {})",
                json!({"scores":40,"values":[2,3],"total":5}),
            )
            .into(),
            read(
                "scores: marker total: SUM(scores: {}, extras: {}) n: COUNT(scores: {})",
                json!({"scores":40,"total":12,"n":2}),
            )
            .into(),
            update(json!({"marker":90})).into(),
            read(fields, json!({"scores":90,"total":5})).into(),
            update(json!({"scores":[]})).into(),
            read(fields, json!({"scores":90,"total":0})).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.inline_array.aggregate_inputs")]
fn an_aggregate_alias_does_not_replace_a_joined_array_input() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Sample { scores: [Int!] marker: Int extras: [Int!] owner: Owner }
                      type Owner { name: String }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Sample".into(),
                doc_map: Some(json!({"scores":[2,3], "marker":40, "extras":[7]})),
                ..Default::default()
            }
            .into(),
            // The owner join builds its scan mapping before every aggregate
            // output has been added. The middle COUNT cannot replace the array.
            read(
                "owner { name } total: SUM(scores: {}) scores: COUNT(extras: {}) n: COUNT(scores: {})",
                json!({"owner":null,"total":5,"scores":1,"n":2}),
            )
            .into(),
            read(
                "scores: marker total: SUM(scores: {})",
                json!({"scores":40,"total":5}),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
