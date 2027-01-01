//! A node credential follows its trusted endpoint on both mutation paths.

use integration_test::actions::{
    embedding_model_url, AddCollection, EmbeddingModel, NewNode, Request, EMBEDDING_CAPTURE,
};
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn check_credentials(id: &'static str, trusted: bool) {
    let endpoint = embedding_model_url();
    let trusted_endpoint = if trusted {
        endpoint.clone()
    } else {
        format!("{endpoint}/other-provider")
    };
    let authorization = trusted.then(|| "Bearer test-node-key".to_string());
    TestCase {
        id,
        without_db: true,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            NewNode {
                embedding_endpoint: Some(trusted_endpoint),
                embedding_api_key: Some("test-node-key".to_string()),
                ..Default::default()
            }
            .into(),
            EmbeddingModel::default().into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from("type Article { body: String body_v: [Float32!] @embedding(fields: [\"body\"], "),
                    Text::reference(EMBEDDING_CAPTURE),
                    Text::from(") }"),
                ]),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Article(input: {body: "rivers"}) { body } }"#.into(),
                expected_data: json!({"add_Article": [{"body": "rivers"}]}),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                expected_data: json!({"embedded": ["rivers\n"]}),
                expected_authorizations: Some(vec![authorization.clone()]),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { update_Article(filter: {body: {_eq: "rivers"}}, input: {body: "music"}) { body } }"#.into(),
                expected_data: json!({"update_Article": [{"body": "music"}]}),
                ..Default::default()
            }
            .into(),
            EmbeddingModel {
                expected_data: json!({"embedded": ["music\n"]}),
                expected_authorizations: Some(vec![authorization.clone(), authorization]),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection.embedding.write_api_key")]
fn a_schema_endpoint_receives_no_node_key_on_create_or_update() {
    check_credentials(integration_test::scenario_id!(), false);
}

#[test]
#[mantra_macros::req_test("defra.collection.embedding.write_api_key")]
fn the_node_endpoint_receives_its_key_on_create_and_update() {
    check_credentials(integration_test::scenario_id!(), true);
}
