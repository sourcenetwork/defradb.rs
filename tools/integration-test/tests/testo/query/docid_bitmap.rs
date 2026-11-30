//! Per-collection DocID bitmap behavior (`defra.docid_bitmap.count`).

use integration_test::actions::{Actions, AddCollection, AddDoc, DeleteDoc, Request};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn count(value: u64) -> Actions {
    Request {
        request: "query { COUNT(User: {}) }".into(),
        expected_data: json!({ "COUNT": value }),
        common: Common {
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn add(name: &str, capture: Option<&str>) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name })),
        common: Common {
            capture: capture
                .map_or_else(Default::default, |capture| captures([(capture, "/docID")])),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn count_tracks_live_documents() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        count(0),
        add("alice", Some("alice")),
        add("bob", Some("bob")),
        count(2),
        DeleteDoc {
            collection: "User".into(),
            doc_id: Text::reference("alice"),
            ..Default::default()
        }
        .into(),
        count(1),
        Request {
            request: "mutation { truncate_User }".into(),
            expected_data: json!({ "truncate_User": true }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        count(0),
        add("carol", None),
        count(1),
    ])
    .execute();
}
