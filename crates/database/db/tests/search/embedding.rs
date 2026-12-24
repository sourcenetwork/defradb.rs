use db::search::embedding::ResolvedEmbeddingConfig;
use db::search::embedding::*;
use db::search::EmbeddingClientConfig;
use document::Document;
use schema::VectorEmbeddingDescription;

fn embedding_with(url: &str, model: &str) -> VectorEmbeddingDescription {
    embedding_with_provider("openai", url, model)
}

fn embedding_with_provider(provider: &str, url: &str, model: &str) -> VectorEmbeddingDescription {
    VectorEmbeddingDescription {
        field_name: "content_v".to_string(),
        fields: vec!["content".to_string()],
        model: model.to_string(),
        provider: provider.to_string(),
        template: String::new(),
        url: url.to_string(),
        max_tokens: None,
    }
}

#[test]
fn resolve_embedding_config_prefers_schema_values() {
    let embedding = embedding_with("https://schema.example/v1", "schema-model");
    let config = EmbeddingClientConfig::new()
        .with_url("https://node.example/v1")
        .with_model("node-model")
        .with_api_key("secret");

    let resolved = resolve_embedding_config(&embedding, &config).unwrap();

    assert_eq!(
        resolved,
        ResolvedEmbeddingConfig {
            provider: "openai",
            url: "https://schema.example/v1",
            model: "schema-model",
        }
    );
}

/// A field naming its provider is its own bundle: the node's endpoint for
/// that provider stands in for its missing URL, but the node's model never
/// stands in for its missing model.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn a_field_naming_a_provider_takes_no_model_from_the_node() {
    let embedding = embedding_with("", "");
    let config = EmbeddingClientConfig::new()
        .with_url("https://node.example/v1")
        .with_model("node-model");

    assert!(matches!(
        resolve_embedding_config(&embedding, &config),
        Err(db::Error::EmbeddingConfig(MissingEmbeddingConfig::Model))
    ));
    assert_eq!(
        resolve_embedding_config(&embedding_with("", "field-model"), &config).unwrap(),
        ResolvedEmbeddingConfig {
            provider: "openai",
            url: "https://node.example/v1",
            model: "field-model",
        }
    );
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn resolve_embedding_config_falls_back_to_node_provider() {
    let embedding = embedding_with_provider("", "", "");
    let config = EmbeddingClientConfig::new()
        .with_provider("ollama")
        .with_url("https://node.example/api")
        .with_model("node-model");

    assert_eq!(
        resolve_embedding_config(&embedding, &config).unwrap(),
        ResolvedEmbeddingConfig {
            provider: "ollama",
            url: "https://node.example/api",
            model: "node-model",
        }
    );
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn resolve_embedding_config_infers_provider_from_a_node_model() {
    let embedding = embedding_with_provider("", "", "");
    let config = EmbeddingClientConfig::new().with_model("nomic-embed-text");

    assert_eq!(
        resolve_embedding_config(&embedding, &config).unwrap(),
        ResolvedEmbeddingConfig {
            provider: "ollama",
            url: "http://localhost:11434/api",
            model: "nomic-embed-text",
        }
    );
}

#[test]
fn resolve_embedding_config_uses_openai_default_url() {
    let embedding = embedding_with("", "schema-model");
    let config = EmbeddingClientConfig::new();

    assert_eq!(
        resolve_embedding_config(&embedding, &config).unwrap(),
        ResolvedEmbeddingConfig {
            provider: "openai",
            url: "https://api.openai.com/v1",
            model: "schema-model",
        }
    );
}

#[test]
fn resolve_embedding_config_uses_ollama_default_url() {
    let embedding = embedding_with_provider("ollama", "", "schema-model");
    let config = EmbeddingClientConfig::new();

    assert_eq!(
        resolve_embedding_config(&embedding, &config).unwrap(),
        ResolvedEmbeddingConfig {
            provider: "ollama",
            url: "http://localhost:11434/api",
            model: "schema-model",
        }
    );
}

/// A field's own model infers nothing: only what a collection or the node
/// supplies does, so a node holding an unrelated default does not complete a
/// field that names only a model.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn resolve_embedding_config_infers_only_from_shared_settings() {
    let field_only = embedding_with_provider("", "", "nomic-embed-text");
    let unrelated = EmbeddingClientConfig::new().with_model("other-model");

    // Nothing names a provider, so nothing names an endpoint either, and the
    // URL is reported first; had the field's model inferred `ollama`, its
    // endpoint would have answered.
    assert!(matches!(
        resolve_embedding_config(&field_only, &unrelated),
        Err(db::Error::EmbeddingConfig(MissingEmbeddingConfig::Url))
    ));
    assert!(matches!(
        resolve_embedding_config(&field_only, &EmbeddingClientConfig::new()),
        Err(db::Error::EmbeddingConfig(MissingEmbeddingConfig::Url))
    ));
    // With an endpoint of its own, the field reaches the provider check.
    let with_url = embedding_with_provider("", "http://localhost:11434/api", "nomic-embed-text");
    assert!(matches!(
        resolve_embedding_config(&with_url, &unrelated),
        Err(db::Error::EmbeddingConfig(MissingEmbeddingConfig::Provider))
    ));

    // A node that names its provider completes a field that names nothing
    // of its own, and one that names only a model infers from that model.
    let inheriting = embedding_with_provider("", "", "");
    let named = EmbeddingClientConfig::new()
        .with_provider("openai")
        .with_model("other-model");
    assert_eq!(
        resolve_embedding_config(&inheriting, &named).unwrap(),
        ResolvedEmbeddingConfig {
            provider: "openai",
            url: "https://api.openai.com/v1",
            model: "other-model",
        }
    );
}

