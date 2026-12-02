use integration_test::actions::{
    AddCollection, AddDoc, GetCollections, NewNode, NodeEmbedding, Request,
};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

// Go has no type-level `@embedding` or node embedding defaults yet
// (sourcenetwork/defradb#5095).
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn generated_vector_length(test: TestCase, sdl: &str, length: u64) -> TestCase {
    let mut test = test;
    test.actions.extend([
        AddCollection {
            sdl: sdl.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "Rivers" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Article { title_v } }".into(),
            result_types: Some(json!({ "/Article/0/title_v": "float32Array" })),
            expected_data: json!({ "Article": [{ "title_v": m::length(length) }] }),
            ..Default::default()
        }
        .into(),
    ]);
    test
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_field_inherits_its_collections_settings() {
    generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            ..Default::default()
        },
        r#"
            type Article @embedding(provider: "openai", model: "text-embedding-3-small", url: "https://api.openai.com/v1") {
                title: String
                title_v: [Float32!] @embedding(fields: ["title"])
            }
        "#,
        1536,
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_field_overrides_its_collections_settings() {
    generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            ..Default::default()
        },
        r#"
            type Article @embedding(provider: "ollama", model: "nomic-embed-text", url: "http://localhost:11434/api") {
                title: String
                title_v: [Float32!] @embedding(fields: ["title"], model: "text-embedding-3-small")
            }
        "#,
        1536,
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn a_field_inherits_its_nodes_settings() {
    let mut test = generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            ..Default::default()
        },
        r#"
            type Article {
                title: String
                title_v: [Float32!] @embedding(fields: ["title"])
            }
        "#,
        1536,
    );
    test.actions.insert(
        0,
        NewNode {
            embedding: Some(Box::new(NodeEmbedding {
                provider: Some("openai".into()),
                model: Some("text-embedding-3-small".into()),
                url: Some("https://api.openai.com/v1".into()),
            })),
            ..Default::default()
        }
        .into(),
    );
    test.execute();
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn a_field_overrides_its_nodes_settings() {
    let mut test = generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            ..Default::default()
        },
        r#"
            type Article {
                title: String
                title_v: [Float32!] @embedding(fields: ["title"], provider: "openai", model: "text-embedding-3-small", url: "https://api.openai.com/v1")
            }
        "#,
        1536,
    );
    test.actions.insert(
        0,
        NewNode {
            embedding: Some(Box::new(NodeEmbedding {
                provider: Some("ollama".into()),
                model: Some("nomic-embed-text".into()),
                url: Some("http://localhost:11434/api".into()),
            })),
            ..Default::default()
        }
        .into(),
    );
    test.execute();
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn a_provider_supplies_its_url() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Article @embedding(provider: "openai", model: "text-embedding-3-small") {
                        title: String
                        title_v: [Float32!] @embedding(fields: ["title"])
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Article",
                        "VectorEmbeddings": [m::object(json!({
                            "FieldName": "title_v",
                            "Provider": "openai",
                            "Model": "text-embedding-3-small",
                            "URL": m::substring("api.openai.com/v1"),
                        }))],
                    }))],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn a_shared_model_supplies_its_provider() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Article @embedding(model: "nomic-embed-text") {
                        title: String
                        title_v: [Float32!] @embedding(fields: ["title"])
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Article",
                        "VectorEmbeddings": [m::object(json!({
                            "FieldName": "title_v",
                            "Provider": "ollama",
                            "Model": "nomic-embed-text",
                            "URL": m::substring("localhost:11434/api"),
                        }))],
                    }))],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
