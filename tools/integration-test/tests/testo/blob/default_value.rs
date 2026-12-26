//! A `Blob` field's `@default` is written for a document that omits the field
//! (`go.mutation.add.default_values`).

use integration_test::actions::{AddDoc, Request};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::add;

/// The BLAKE3 CIDv1 of the five bytes `hello`.
const HELLO: &str = "bafkr4ihkr4ld3m4gqkjf4reryxsy2s5tkbxprqkow6fin2iiyvreuzzab4";

/// Go's Blob is a hex string, so the object read and base64 default are Rust's.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("go.mutation.add.default_values")]
fn a_blob_default_is_written_for_a_document_that_omits_it() {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            add(
                r#"type Recording { title: String audio: Blob @default(value: "aGVsbG8=") }"#
                    .to_owned(),
            ),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "talk" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Recording { title audio { hash size bytes } } }".into(),
                expected_data: json!({
                    "Recording": [{
                        "title": "talk",
                        "audio": { "hash": HELLO, "size": 5, "bytes": "aGVsbG8=" }
                    }]
                }),
                common: Common {
                    compare: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
