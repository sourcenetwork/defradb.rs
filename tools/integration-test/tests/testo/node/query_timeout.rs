//! A write that outlasts the node's query timeout fails with an error that
//! names the setting to raise.

use integration_test::actions::{AddCollection, NewNode, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.node.query_timeout.names_the_setting")]
fn a_write_past_the_query_timeout_names_the_setting_to_raise() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                query_timeout_secs: Some(1),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type Book {
                        text: String
                        text_v: [Float32!] @embedding(fields: ["text"], provider: "ollama", model: "slow-embed", url: "http://localhost:11434/api")
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Book(input: {text: "War and Peace"}) { _docID } }"#
                    .into(),
                expected_error: Some(
                    "query execution timed out after 1 second; raise or turn off the node's \
                     query timeout: api.query_timeout in its config, with_query_timeout on its \
                     NodeBuilder, or query_timeout_secs in its C options"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Book { text } }".into(),
                expected_data: json!({ "Book": [] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
