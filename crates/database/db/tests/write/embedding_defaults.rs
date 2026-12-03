//! Embedding defaults are resolved when a document is written, never stored:
//! the same SDL is the same collection version whatever a node's defaults,
//! each node embeds with its own, a reopened node with different defaults
//! embeds with the new ones, and a patch may test a collection's defaults
//! but not change them.

use std::sync::Arc;

use db::{AutoCommitMutator, DbOptions, DB};
use document::Document;
use query::mutator::DocMutator;
use regolith::sync::{unbounded, UnboundedReceiver};
use serde_json::json;
use storage::RegolithStore;

use crate::common::http::HttpServer;

const SDL: &str = r#"type Texts {
    text: String
    vector: [Float32!] @embedding(fields: ["text"])
}"#;

/// An OpenAI-compatible endpoint that reports the model each request names.
fn provider() -> (HttpServer, UnboundedReceiver<String>) {
    let (sender, models) = unbounded();
    let server = HttpServer::start(&["/embeddings"], move |request| {
        let model = request.body["model"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        sender.try_send(model).ok().unwrap();
        json!({ "data": [{ "index": 0, "embedding": [1.0, 0.0] }] })
    });
    (server, models)
}

fn node(url: &str, model: &str) -> DbOptions {
    DbOptions::default()
        .with_embedding_provider("openai")
        .with_embedding_url(url)
        .with_embedding_model(model)
}

async fn write(db: &Arc<DB<RegolithStore>>, text: &str) {
    let collection = db.get_collection("Texts").unwrap().unwrap();
    let mut doc = Document::new(collection.schema_arc());
    doc.set("text", text).unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .create("Texts", doc)
        .await
        .unwrap();
}

#[test]
fn two_nodes_store_one_version_and_embed_with_their_own_defaults() {
    workers::block_on(async {
        let (server, models) = provider();
        let a = Arc::new(
            DB::with_options(
                RegolithStore::in_memory().unwrap(),
                node(&server.url(), "model-a"),
            )
            .unwrap(),
        );
        let b = Arc::new(
            DB::with_options(
                RegolithStore::in_memory().unwrap(),
                node(&server.url(), "model-b"),
            )
            .unwrap(),
        );
        let on_a = a
            .add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap()
            .remove(0);
        let on_b = b
            .add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(on_a.version_id, on_b.version_id);
        assert_eq!(on_a.vector_embeddings, on_b.vector_embeddings);
        assert_eq!(on_a.vector_embeddings[0].model, "", "no default is stored");

        write(&a, "first").await;
        assert_eq!(models.try_recv().as_deref(), Some("model-a"));
        write(&b, "first").await;
        assert_eq!(models.try_recv().as_deref(), Some("model-b"));
    })
    .unwrap()
}

#[test]
fn a_reopened_node_embeds_with_its_new_defaults() {
    workers::block_on(async {
        let (server, models) = provider();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let before = Arc::new(
            DB::open_from_arc_with_options(Arc::clone(&store), node(&server.url(), "model-a"))
                .await
                .unwrap(),
        );
        before
            .add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        write(&before, "first").await;
        assert_eq!(models.try_recv().as_deref(), Some("model-a"));
        drop(before);

        let after = Arc::new(
            DB::open_from_arc_with_options(store, node(&server.url(), "model-b"))
                .await
                .unwrap(),
        );
        write(&after, "second").await;
        assert_eq!(models.try_recv().as_deref(), Some("model-b"));
    })
    .unwrap()
}

const WITH_DEFAULTS: &str = r#"type Texts @embedding(provider: "openai", model: "coll-model", url: "http://localhost:1/v1") {
    text: String
    vector: [Float32!] @embedding(fields: ["text"])
}"#;

async fn with_defaults() -> DB<RegolithStore> {
    let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    db.add_collection(&defra_core::RequestContext::ambient(), WITH_DEFAULTS)
        .await
        .unwrap();
    db
}

/// A `test` operation reads the defaults and writes nothing, so it is a
/// precondition like any other.
#[test]
fn a_test_of_the_collections_defaults_is_a_precondition() {
    workers::block_on(async {
        let db = with_defaults().await;
        let context = defra_core::RequestContext::ambient();
        let patch = |model: &str| {
            json!([
                { "op": "test", "path": "/Texts/VectorEmbeddingDefaults/Model", "value": model },
                { "op": "add", "path": "/Texts/Fields/-", "value": { "Name": "note", "Kind": "String" } },
            ])
            .to_string()
        };

        let error = db
            .patch_collection(&context, &patch("other-model"), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("test failed"), "{error}");
        let fields = |db: &DB<RegolithStore>| db.get_collection("Texts").unwrap().unwrap().schema().fields.len();
        let before = fields(&db);

        db.patch_collection(&context, &patch("coll-model"), None)
            .await
            .expect("a matching test lets the patch apply");
        assert_eq!(fields(&db), before + 1);
    })
    .unwrap()
}
