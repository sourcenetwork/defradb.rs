use integration_test::actions::{
    prompt_embedding_of, shifted_model_url, AddCollection, AddDoc, GetCollections, NewNode,
    NodeEmbedding, PatchCollection, Request, Restart,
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

/// A field naming its settings embeds with them, not its collection's: the
/// stub's `/api` takes only Ollama's form, so a request sent with the
/// collection's provider or to its endpoint stores no OpenAI-length vector.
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
                title_v: [Float32!] @embedding(fields: ["title"], provider: "openai", model: "text-embedding-3-small", url: "https://api.openai.com/v1")
            }
        "#,
        1536,
    )
    .execute();
}

/// A field naming only a model is its own bundle too: it takes neither its
/// collection's provider nor its URL, so, as in Go, a field with no provider
/// is refused.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_field_naming_only_a_model_takes_nothing_from_its_collection() {
    let mut test = TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![AddCollection {
            sdl: r#"
                type Article @embedding(provider: "ollama", model: "nomic-embed-text", url: "http://localhost:11434/api") {
                    title: String
                    title_v: [Float32!] @embedding(fields: ["title"], model: "text-embedding-3-small")
                }
            "#
            .into(),
            expected_error: Some("embedding Provider cannot be empty".into()),
            ..Default::default()
        }
        .into()],
        ..Default::default()
    };
    test.without_db = true;
    test.execute();
}

/// A field naming its provider and model but no URL, under a collection
/// naming the same provider and an endpoint, embeds at the collection's
/// endpoint: the stub answers only the endpoints the SDL names, so a request
/// sent to the provider's public endpoint stores no vector.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn a_field_naming_no_url_takes_its_same_provider_collections_endpoint() {
    generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            ..Default::default()
        },
        r#"
            type Article @embedding(provider: "openai", model: "text-embedding-3-small", url: "https://api.openai.com/v1") {
                title: String
                title_v: [Float32!] @embedding(fields: ["title"], provider: "openai", model: "text-embedding-3-small")
            }
        "#,
        1536,
    )
    .execute();
}

