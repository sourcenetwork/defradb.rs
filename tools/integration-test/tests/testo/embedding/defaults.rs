use integration_test::actions::{
    AddCollection, AddDoc, GetCollections, NewNode, NodeEmbedding, PatchCollection, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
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
#[mantra_macros::req_test("defra.embedding.defaults.stored")]
fn a_collection_stores_only_the_values_its_sdl_states() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            NewNode {
                embedding: Some(Box::new(NodeEmbedding {
                    provider: Some("openai".into()),
                    model: Some("text-embedding-3-small".into()),
                    url: Some("https://api.openai.com/v1".into()),
                })),
                ..Default::default()
            }
            .into(),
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
                        "VectorEmbeddingDefaults": {
                            "Provider": "openai",
                            "Model": "text-embedding-3-small",
                        },
                        "VectorEmbeddings": [m::object(json!({
                            "FieldName": "title_v",
                            "Provider": "",
                            "Model": "",
                            "URL": "",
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
    // No layer names a provider: the add is accepted, and the write embeds,
    // only because `nomic-embed-text` names Ollama.
    generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            ..Default::default()
        },
        r#"
            type Article @embedding(model: "nomic-embed-text", url: "http://localhost:11434/api") {
                title: String
                title_v: [Float32!] @embedding(fields: ["title"])
            }
        "#,
        768,
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_patch_of_the_collections_defaults_is_refused() {
    let mut test = generated_vector_length(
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
    );
    test.actions.extend([
        PatchCollection {
            patch: r#"[{"op":"replace","path":"/Article/VectorEmbeddingDefaults/Model","value":"nomic-embed-text"}]"#.into(),
            expected_error: Some("a collection's VectorEmbeddingDefaults can't be patched".into()),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "Engines" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Article(filter: {title: {_eq: "Engines"}}) { title_v } }"#.into(),
            result_types: Some(json!({ "/Article/0/title_v": "float32Array" })),
            expected_data: json!({ "Article": [{ "title_v": m::length(1536) }] }),
            ..Default::default()
        }
        .into(),
    ]);
    test.execute();
}

const ARTICLE_WITH_DEFAULTS: &str = r#"
    type Article @embedding(provider: "openai", model: "text-embedding-3-small", url: "https://api.openai.com/v1") {
        title: String
        title_v: [Float32!] @embedding(fields: ["title"])
    }
"#;

/// A patch replacing `/Article` with the stored collection as it is, but for
/// `model` as its default model. The IDs and the URL are the captured ones.
fn replace_article_with_default_model(model: &str) -> Text {
    let field = |capture: &str, name: &str, kind: u8, crdt: u8| {
        [
            Text::from(r#"{"FieldID":""#),
            Text::reference(capture),
            Text::from(format!(
                r#"","Name":"{name}","Kind":{kind},"Typ":{crdt},"RelationName":null,"IsPrimary":false,"DefaultValue":null,"Size":0}}"#
            )),
        ]
    };
    let mut parts = vec![
        Text::from(r#"[{"op":"replace","path":"/Article","value":{"Name":"Article","VersionID":""#),
        Text::reference("version"),
        Text::from(r#"","CollectionID":""#),
        Text::reference("collection"),
        Text::from(r#"","PreviousVersion":null,"Fields":["#),
    ];
    parts.extend(field("docIDField", "_docID", 1, 0));
    parts.push(Text::from(","));
    parts.extend(field("titleField", "title", 11, 1));
    parts.push(Text::from(","));
    parts.extend(field("vectorField", "title_v", 9, 1));
    parts.extend([
        Text::from(format!(
            r#"],"IsActive":true,"IsMaterialized":true,"IsBranchable":false,"IsEmbeddedOnly":false,"IsPlaceholder":false,"VectorEmbeddings":[{{"FieldName":"title_v","Fields":["title"],"Model":"","Provider":"","Template":"","URL":""}}],"VectorEmbeddingDefaults":{{"Provider":"openai","Model":"{model}","URL":""#
        )),
        Text::reference("url"),
        Text::from(r#""}}}]"#),
    ]);
    Text::concat(parts)
}

/// A whole-collection replace never names `VectorEmbeddingDefaults` in a
/// path. The same replace with the stored model is accepted, so the refused
/// one differs from the stored collection in its default model alone.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_patch_replacing_the_collection_with_other_defaults_is_refused() {
    let mut test = generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            multiplier_excludes: &["secondary-index"],
            ..Default::default()
        },
        ARTICLE_WITH_DEFAULTS,
        1536,
    );
    test.actions.extend([
        GetCollections {
            expected_data: json!({ "collections": [m::object(json!({ "Name": "Article" }))] }),
            common: Common {
                capture: captures([
                    ("version", "/collections/0/VersionID"),
                    ("collection", "/collections/0/CollectionID"),
                    ("docIDField", "/collections/0/Fields/0/FieldID"),
                    ("titleField", "/collections/0/Fields/1/FieldID"),
                    ("vectorField", "/collections/0/Fields/2/FieldID"),
                    ("url", "/collections/0/VectorEmbeddingDefaults/URL"),
                ]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: replace_article_with_default_model("text-embedding-3-small"),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: replace_article_with_default_model("nomic-embed-text"),
            expected_error: Some("a collection's VectorEmbeddingDefaults can't be patched".into()),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "Engines" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Article(filter: {title: {_eq: "Engines"}}) { title_v } }"#.into(),
            result_types: Some(json!({ "/Article/0/title_v": "float32Array" })),
            expected_data: json!({ "Article": [{ "title_v": m::length(1536) }] }),
            ..Default::default()
        }
        .into(),
    ]);
    test.execute();
}

/// A `test` operation on the defaults writes nothing: one that matches lets
/// the rest of the patch apply, and one that does not fails as any other.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_test_of_the_collections_defaults_is_a_precondition() {
    let patch = |model: &str| {
        format!(
            r#"[
                {{ "op": "test", "path": "/Article/VectorEmbeddingDefaults/Model", "value": "{model}" }},
                {{ "op": "add", "path": "/Article/Fields/-", "value": {{ "Name": "note", "Kind": "String" }} }}
            ]"#
        )
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: ARTICLE_WITH_DEFAULTS.into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: patch("nomic-embed-text").into(),
                expected_error: Some("test failed".into()),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: patch("text-embedding-3-small").into(),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { add_Article(input: {title: "Rivers", note: "n"}) { note } }"#
                        .into(),
                expected_data: json!({ "add_Article": [{ "note": "n" }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A collection's own settings beat the node's: the node's model would give
/// 768 dimensions, the collection's gives 1536.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn a_collections_settings_override_its_nodes() {
    let mut test = generated_vector_length(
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

/// Two nodes, one with each default model.
fn node_with_model(name: &str, model: &str) -> NewNode {
    NewNode {
        embedding: Some(Box::new(NodeEmbedding {
            provider: Some("openai".into()),
            model: Some(model.into()),
            url: Some("https://api.openai.com/v1".into()),
        })),
        common: Common {
            node: Some(name.into()),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn add_article_on(node: &str) -> integration_test::actions::Actions {
    AddCollection {
        sdl: r#"
            type Article {
                title: String
                title_v: [Float32!] @embedding(fields: ["title"])
            }
        "#
        .into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn two_nodes_with_different_defaults_hold_one_version_and_embed_with_their_own() {
    let mut test = TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            node_with_model("db0", "text-embedding-3-small").into(),
            node_with_model("db1", "nomic-embed-text").into(),
            add_article_on("db0").into(),
            add_article_on("db1").into(),
            GetCollections {
                expected_data: json!({ "collections": [m::object(json!({ "Name": "Article" }))] }),
                common: Common {
                    capture: captures([
                        ("version", "/collections/0/VersionID"),
                        ("embeddings", "/collections/0/VectorEmbeddings"),
                    ]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            GetCollections {
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Article",
                        "VersionID": m::r("version"),
                        "VectorEmbeddings": m::r("embeddings"),
                    }))]
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    };
    for (node, length) in [("db0", 1536), ("db1", 768)] {
        test.actions.extend([
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({ "title": "Rivers" })),
                common: on(node),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Article { title_v } }".into(),
                result_types: Some(json!({ "/Article/0/title_v": "float32Array" })),
                expected_data: json!({ "Article": [{ "title_v": m::length(length) }] }),
                common: on(node),
                ..Default::default()
            }
            .into(),
        ]);
    }
    test.without_db = true;
    test.execute();
}
