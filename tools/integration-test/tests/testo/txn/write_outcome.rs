//! A refused write says it did not run (`defra.http.write-outcome`).

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.http.write-outcome")]
fn a_refused_graphql_write_carries_aborted() {
    TestCase {
        client_types: Some(&[ClientType::RustHttp]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type User { name: String @index(unique: true) }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "alice" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "mutation { add_User(input: {name: \"alice\"}) { _docID } }".into(),
                expected_error: Some("a document with the given ID already exists".into()),
                expected_error_extensions: json!({
                    "code": "DOCUMENT_ALREADY_EXISTS",
                    "outcome": "aborted",
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { User { name } }".into(),
                expected_data: json!({ "User": [{ "name": "alice" }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
