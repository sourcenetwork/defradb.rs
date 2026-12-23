//! Switching a chunk collection's embedding configuration in place
//! (`defra.chunk.embed.switch`).

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddNACActorRelationship, Close, GetCollections,
    PatchCollection, Request, Start, MODEL_CAPTURE,
};
use integration_test::scenario::{captures, identity::NODE_IDENTITY_BASE, m, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::USER_ACP_POLICY;
use serde_json::json;

use super::access_support::{ALICE, BOB};
use super::embed_failure::{model_fails, MODEL_FAILED};
use super::embed_support::{
    add_embedded_collection, chunks_have_vectors, chunks_of, embedded_schema, embedding_input,
    model_embedded, vectors_written, vectors_written_as,
};
use super::support::{add_article_on, body, CHUNKS};

fn initial() -> Vec<Actions> {
    vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_on(&body(1, "rivers"), "article", None),
        // A chunk's vector follows its write's commit on this branch.
        vectors_written(None),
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

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn switch_replaces_searchable_chunks() {
    let mut actions = initial();
    actions.extend([
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID sourceCID }} }}").into(),
            common: Common {
                capture: captures([
                    ("oldChunk", format!("/data/{CHUNKS}/0/_docID").as_str()),
                    ("oldSource", format!("/data/{CHUNKS}/0/sourceCID").as_str()),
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
        // Replacement chunk keeps the exact `sourceCID` from the old chunk.
        Request {
            request: format!("query {{ {CHUNKS} {{ sourceCID }} }}").into(),
            expected_data: json!({
                CHUNKS: [{ "sourceCID": Text::reference("oldSource") }]
            }),
            ..Default::default()
        }
        .into(),
        add_article_on(&body(1, "music"), "newArticle", None),
        // The chunk's vector is written after its write commits.
        vectors_written(None),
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
            }))] }),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn model_failure_keeps_the_old_generation() {
    let mut actions = initial();
    actions.extend([
        model_fails().into(),
        switch(2, "", Some(MODEL_FAILED)).into(),
        chunks_have_vectors(&chunks_of(1, "rivers"), None),
    ]);
    TestCase::from_actions(actions).execute();
}

/// The protected source `a_protected_source_requires_bulk_read_authority`
/// builds, with NAC on: a node-owned node, an owner holding every node
/// permission, and one article only the owner may read.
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
        // A chunk's vector follows its write's commit on this branch; the owner reads the status.
        vectors_written_as(Some(1), None),
        model_embedded(&[embedding_input(&chunks_of(1, "rivers")[0])]),
    ]
}

/// The chunks of the one protected article, as the switch replaced them.
fn switched_chunk_has_replacement_vector(identity_seed: Option<u64>) -> Actions {
    let mut common = Common {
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

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn the_node_identity_can_switch_a_protected_source() {
    let mut actions = protected_generation();
    let mut patch = switch(2, "", None);
    patch.common.identity_seed = Some(NODE_IDENTITY_BASE);
    actions.extend([
        patch.into(),
        model_embedded(&[embedding_input(&chunks_of(1, "rivers")[0])]),
        // The chunk is read as the owner: DAC hides it from every other
        // identity, the node's own included.
        switched_chunk_has_replacement_vector(Some(1)),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_nac_bypass_holder_can_switch_a_protected_source() {
    let mut actions = protected_generation();
    // The direct grants a switch needs, `bypass-dac` among them. An `admin`
    // implies every permission in the node policy, so it would not pin this
    // path.
    for relation in ["patch-collection", "read-document", "bypass-dac"] {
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
        // The chunk is read as the owner: DAC hides it from every identity
        // but its owner, and the grants above are the switch's.
        switched_chunk_has_replacement_vector(Some(1)),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_nac_caller_without_bypass_dac_cannot_switch_a_protected_source() {
    let mut actions = protected_generation();
    for relation in ["patch-collection", "read-document"] {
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
    let mut patch = switch(2, "", Some("Permission: bypass-dac"));
    patch.common.identity_seed = Some(2);
    actions.extend([patch.into(), model_embedded(&[])]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_protected_source_requires_bulk_read_authority() {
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
        // The model is asked once the write has committed, not inside it.
        vectors_written(None),
        model_embedded(&[embedding_input(&chunks_of(1, "rivers")[0])]),
        patch.into(),
        model_embedded(&[]),
    ])
    .execute();
}
