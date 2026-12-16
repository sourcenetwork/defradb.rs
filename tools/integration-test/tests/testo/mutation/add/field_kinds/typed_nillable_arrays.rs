//! Lists given for nillable-element array fields are stored whole, every
//! element in order (`defra.document.typed_nillable_arrays`; before Go
//! 9015737fe, Go dropped a typed Go slice silently).

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{AddCollection, AddDoc, NewIndex, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.document.typed_nillable_arrays")]
fn string_and_datetime_lists_fill_nillable_element_arrays() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Block { cids: [String]  times: [DateTime] }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Block".into(),
            doc_map: Some(json!({
                "cids": ["bafyA", "bafyB", "bafyC"],
                "times": ["2026-07-07T12:00:00Z", "2026-07-08T12:00:00Z"],
            })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Block { cids times } }".into(),
            expected_data: json!({ "Block": [{
                "cids": ["bafyA", "bafyB", "bafyC"],
                "times": ["2026-07-07T12:00:00Z", "2026-07-08T12:00:00Z"],
            }] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.document.datetime_array_roundtrip")]
fn an_unrelated_update_preserves_stored_datetime_arrays() {
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Event { name: String at: [DateTime!] maybe: [DateTime] }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Event".into(),
                doc_map: Some(json!({
                    "name": "before",
                    "at": ["2026-07-08T12:00:00.123456789Z", "2026-07-07T12:00:00Z"],
                    "maybe": [null, "2026-07-10T12:00:00.987654321Z", "2026-07-09T12:00:00Z"],
                })),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { update_Event(filter: {name: {_eq: "before"}}, input: {name: "after"}) { name } }"#.into(),
                expected_data: json!({ "update_Event": [{ "name": "after" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Event { name at maybe } }".into(),
                expected_data: json!({ "Event": [{
                    "name": "after",
                    "at": ["2026-07-08T12:00:00.123456789Z", "2026-07-07T12:00:00Z"],
                    "maybe": [null, "2026-07-10T12:00:00.987654321Z", "2026-07-09T12:00:00Z"],
                }] }),
                ..Default::default()
            }
            .into(),
            // Build synchronously from the stored document, then use a
            // DateTime element lookup rather than resending the array.
            NewIndex {
                collection: "Event".into(),
                index: IndexSpec {
                    name: "Event_at_ASC".into(),
                    fields: vec![IndexField {
                        name: "at".into(),
                        descending: false,
                    }],
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { Event(filter: {at: {_any: {_eq: "2026-07-08T12:00:00.123456789Z"}}}) { name } }"#.into(),
                expected_data: json!({ "Event": [{ "name": "after" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { Event(filter: {at: {_any: {_eq: "2026-07-08T12:00:00.123456788Z"}}}) { name } }"#.into(),
                expected_data: json!({ "Event": [] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
