//! Both ends of a self relation arrive together, on one new version.

use integration_test::actions::{
    AddCollection, AddDoc, ListIndexes, NewNode, PatchCollection, Request, Restart,
};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn mentor_patch(many: bool) {
    let opposite = if many { "[Person]" } else { "Person" };
    let indexes = if many {
        json!([])
    } else {
        json!([m::object(json!({
            "Description": m::object(json!({
                "Name": "Person__mentorID_ASC", "ID": 1, "Kind": 0, "Unique": true,
                "Fields": [m::object(json!({"Name":"_mentorID", "Descending":false}))]
            }))
        }))])
    };
    let list = ListIndexes {
        collection: "Person".into(),
        expected_data: json!({"indexes":indexes}),
        ..Default::default()
    };
    let mut people = vec![
        json!({"name":"Ada", "_mentorID":null}),
        json!({"name":"Ben", "_mentorID":m::r("mentor")}),
    ];
    if many {
        people.push(json!({"name":"Cal", "_mentorID":m::r("mentor")}));
    }
    TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Person { name: String }".into(),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: json!([
                {"op":"add", "path":"/Person/Fields/-", "value":{
                    "Name":"mentor", "Kind":"Person", "RelationName":"pair", "IsPrimary":true
                }},
                {"op":"add", "path":"/Person/Fields/-", "value":{
                    "Name":"mentee", "Kind":opposite, "RelationName":"pair"
                }}
            ])
            .to_string()
            .into(),
            ..Default::default()
        }
        .into(),
        list.clone().into(),
        AddDoc {
            collection: "Person".into(),
            doc_map: Some(json!({"name":"Ada"})),
            common: Common {
                capture: captures([("mentor", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Person".into(),
            doc_map: Some(json!({"name":"Ben", "_mentorID":m::r("mentor")})),
            ..Default::default()
        }
        .into(),
        Restart::default().into(),
        list.into(),
        AddDoc {
            collection: "Person".into(),
            doc_map: Some(json!({"name":"Cal", "_mentorID":m::r("mentor")})),
            expected_error: (!many)
                .then(|| "can not index a doc's field(s) that violates unique index".into()),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ Person(order: {name: ASC}) { name _mentorID } }".into(),
            expected_data: json!({"Person":people}),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.relation.patch_self")]
fn a_patched_mentor_is_unique_after_restart() {
    mentor_patch(false);
}

#[test]
#[mantra_macros::req_test("defra.index.relation.patch_self")]
fn a_patched_mentor_can_have_many_mentees() {
    mentor_patch(true);
}
