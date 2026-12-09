//! Patches a chunk embedding switch refuses (`defra.chunk.embed.switch.refused`).

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{Actions, PatchCollection, Request, TxnBegin};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, chunks_have_vectors, chunks_of, model_embedded,
};
use super::embed_switch::switch;
use super::support::{add_article_on, body, on, CHUNKS};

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

fn switched_chunk_keeps_its_replacement_vector() -> Actions {
    let mut common = on(None);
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
        switched_chunk_keeps_its_replacement_vector(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_switch_cannot_change_the_embedding_url() {
    run(vec![refused(
        &format!(
            r#"[{{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/URL","value":"http://127.0.0.1:1"}}]"#
        ),
        "a generated chunk collection's embeddings cannot be mutated. Collection: Article__body_chunk",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_switch_cannot_change_the_embedding_max_tokens() {
    run(vec![refused(
        &format!(
            r#"[{{"op":"add","path":"/{CHUNKS}/VectorEmbeddings/0/MaxTokens","value":1}}]"#
        ),
        "a generated chunk collection's embeddings cannot be mutated. Collection: Article__body_chunk",
    )]);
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
