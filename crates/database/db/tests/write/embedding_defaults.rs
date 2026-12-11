//! Embedding defaults are resolved when a document is written, never stored:
//! the same SDL is the same collection version whatever a node's defaults,
//! each node embeds with its own, a reopened node with different defaults
//! embeds with the new ones, a field that names only a model keeps its
//! collection's provider, and a patch that would change a collection's
//! defaults is refused.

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

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_missing_embedding_model_reports_one_schema_error_prefix() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let error = db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Texts @embedding(provider: "openai", url: "http://localhost:1/v1") {
                    text: String
                    vector: [Float32!] @embedding(fields: ["text"])
                }"#,
            )
            .await
            .expect_err("a missing embedding model is refused");
        assert_eq!(
            error.to_string(),
            "schema error: embedding Model cannot be empty"
        );
    })
    .unwrap()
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
#[mantra_macros::req_test("defra.embedding.defaults.node")]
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
#[mantra_macros::req_test("defra.embedding.defaults.node")]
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

async fn with_defaults() -> (Arc<DB<RegolithStore>>, schema::CollectionVersion) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let version = db
        .add_collection(&defra_core::RequestContext::ambient(), WITH_DEFAULTS)
        .await
        .unwrap()
        .remove(0);
    (db, version)
}

/// A whole-collection replace never names `VectorEmbeddingDefaults` in its
/// path; the copy here differs from the stored version in nothing else.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_patch_replacing_the_collection_with_other_defaults_is_refused() {
    workers::block_on(async {
        let (db, version) = with_defaults().await;
        let context = defra_core::RequestContext::ambient();
        let mut copy = serde_json::to_value(&version).unwrap();
        let patch = |value: &serde_json::Value| {
            json!([{ "op": "replace", "path": "/Texts", "value": value }]).to_string()
        };

        db.patch_collection(&context, &patch(&copy), None)
            .await
            .expect("an identical copy changes nothing");

        assert_eq!(copy["VectorEmbeddingDefaults"]["Model"], "coll-model");
        copy["VectorEmbeddingDefaults"]["Model"] = json!("other-model");
        let error = db
            .patch_collection(&context, &patch(&copy), None)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid patch: a collection's VectorEmbeddingDefaults can't be patched"
        );
        let stored = db.get_collection("Texts").unwrap().unwrap();
        assert_eq!(
            stored.schema().vector_embedding_defaults.model,
            "coll-model"
        );
    })
    .unwrap()
}

/// A `test` operation reads the defaults and writes nothing, so it is a
/// precondition like any other.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_test_of_the_collections_defaults_is_a_precondition() {
    workers::block_on(async {
        let (db, _) = with_defaults().await;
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

/// A field that names only a model is its own bundle: it takes neither the
/// provider nor the URL of its collection, and, as in Go, a field with no
/// provider is refused.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_field_naming_only_a_model_takes_nothing_from_its_collection() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let sdl = r#"type Texts @embedding(provider: "ollama", model: "coll-model", url: "http://localhost:11434/api") {
                text: String
                vector: [Float32!] @embedding(fields: ["text"], model: "field-model")
            }"#;
        let error = db
            .add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("embedding Provider cannot be empty"),
            "{error}"
        );
    })
    .unwrap()
}

/// A patch after a restart without the node defaults that completed a
/// collection: the collection's stored lists are empty, and neither a patch of
/// an unrelated field nor one of a version in another collection is refused
/// for it. A patch that changes the embedding settings is still checked.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn a_patch_after_a_restart_without_the_defaults_is_not_refused() {
    workers::block_on(async {
        let (server, _models) = provider();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let before = Arc::new(
            DB::open_from_arc_with_options(
                Arc::clone(&store),
                node(&server.url(), "text-embedding-3-small"),
            )
            .await
            .unwrap(),
        );
        before
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Texts {
                    text: String
                    vector: [Float32!] @embedding(fields: ["text"])
                }
                type Users { name: String }"#,
            )
            .await
            .unwrap();
        drop(before);

        let after = Arc::new(
            DB::open_from_arc_with_options(store, DbOptions::default())
                .await
                .unwrap(),
        );
        let context = defra_core::RequestContext::ambient();
        after
            .patch_collection(
                &context,
                &json!([{ "op": "add", "path": "/Texts/Fields/-",
                          "value": { "Name": "note", "Kind": "String" } }])
                .to_string(),
                None,
            )
            .await
            .expect("a patch of a field does not revalidate the stored settings");
        after
            .patch_collection(
                &context,
                &json!([{ "op": "add", "path": "/Users/Fields/-",
                          "value": { "Name": "age", "Kind": "Int" } }])
                .to_string(),
                None,
            )
            .await
            .expect("a patch of another collection does not read this one's settings");

        let error = after
            .patch_collection(
                &context,
                &json!([{ "op": "add", "path": "/Texts/VectorEmbeddings/-",
                          "value": { "FieldName": "vector", "Fields": ["text"] } }])
                .to_string(),
                None,
            )
            .await
            .expect_err("a patch of the embedding settings is still checked");
        assert!(
            error
                .to_string()
                .contains("embedding Provider cannot be empty"),
            "{error}"
        );
    })
    .unwrap()
}
