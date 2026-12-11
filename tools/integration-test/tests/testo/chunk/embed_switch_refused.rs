//! Patches a chunk embedding switch refuses (`defra.chunk.embed.switch.refused`).

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{Actions, NewNode, PatchCollection, TxnBegin, MODEL_CAPTURE};
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, chunks_have_vectors, chunks_of, model_embedded,
};
use super::embed_switch::switch;
use super::support::{add_article_on, body, without_default_node, CHUNKS};

fn initial() -> Vec<Actions> {
    vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_on(&body(1, "rivers"), "article", None),
    ]
}

fn refused(patch: &str, error: &str) -> Actions {
    PatchCollection {
        patch: patch.into(),
        expected_error: Some(error.into()),
        ..Default::default()
    }
    .into()
}

fn run(extra: Vec<Actions>) {
    let mut actions = initial();
    actions.extend(extra);
    actions.push(chunks_have_vectors(&chunks_of(1, "rivers"), None));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_lens_is_refused_with_a_switch() {
    let mut patch = switch(
        2,
        "-replacement",
        Some("a lens cannot be supplied with a chunk embedding switch"),
    );
    patch.lens = Some(Lens {
        lenses: Some(vec![LensModule {
            arguments: json!({ "dst": "text", "value": "x" }),
            path: "bin/lenses/set-default.wasm".into(),
        }]),
    });
    run(vec![patch.into()]);
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_patch_cannot_set_the_embedding_generation() {
    run(vec![refused(
        &format!(r#"[{{"op":"add","path":"/{CHUNKS}/EmbeddingGeneration","value":"forged"}}]"#),
        "embedding generation is assigned by a chunk embedding switch",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_switched_generation_cannot_be_deactivated_by_hand() {
    let mut actions = initial();
    actions.extend([
        switch(2, "-replacement", None).into(),
        refused(
            &format!(r#"[{{"op":"replace","path":"/{CHUNKS}/IsActive","value":false}}]"#),
            "the active chunk embedding generation can only change through a chunk embedding switch",
        ),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_switch_cannot_clear_a_stored_embedding_setting() {
    // A cleared value would resolve through each node's own defaults, so two
    // nodes would embed the same chunk with different provider, model or URL.
    let mut actions = initial();
    for setting in ["Provider", "Model", "URL"] {
        actions.push(refused(
            &format!(r#"[{{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/{setting}","value":""}}]"#),
            "a generated chunk collection's embeddings cannot be mutated. Collection: Article__body_chunk",
        ));
    }
    actions.push(chunks_have_vectors(&chunks_of(1, "rivers"), None));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_switch_is_refused_in_an_explicit_transaction() {
    let mut patch = switch(
        2,
        "-replacement",
        Some("a chunk embedding switch cannot run in an explicit transaction"),
    );
    patch.txn = Some(0);
    run(vec![TxnBegin::default().into(), patch.into()]);
}

/// A switch that clears a provider, model or URL the stored chunk embedding
/// names is refused, though this node's own embedding URL would answer for
/// the cleared one: each node would fill it from its own defaults, so the
/// stored embedding would no longer say what embedded the chunks.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_switch_cannot_clear_a_setting_the_embedding_names() {
    let mut actions: Vec<Actions> = vec![NewNode {
        embedding_shift: Some(0),
        ..Default::default()
    }
    .into()];
    actions.extend(initial());
    actions.extend([
        PatchCollection {
            patch: Text::concat([
                Text::from(format!(
                    r#"[{{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/URL","value":""}},{{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/Model","value":""#
                )),
                Text::reference(MODEL_CAPTURE),
                Text::from(r#"-replacement"}]"#),
            ]),
            expected_error: Some(format!(
                "a generated chunk collection's embeddings cannot be mutated. Collection: {CHUNKS}"
            )),
            ..Default::default()
        }
        .into(),
        chunks_have_vectors(&chunks_of(1, "rivers"), None),
    ]);
    without_default_node(actions).execute();
}