/// A field naming only its URL is its own bundle: a model the node supplies
/// neither completes it nor names its provider.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn a_field_naming_only_a_url_takes_no_model_from_the_node() {
    let embedding = embedding_with_provider("", "http://localhost:11434/api", "");
    let config = EmbeddingClientConfig::new().with_model("nomic-embed-text");

    assert!(matches!(
        resolve_embedding_config(&embedding, &config),
        Err(db::Error::EmbeddingConfig(MissingEmbeddingConfig::Model))
    ));
}

/// A field naming no setting takes its collection's bundle whole: a
/// collection naming only an OpenAI model on an Ollama node embeds with
/// OpenAI at its default endpoint, not the node's Ollama endpoint, and a
/// collection whose model names no provider takes neither the node's
/// provider nor its endpoint.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn resolve_embedding_config_takes_the_collections_bundle_over_the_nodes() {
    let embedding = embedding_with_provider("", "", "");
    let node = EmbeddingClientConfig::new()
        .with_provider("ollama")
        .with_model("nomic-embed-text")
        .with_url("http://localhost:11434");
    let collection = schema::VectorEmbeddingDefaults {
        model: "text-embedding-3-small".into(),
        ..Default::default()
    };
    let config = node.clone().with_collection_defaults(&collection);

    assert_eq!(
        resolve_embedding_config(&embedding, &config).unwrap(),
        ResolvedEmbeddingConfig {
            provider: "openai",
            url: "https://api.openai.com/v1",
            model: "text-embedding-3-small",
        }
    );

    let unknown = schema::VectorEmbeddingDefaults {
        model: "my-model".into(),
        ..Default::default()
    };
    let config = node.with_collection_defaults(&unknown);
    assert!(matches!(
        resolve_embedding_config(&embedding, &config),
        Err(db::Error::EmbeddingConfig(MissingEmbeddingConfig::Url))
    ));
}

#[test]
fn resolve_embedding_config_requires_model() {
    let embedding = embedding_with("https://schema.example/v1", "");
    let config = EmbeddingClientConfig::new();

    assert!(matches!(
        resolve_embedding_config(&embedding, &config),
        Err(db::Error::EmbeddingConfig(MissingEmbeddingConfig::Model))
    ));
}

