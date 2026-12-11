use std::io::Read;
use std::sync::Arc;

use db::search::embedding::{embed_text, embed_text_with_provider};
use db::{DenseHybridSearchRequest, EmbeddingClientConfig};
use regolith::sync::{unbounded, UnboundedReceiver};
use serde_json::json;

use crate::http::{HttpServer, Request};

fn fixture() -> (String, UnboundedReceiver<Request>, HttpServer) {
    let (sender, receiver) = unbounded();
    let server = HttpServer::start(&["/api/embeddings"], move |request| {
        let ollama = request.body.get("prompt").is_some();
        sender.try_send(request).ok().unwrap();
        if ollama {
            json!({"embedding": [3.0, 4.0]})
        } else {
            json!({"data": [{"embedding": [3.0, 4.0]}]})
        }
    });
    (format!("{}/api", server.url()), receiver, server)
}

#[test]
fn unresponsive_embedding_provider_times_out() {
    workers::block_on(async {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let config = EmbeddingClientConfig::new()
            .with_url(format!("http://{}", listener.local_addr().unwrap()))
            .with_model("model")
            .with_timeout(std::time::Duration::from_millis(200));
        let request =
            edge::testing::edge().spawn(async move { embed_text(&config, "question", None).await });
        let accepted = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut bytes = [0; 4096];
            assert!(connection.read(&mut bytes).unwrap() > 0);
            connection
        });
        let result = workers::timeout(std::time::Duration::from_secs(10), request)
            .await
            .expect("the request deadline must expire without a response")
            .unwrap();
        assert!(result.is_err(), "an unresponsive provider must not succeed");
        drop(accepted.join().unwrap());
    })
    .unwrap()
}

#[test]
fn query_embeddings_share_document_provider_contracts() {
    edge::testing::edge()
        .block_on(async {
            let (url, requests, _server) = fixture();
            let config = EmbeddingClientConfig::new()
                .with_url(url)
                .with_model("default-model")
                .with_api_key("secret");
            assert_eq!(
                embed_text(&config, "question", None).await.unwrap(),
                vec![3.0, 4.0]
            );
            let request = requests.try_recv().unwrap();
            assert_eq!(request.header("authorization"), Some("Bearer secret"));
            assert_eq!(
                request.body,
                json!({"input": "question", "model": "default-model"})
            );

            assert_eq!(
                embed_text_with_provider(&config, "ollama", "question", Some("local-model"))
                    .await
                    .unwrap(),
                vec![0.6, 0.8]
            );
            let request = requests.try_recv().unwrap();
            assert!(request.header("authorization").is_none());
            assert_eq!(
                request.body,
                json!({"prompt": "question", "model": "local-model"})
            );
            let error = embed_text_with_provider(&config, "unknown", "question", None)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("unsupported embedding provider"));
            assert!(requests.try_recv().is_none());
        })
        .unwrap()
}

#[test]
fn hybrid_search_selects_endpoint_without_forwarding_node_credentials() {
    workers::block_on(async {
        use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
        use query::QueryExecutor;

        let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Docs { text: String vector: [Float!] }",
        )
        .await
        .unwrap();
        let runner = query::QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
        )
        .with_mutator(Arc::new(db::AutoCommitMutator::new(db)));
        let created = runner
            .execute(query::QueryRequest::new(
                r#"mutation { add_Docs(input: {text: "question", vector: [1, 0]}) { _docID } }"#,
            ))
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let (url, requests, _server) = fixture();
        let config = EmbeddingClientConfig::new()
            .with_url("http://127.0.0.1:1")
            .with_model("node-model")
            .with_api_key("node-secret");
        for provider in ["openai", "ollama"] {
            let request = DenseHybridSearchRequest::new("Docs", "question", "vector", ["text"])
                .with_embedding_provider(provider)
                .with_embedding_url(&url)
                .with_embedding_model("field-model");
            let result = db::hybrid_search_dense(&runner, &config, None, &request)
                .await
                .unwrap();
            assert_eq!(result.embedding_model, "field-model");
            assert_eq!(result.query_vector_dimensions, 2);
            assert_eq!(result.hits.len(), 1);
            assert!(
                (result.hits[0].dense_score - 0.6).abs() < 1e-6,
                "{provider}: {result:?}"
            );
            let request = requests.try_recv().unwrap();
            assert!(request.header("authorization").is_none());
            assert_eq!(request.body["model"], "field-model");
            assert_eq!(
                request.body[if provider == "ollama" {
                    "prompt"
                } else {
                    "input"
                }],
                "question"
            );
        }
        assert_eq!(config.api_key, "node-secret");
        let same_endpoint = config.clone().with_url(&url);
        for override_url in [None, Some(url.clone()), Some(format!("  {url}//  "))] {
            let mut request = DenseHybridSearchRequest::new("Docs", "question", "vector", ["text"]);
            request.embedding_url = override_url;
            db::hybrid_search_dense(&runner, &same_endpoint, None, &request)
                .await
                .unwrap();
            let request = requests.try_recv().unwrap();
            assert_eq!(request.header("authorization"), Some("Bearer node-secret"));
            assert_eq!(
                request.body,
                json!({"input": "question", "model": "node-model"})
            );
        }
        // A field's `maxTokens` cuts the query text, in characters, as it
        // cuts the field's documents.
        let mut request = DenseHybridSearchRequest::new("Docs", "question", "vector", ["text"]);
        request.max_tokens = Some(4);
        db::hybrid_search_dense(&runner, &same_endpoint, None, &request)
            .await
            .unwrap();
        assert_eq!(
            requests.try_recv().unwrap().body,
            json!({"input": "ques", "model": "node-model"})
        );
    })
    .unwrap()
}

