//! Ordinary GraphQL edits run on every client. The native document API can
//! also reach the CRDT limit without a shallower parser or HTTP envelope.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn a_refused_json_replacement_keeps_the_previous_value() {
    use document::{Document, NormalValue};
    use schema::{CType, CollectionBuilder, FieldDescription, FieldKind};

    let collection = CollectionBuilder::new("Note", "bafytest")
        .field(FieldDescription::new(
            "1",
            "meta",
            FieldKind::json(),
            CType::Json,
        ))
        .field(FieldDescription::new(
            "2",
            "plain",
            FieldKind::json(),
            CType::LwwRegister,
        ))
        .build();
    let mut note = Document::new(collection);
    let nested = |depth| {
        NormalValue::Json(
            (0..depth).fold(json!(1), |inner, _| serde_json::Value::Array(vec![inner])),
        )
    };
    note.set("meta", nested(128)).unwrap();
    let error = note.set("meta", nested(129)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "JSON value nests 129 containers; maximum is 128"
    );
    assert_eq!(note.get("meta"), Some(&nested(128)));
    note.set("plain", nested(129)).unwrap();
    assert_eq!(note.get("plain"), Some(&nested(129)));
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn nested_json_round_trips_and_accepts_a_local_patch() {
    let original = json!({
        "catalog": {"items": [[{"name": "tea"}], []], "label": "pantry"},
        "draft": false,
    });
    let patched = json!({
        "catalog": {"items": [[{"name": "coffee"}]], "label": "pantry"},
        "draft": false,
    });

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"type Note { meta: JSON @crdt(type: "json") }"#.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({"meta": original})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Note { meta } }".into(),
                expected_data: json!({"Note": [{"meta": original}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation {
                    update_Note(filter: {}, input: {
                        set: {meta: {catalog: {items: [[{name: "coffee"}]]}}}
                    }) { meta }
                }"#
                .into(),
                expected_data: json!({"update_Note": [{"meta": patched}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation {
                    update_Note(filter: {}, input: {
                        delete: {meta: ["catalog", "missing", "name"]}
                    }) { meta }
                }"#
                .into(),
                expected_data: json!({"update_Note": [{"meta": patched}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Note { meta } }".into(),
                expected_data: json!({"Note": [{"meta": patched}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