/// A collection naming an endpoint for another provider hides nothing: a
/// field embedding with Ollama under a collection naming an OpenAI endpoint
/// embeds at the node's endpoint, not at the collection's. Both endpoints are
/// the test's own model here (the collection's OpenAI one through the SDL, the
/// node's through its embedding URL), which answers Ollama's `prompt` form with
/// `rivers` counted, so `title_v` holds that vector only when the node's
/// endpoint is called. Without the skip the write goes to the collection's
/// `/v1`, which takes only OpenAI's form, and stores no vector.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn a_field_skips_its_collections_other_provider_endpoint_for_the_nodes_proxy() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            NewNode {
                embedding: Some(Box::new(NodeEmbedding {
                    provider: None,
                    model: None,
                    url: Some(shifted_model_url(0)),
                })),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type Article @embedding(provider: "openai", model: "text-embedding-3-small", url: "https://api.openai.com/v1") {
                        title: String
                        title_v: [Float32!] @embedding(fields: ["title"], provider: "ollama", model: "nomic-embed-text")
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({ "title": "rivers" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Article { title_v } }".into(),
                result_types: Some(json!({ "/Article/0/title_v": "float32Array" })),
                expected_data: json!({
                    "Article": [{ "title_v": prompt_embedding_of("rivers\n") }],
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
    // No layer names a provider, and the endpoint the stub routes this URL to
    // (`http://127.0.0.1:<port>/api`) names none either: the add is accepted,
    // and the write embeds, only because `nomic-embed-text` names Ollama. The
    // stub's `/api` endpoint takes only Ollama's form, so a write sent as
    // OpenAI's stores no vector.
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

/// A patch writing `Article` as stored, but for `model` as its default model
/// and `active` as its `IsActive`: with no `block`, `op` at `/Article`
/// itself; with one, `op` at `/<block>`, a version whose ID is the captured
/// `block`. The IDs and the URL are the captured ones.
fn article_with_default_model(op: &str, block: Option<&str>, active: bool, model: &str) -> Text {
    let field = |capture: &str, name: &str, kind: u8, crdt: u8| {
        [
            Text::from(r#"{"FieldID":""#),
            Text::reference(capture),
            Text::from(format!(
                r#"","Name":"{name}","Kind":{kind},"Typ":{crdt},"RelationName":null,"IsPrimary":false,"DefaultValue":null,"Size":0}}"#
            )),
        ]
    };
    let (path, version) = match block {
        None => (Text::from("Article"), "version"),
        Some(block) => (Text::reference(block), block),
    };
    let mut parts = vec![
        Text::from(format!(r#"[{{"op":"{op}","path":"/"#)),
        path,
        Text::from(r#"","value":{"Name":"Article","VersionID":""#),
        Text::reference(version),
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
            r#"],"IsActive":{active},"IsMaterialized":true,"IsBranchable":false,"IsEmbeddedOnly":false,"IsPlaceholder":false,"VectorEmbeddings":[{{"FieldName":"title_v","Fields":["title"],"Model":"","Provider":"","Template":"","URL":""}}],"VectorEmbeddingDefaults":{{"Provider":"openai","Model":"{model}","URL":""#
        )),
        Text::reference("url"),
        Text::from(r#""}}}]"#),
    ]);
    Text::concat(parts)
}

/// The captures `article_with_default_model` reads.
fn capture_article() -> GetCollections {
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
        capture_article().into(),
        PatchCollection {
            patch: article_with_default_model("replace", None, true, "text-embedding-3-small"),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: article_with_default_model("replace", None, true, "nomic-embed-text"),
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

/// A version a patch adds to `Article` reaches the defaults without naming
/// them too: its ID is a block the store holds (the document's head), so
/// only its defaults stand between it and a later
/// `SetActiveCollectionVersion`. One with other defaults is refused and
/// stores nothing; the same version with the stored defaults is added.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_patch_adding_a_version_with_other_defaults_is_refused() {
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
    let versions = |count: usize| GetCollections {
        collection_name: Some("Article".into()),
        get_inactive: Some(true),
        filtered: true,
        expected_data: json!({ "collections": m::length(count as u64) }),
        ..Default::default()
    };
    test.actions.extend([
        capture_article().into(),
        Request {
            request: "query { Article { _version { cid } } }".into(),
            expected_data: json!({ "Article": [{ "_version": [{ "cid": m::cid() }] }] }),
            common: Common {
                capture: captures([("block", "/data/Article/0/_version/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: article_with_default_model("add", Some("block"), false, "nomic-embed-text"),
            expected_error: Some("a collection's VectorEmbeddingDefaults can't be patched".into()),
            ..Default::default()
        }
        .into(),
        versions(1).into(),
        PatchCollection {
            patch: article_with_default_model(
                "add",
                Some("block"),
                false,
                "text-embedding-3-small",
            ),
            ..Default::default()
        }
        .into(),
        versions(2).into(),
    ]);
    test.execute();
}

/// A version a patch adds to a collection with a chunked field, as stored but
/// inactive, is accepted: the check that what a collection stores does not
/// change finds the version it is added to, so it does not read the chunk
/// settings as new.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_patch_adding_a_version_of_a_chunked_collection_is_accepted() {
    let block = || Text::reference("block");
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        multiplier_excludes: &["secondary-index"],
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Article {
                        title: String
                        body: String @chunk(maxChars: 64)
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({ "title": "t", "body": "Rivers." })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Article { _version { cid } } }".into(),
                expected_data: json!({ "Article": [{ "_version": [{ "cid": m::cid() }] }] }),
                common: Common {
                    capture: captures([("block", "/data/Article/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: Text::concat([
                    Text::from(r#"[{"op":"copy","from":"/Article","path":"/"#),
                    block(),
                    Text::from(r#""},{"op":"replace","path":"/"#),
                    block(),
                    Text::from(r#"/VersionID","value":""#),
                    block(),
                    Text::from(r#""},{"op":"replace","path":"/"#),
                    block(),
                    Text::from(r#"/IsActive","value":false}]"#),
                ]),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Article".into()),
                get_inactive: Some(true),
                filtered: true,
                expected_data: json!({ "collections": m::length(2) }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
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

/// A collection's own model and URL name its provider before the node's
/// provider does: the node names `ollama`, the collection an OpenAI model and
/// endpoint, so the write is sent in OpenAI's form. The stub's `/v1` takes
/// only that form, so a write sent in Ollama's stores no vector.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn a_collections_model_and_url_name_its_provider_before_the_nodes() {
    let mut test = generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            ..Default::default()
        },
        r#"
            type Article @embedding(model: "text-embedding-3-small", url: "https://api.openai.com/v1") {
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
                model: None,
                url: None,
            })),
            ..Default::default()
        }
        .into(),
    );
    test.execute();
}

/// The nearest level naming any setting is taken whole: a collection naming
/// a provider and an endpoint but no model takes no model from its node, so,
/// as for a field, it is refused for the missing model instead of embedding
/// with the node's Ollama model at OpenAI's endpoint.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn a_collections_settings_take_no_model_from_the_node() {
    let mut test = TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            NewNode {
                embedding: Some(Box::new(NodeEmbedding {
                    provider: Some("ollama".into()),
                    model: Some("nomic-embed-text".into()),
                    url: None,
                })),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type Article @embedding(provider: "openai", url: "https://api.openai.com/v1") {
                        title: String
                        title_v: [Float32!] @embedding(fields: ["title"])
                    }
                "#
                .into(),
                expected_error: Some("embedding Model cannot be empty".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    };
    test.without_db = true;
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

/// A field's own model infers no provider. A node whose only default is an
/// unrelated model supplies no provider either, so it cannot complete the
/// field: the add keeps Go's missing-provider error instead of inferring
/// `ollama` from the field's own model.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.inference")]
fn a_fields_own_model_infers_no_provider() {
    let mut test = TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            NewNode {
                embedding: Some(Box::new(NodeEmbedding {
                    provider: None,
                    model: Some("other-model".into()),
                    url: None,
                })),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type Article {
                        title: String
                        title_v: [Float32!] @embedding(fields: ["title"], model: "nomic-embed-text")
                    }
                "#
                .into(),
                expected_error: Some("embedding Provider cannot be empty".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    };
    test.without_db = true;
    test.execute();
}

/// A patch that adds an embedding field is checked as a write resolves it:
/// the collection's type-level `@embedding` completes both the new field and
/// the one it held, so the patch is accepted and the new field embeds with
/// the collection's settings.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.collection")]
fn a_patch_adding_a_field_its_collection_completes_is_accepted() {
    let mut test = generated_vector_length(
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(RUST_CLIENTS),
            ..Default::default()
        },
        ARTICLE_WITH_DEFAULTS,
        1536,
    );
    test.actions.extend([
        PatchCollection {
            patch: r#"[
                {"op":"add","path":"/Article/Fields/-","value":{"Name":"body_v","Kind":"[Float32!]"}},
                {"op":"add","path":"/Article/VectorEmbeddings/-","value":{"FieldName":"body_v","Fields":["title"]}}
            ]"#
            .into(),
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
            request: r#"query { Article(filter: {title: {_eq: "Engines"}}) { body_v } }"#.into(),
            result_types: Some(json!({ "/Article/0/body_v": "float32Array" })),
            expected_data: json!({ "Article": [{ "body_v": m::length(1536) }] }),
            ..Default::default()
        }
        .into(),
    ]);
    test.execute();
}

/// After a restart without the node defaults that completed `Texts`, a patch
/// adding an incomplete embedding to `Users` is refused, and removing `Texts`
/// in the same patch does not excuse it: a message `Texts` carried cancels
/// nothing in another collection.
#[test]
#[mantra_macros::req_test("defra.embedding.defaults.node")]
fn a_removed_collection_does_not_excuse_a_new_incomplete_embedding() {
    let add_users_embedding = |remove_texts: bool| {
        let remove = if remove_texts {
            r#"{"op":"remove","path":"/Texts"},"#
        } else {
            ""
        };
        PatchCollection {
            patch: format!(
                r#"[{remove}
                    {{"op":"add","path":"/Users/Fields/-","value":{{"Name":"vec","Kind":"[Float32!]"}}}},
                    {{"op":"add","path":"/Users/VectorEmbeddings/-","value":{{"FieldName":"vec","Fields":["name"]}}}}
                ]"#
            )
            .into(),
            expected_error: Some("embedding Provider cannot be empty".into()),
            ..Default::default()
        }
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            NewNode {
                database_dir: Some(String::new()),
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
                    type Texts {
                        text: String
                        vector: [Float32!] @embedding(fields: ["text"])
                    }
                    type Users {
                        name: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            Restart {
                without_embedding_defaults: true,
                ..Default::default()
            }
            .into(),
            add_users_embedding(false).into(),
            add_users_embedding(true).into(),
        ],
        ..Default::default()
    }
    .execute();
}
