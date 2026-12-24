//! Chunk queries of every shape go through the chunk gate: counts, explains,
//! `_version` selections and filters an index can serve.

use serde_json::json;

use super::chunk_surfaces::add_article;
use super::chunk_update_journal::{merge_chunk, node, owner, Node, BODY, CHUNKS};

/// A peer holding one merged chunk of an owner's article, and the chunk's ID.
async fn one_chunk() -> (Node, String, String) {
    let author = node().await;
    let peer = node().await;
    let parent = add_article(&peer).await;
    let (chunk_id, _) = merge_chunk(&author, &peer, &parent, BODY, None).await;
    (peer, parent, chunk_id)
}

#[test]
fn a_chunk_query_can_be_explained() {
    workers::block_on(async {
        let (peer, _, _) = one_chunk().await;
        for explain in ["@explain", "@explain(type: execute)"] {
            let plan = peer
                .run(
                    &format!("query {explain} {{ {CHUNKS} {{ _docID }} }}"),
                    Some(owner()),
                )
                .await;
            assert!(plan["explain"]["executionErrors"].is_null(), "{plan}");
            assert!(plan.to_string().contains("permissionFilterNode"), "{plan}");
        }
    })
    .unwrap()
}

#[test]
fn an_explained_chunk_mutation_is_refused_as_the_mutation_is() {
    workers::block_on(async {
        let (peer, _, chunk_id) = one_chunk().await;
        for mutation in [
            format!(r#"add_{CHUNKS}(input: {{text: "t"}}) {{ _docID }}"#),
            format!(r#"update_{CHUNKS}(docID: "{chunk_id}", input: {{text: "t"}}) {{ _docID }}"#),
            format!(r#"delete_{CHUNKS}(docID: "{chunk_id}") {{ _docID }}"#),
        ] {
            let refused = peer.errors(&format!("mutation {{ {mutation} }}")).await;
            assert!(!refused.is_empty(), "{mutation}");
            let explained = peer
                .errors(&format!("mutation @explain {{ {mutation} }}"))
                .await;
            assert_eq!(explained, refused, "{mutation}");
            let executed = peer
                .run(
                    &format!("mutation @explain(type: execute) {{ {mutation} }}"),
                    Some(owner()),
                )
                .await;
            assert_eq!(
                executed["explain"]["executionErrors"],
                json!(refused),
                "{mutation}"
            );
        }
    })
    .unwrap()
}
