use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddNACActorRelationship, Close, GetCollections,
    PatchCollection, Request, Start, MODEL_CAPTURE,
};
use integration_test::scenario::{captures, identity::NODE_IDENTITY_BASE, m, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::USER_ACP_POLICY;
use serde_json::{json, Value};

use super::access_support::{ALICE, BOB};
use super::embed_failure::{model_fails, MODEL_FAILED};
use super::embed_support::{
    add_embedded_collection, chunks_have_vectors, chunks_of, embedded_schema, embedding_input,
    model_embedded,
};
use super::support::{
    add_article_on, body, eventually, replicated_pair_with, without_default_node, CHUNKS,
};

fn initial() -> Vec<Actions> {
    vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_on(&body(1, "rivers"), "article", None),
    ]
}

pub(super) fn switch(
    dimensions: u32,
    suffix: &str,
    expected_error: Option<&str>,
) -> PatchCollection {
    let prefix = format!(
        r#"[
            {{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/Provider","value":"ollama"}},
            {{"op":"replace","path":"/{CHUNKS}/Indexes/1/KindDescription/Dimensions","value":{dimensions}}},
            {{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/Model","value":""#
    );
    PatchCollection {
        patch: Text::concat([
            Text::from(prefix),
            Text::reference(MODEL_CAPTURE),
            Text::from(format!(r#"{suffix}"}}]"#)),
        ]),
        expected_error: expected_error.map(str::to_owned),
        ..Default::default()
    }
}

fn switched_chunk_has_replacement_vector(
    node: Option<&str>,
    identity_seed: Option<u64>,
) -> Actions {
    let mut common = Common {
        node: node.map(str::to_owned),
        identity_seed,
        ..Default::default()
    };
    common.unordered = vec![format!("/data/{CHUNKS}")];
    Request {
        request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
        expected_data: json!({ CHUNKS: [{
            "text": chunks_of(1, "rivers")[0],
            "body_v": [1.0, 0.0],
        }] }),
        common,
        ..Default::default()
    }
    .into()
}

fn protected_generation() -> Vec<Actions> {
    let owner = Common {
        identity_seed: Some(1),
        ..Default::default()
    };
    vec![
        model_embedded(&[]),
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            node_identity_seed: Some(0),
            common: owner.clone(),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..owner.clone()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: embedded_schema(Some("policy")),
            common: owner.clone(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "secret", "body": body(1, "rivers") })),
            common: owner,
            ..Default::default()
        }
        .into(),
        model_embedded(&[embedding_input(&chunks_of(1, "rivers")[0])]),
    ]
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn switch_replaces_searchable_chunks() {
    let mut actions = initial();
    actions.extend([
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID sourceCID hash }} }}").into(),
            common: Common {
                capture: captures([
                    ("oldChunk", format!("/data/{CHUNKS}/0/_docID").as_str()),
                    (
                        "oldSource",
                        format!("/data/{CHUNKS}/0/sourceCID").as_str(),
                    ),
                    ("oldHash", format!("/data/{CHUNKS}/0/hash").as_str()),
                ]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        switch(2, "-replacement", None).into(),
        Request {
            request: Text::concat([
                Text::from(format!("query {{ {CHUNKS}(docID: [\"")),
                Text::reference("oldChunk"),
                Text::from("\"]) { text } }"),
            ]),
            expected_data: json!({ CHUNKS: [] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(format!(
                    "query {{ {CHUNKS}(filter: {{sourceCID: {{_eq: \""
                )),
                Text::reference("oldSource"),
                Text::from("\"}}) { text body_v sourceCID hash } }"),
            ]),
            expected_data: json!({ CHUNKS: [
                {
                    "text": chunks_of(1, "rivers")[0],
                    "body_v": [1.0, 0.0],
                    "sourceCID": m::r("oldSource"),
                    "hash": m::r("oldHash"),
                },
            ] }),
            ..Default::default()
        }
        .into(),
        add_article_on(&body(1, "music"), "newArticle", None),
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: 4) {{
                    text body_v source {{ title }} sim: SIMILARITY(body_v: {{vector: [0, 1]}})
                }} }}"
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                { "text": chunks_of(1, "music")[0], "body_v": [0.0, 1.0], "source": { "title": "t" }, "sim": 1.0 },
                { "text": chunks_of(1, "rivers")[0], "body_v": [1.0, 0.0], "source": { "title": "t" }, "sim": 0.0 },
            ] }),
            common: Common {
                unordered: vec![format!("/data/{CHUNKS}")],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn wrong_dimensions_keep_the_old_generation() {
    let mut actions = initial();
    actions.extend([
        switch(4, "-replacement", Some("returned 2 dimensions, expected 4")).into(),
        chunks_have_vectors(&chunks_of(1, "rivers"), None),
        // The definition is the one before the switch: the old provider, the
        // old dimensions and no generation.
        GetCollections {
            collection_name: Some(CHUNKS.into()),
            expected_data: json!({ "collections": [m::object(json!({
                "VectorEmbeddings": [m::object(json!({ "Provider": "openai" }))],
                "Indexes": [
                    m::nonempty(),
                    m::object(json!({
                        "KindDescription": m::object(json!({ "Dimensions": 3 })),
                    })),
                ],
                "EmbeddingGeneration": m::optional(Value::Null),
            }))] }),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn provider_failure_keeps_the_old_generation() {
    let mut actions = initial();
    actions.extend([
        model_fails().into(),
        switch(2, "", Some(MODEL_FAILED)).into(),
        chunks_have_vectors(&chunks_of(1, "rivers"), None),
        GetCollections {
            collection_name: Some(CHUNKS.into()),
            expected_data: json!({ "collections": [m::object(json!({
                "VectorEmbeddings": [m::object(json!({ "Provider": "openai" }))],
                "Indexes": [
                    m::nonempty(),
                    m::object(json!({
                        "KindDescription": m::object(json!({ "Dimensions": 3 })),
                    })),
                ],
                "EmbeddingGeneration": m::optional(Value::Null),
            }))] }),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_protected_source_requires_bulk_read_authority() {
    // Under the model's own name, so the mock files the switch's texts where
    // `model_embedded` reads them.
    let mut patch = switch(2, "", Some("Permission: bypass-dac"));
    patch.common.identity_seed = Some(BOB);
    TestCase::from_actions(vec![
        model_embedded(&[]),
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            common: Common {
                identity_seed: Some(ALICE),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: embedded_schema(Some("policy")),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "secret", "body": body(1, "rivers") })),
            common: Common {
                identity_seed: Some(ALICE),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        model_embedded(&[embedding_input(&chunks_of(1, "rivers")[0])]),
        patch.into(),
        model_embedded(&[]),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_peer_rejects_replacement_chunks_from_a_switched_generation() {
    let old = chunks_of(1, "rivers");
    let mut actions = vec![model_embedded(&[])];
    actions.extend(replicated_pair_with(
        embedded_schema(None),
        &["Article", CHUNKS],
    ));
    let mut switched = switch(2, "-replacement", None);
    switched.common.node = Some("db0".into());
    actions.extend([
        add_article_on(&body(1, "rivers"), "article", Some("db0")),
        model_embedded(&[embedding_input(&old[0])]),
        eventually(chunks_have_vectors(&old, Some("db1"))),
        switched.into(),
        switched_chunk_has_replacement_vector(Some("db0"), None),
        eventually(chunks_have_vectors(&old, Some("db1"))),
        model_embedded(&[]),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn the_node_identity_can_switch_a_protected_source() {
    let mut actions = protected_generation();
    let mut patch = switch(2, "", None);
    patch.common.identity_seed = Some(NODE_IDENTITY_BASE);
    actions.extend([
        patch.into(),
        model_embedded(&[embedding_input(&chunks_of(1, "rivers")[0])]),
        switched_chunk_has_replacement_vector(None, Some(1)),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_nac_bypass_holder_can_switch_a_protected_source() {
    let mut actions = protected_generation();
    for relation in ["admin", "bypass-dac"] {
        actions.push(
            AddNACActorRelationship {
                target_identity_seed: Some(2),
                relation: relation.into(),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    let mut patch = switch(2, "", None);
    patch.common.identity_seed = Some(2);
    actions.extend([
        patch.into(),
        model_embedded(&[embedding_input(&chunks_of(1, "rivers")[0])]),
        switched_chunk_has_replacement_vector(None, Some(1)),
    ]);
    TestCase::from_actions(actions).execute();
}