/// With neither a URL nor a model, the URL is reported first, as before
/// shared defaults.
#[test]
fn resolve_embedding_config_reports_a_missing_url_before_the_model() {
    let embedding = embedding_with_provider("", "", "");

    assert!(matches!(
        resolve_embedding_config(&embedding, &EmbeddingClientConfig::new()),
        Err(db::Error::EmbeddingConfig(MissingEmbeddingConfig::Url))
    ));
}

#[test]
fn set_embedding_skips_when_effective_config_is_missing() {
    workers::block_on(async {
        let embeddings = vec![embedding_with_provider("unknown", "", "")];
        let mut doc = Document::new(open_collection(&["content", "content_v"]));
        doc.set("content", "hello").unwrap();

        let generated = set_embedding(
            &embeddings,
            &mut doc,
            true,
            None,
            &EmbeddingClientConfig::new(),
        )
        .await
        .unwrap();

        assert!(generated.is_empty());
        assert!(doc.get("content_v").is_none());
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection.embedding.write_api_key")]
fn set_embedding_uses_each_field_provider_and_model() {
    workers::block_on(async {
        use crate::http::HttpServer;
        use serde_json::json;

        let (requests, received) = regolith::sync::unbounded();
        let server = HttpServer::start(
            &["/openai/embeddings", "/ollama/embeddings"],
            move |request| {
                let (provider, response) = if request.path.starts_with("/openai") {
                    ("openai", json!({"data": [{"embedding": [3.0, 4.0]}]}))
                } else {
                    ("ollama", json!({"embedding": [0.0, 2.0]}))
                };
                requests.try_send((provider, request)).ok().unwrap();
                response
            },
        );
        let address = server.url();

        let openai = embedding_with_provider(
            "openai",
            &format!("{address}/openai"),
            "text-embedding-3-small",
        );
        let mut ollama =
            embedding_with_provider("ollama", &format!("{address}/ollama"), "nomic-embed-text");
        ollama.field_name = "summary_v".to_string();
        ollama.fields = vec!["summary".to_string()];

        let mut doc = Document::new(open_collection(&[
            "content",
            "summary",
            "content_v",
            "summary_v",
        ]));
        doc.set("content", "hello").unwrap();
        doc.set("summary", "world").unwrap();

        let generated = set_embedding(
            &[openai, ollama],
            &mut doc,
            true,
            None,
            &EmbeddingClientConfig::new()
                .with_url(format!("{address}/unused"))
                .with_model("unused-model")
                .with_api_key("test-key"),
        )
        .await
        .unwrap();
        drop(server);

        let mut requests: Vec<_> = std::iter::from_fn(|| received.try_recv()).collect();
        requests.sort_by_key(|(provider, _)| *provider);
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].0, "ollama");
        assert!(requests[0].1.header("authorization").is_none());
        assert_eq!(
            requests[0].1.body,
            json!({"model": "nomic-embed-text", "prompt": "world\n"})
        );
        assert_eq!(requests[1].0, "openai");
        assert!(requests[1].1.header("authorization").is_none());
        assert_eq!(
            requests[1].1.body,
            json!({"model": "text-embedding-3-small", "input": "hello\n"})
        );

        assert_eq!(generated, vec!["content_v", "summary_v"]);
        assert_eq!(
            doc.get("content_v"),
            Some(&document::NormalValue::Float64Array(vec![3.0, 4.0]))
        );
        assert_eq!(
            doc.get("summary_v"),
            Some(&document::NormalValue::Float64Array(vec![0.0, 1.0]))
        );
    })
    .unwrap()
}

fn open_collection(fields: &[&str]) -> schema::CollectionVersion {
    fields
        .iter()
        .enumerate()
        .fold(
            schema::CollectionBuilder::new("Test", "bafytest"),
            |builder, (i, name)| {
                builder.field(schema::FieldDescription::new(
                    i.to_string(),
                    *name,
                    schema::FieldKind::Scalar(schema::ScalarKind::None),
                    schema::CType::LwwRegister,
                ))
            },
        )
        .build()
}