/// A query naming no provider, through `embed_text` and through a dense
/// search, goes out in the node's provider's form.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.query")]
fn a_query_naming_no_provider_takes_the_nodes() {
    workers::block_on(async {
        use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
        use query::QueryExecutor;

        let (url, requests, _server) = fixture();
        let node = EmbeddingClientConfig::new()
            .with_provider("ollama")
            .with_model("nomic-embed-text")
            .with_url(&url);

        edge::testing::edge()
            .spawn({
                let node = node.clone();
                async move { embed_text(&node, "question", None).await }
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            requests.try_recv().unwrap().body,
            json!({"model": "nomic-embed-text", "prompt": "question"})
        );

        let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Docs { text: String vector: [Float!] }",
        )
        .await
        .unwrap();
        let runner = query::QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
        )
        .with_mutator(Arc::new(db::AutoCommitMutator::new(db)));
        let created = runner
            .execute(query::QueryRequest::new(
                r#"mutation { add_Docs(input: {text: "question", vector: [1, 0]}) { _docID } }"#,
            ))
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let request = DenseHybridSearchRequest::new("Docs", "question", "vector", ["text"]);
        assert_eq!(request.embedding_provider, None);
        db::hybrid_search_dense(&runner, &node, None, &request)
            .await
            .unwrap();
        assert_eq!(
            requests.try_recv().unwrap().body,
            json!({"model": "nomic-embed-text", "prompt": "question"})
        );
    })
    .unwrap()
}

/// A dense search over a vector field with an `@embedding` embeds its query
/// with the field's settings, resolved as the field's documents are: a
/// collection naming an OpenAI model on an Ollama node sends OpenAI's form,
/// and a request naming another provider or model is refused before any
/// request is sent. A request may still name another endpoint, which gets
/// no API key.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.query")]
fn a_dense_query_embeds_with_its_vector_fields_settings() {
    workers::block_on(async {
        use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
        use query::QueryExecutor;

        let (url, requests, _server) = fixture();
        let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Docs { text: String vector: [Float!] }",
        )
        .await
        .unwrap();
        let runner = query::QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
        )
        .with_mutator(Arc::new(db::AutoCommitMutator::new(db)));
        let created = runner
            .execute(query::QueryRequest::new(
                r#"mutation { add_Docs(input: {text: "question", vector: [1, 0]}) { _docID } }"#,
            ))
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        let field = schema::VectorEmbeddingDescription::new("vector", "", "")
            .with_fields(vec!["text".into()]);
        let config = EmbeddingClientConfig::new()
            .with_provider("ollama")
            .with_model("nomic-embed-text")
            .with_url("http://127.0.0.1:1/api")
            .with_api_key("node-secret")
            .with_collection_defaults(&schema::VectorEmbeddingDefaults {
                provider: String::new(),
                model: "text-embedding-3-small".into(),
                url: url.clone(),
            });
        let request = DenseHybridSearchRequest::new("Docs", "question", "vector", ["text"]);
        let result = db::hybrid_search_dense(&runner, &config, Some(&field), &request)
            .await
            .unwrap();
        assert_eq!(result.embedding_model, "text-embedding-3-small");
        let sent = requests.try_recv().unwrap();
        assert_eq!(sent.header("authorization"), Some("Bearer node-secret"));
        assert_eq!(
            sent.body,
            json!({"input": "question", "model": "text-embedding-3-small"})
        );

        for refused in [
            request.clone().with_embedding_provider("ollama"),
            request.clone().with_embedding_model("nomic-embed-text"),
        ] {
            let error = db::hybrid_search_dense(&runner, &config, Some(&field), &refused)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("cannot be compared"), "{error}");
        }
        assert!(requests.try_recv().is_none());

        // Naming the field's own provider and model is accepted, and an
        // endpoint naming the field's own differently keeps the API key.
        let restated = request
            .clone()
            .with_embedding_provider("openai")
            .with_embedding_model("text-embedding-3-small")
            .with_embedding_url(format!("{url}/"));
        db::hybrid_search_dense(&runner, &config, Some(&field), &restated)
            .await
            .unwrap();
        assert_eq!(
            requests.try_recv().unwrap().header("authorization"),
            Some("Bearer node-secret")
        );

        // An endpoint other than the field's gets the field's provider and
        // model, but not the node's API key.
        let (other_url, other_requests, _other_server) = fixture();
        let redirected = request.clone().with_embedding_url(&other_url);
        let result = db::hybrid_search_dense(&runner, &config, Some(&field), &redirected)
            .await
            .unwrap();
        assert_eq!(result.embedding_model, "text-embedding-3-small");
        let sent = other_requests.try_recv().unwrap();
        assert_eq!(sent.header("authorization"), None);
        assert_eq!(
            sent.body,
            json!({"input": "question", "model": "text-embedding-3-small"})
        );
        assert!(requests.try_recv().is_none());
    })
    .unwrap()
}

#[test]
fn existing_hybrid_requests_keep_default_provider_and_endpoint() {
    let request = DenseHybridSearchRequest::new("Docs", "question", "vector", ["text"]);
    let mut value = serde_json::to_value(&request).unwrap();
    value.as_object_mut().unwrap().remove("embedding_provider");
    value.as_object_mut().unwrap().remove("embedding_url");
    let restored: DenseHybridSearchRequest = serde_json::from_value(value).unwrap();
    assert_eq!(restored, request);
}
