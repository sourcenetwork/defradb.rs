//! A peer takes a chunk's vector when it comes after the chunk, and drops it
//! once the chunk is gone (`defra.chunk.embed.deferred.peer_order`).

use std::sync::Arc;

use db::chunk::hash::text_hash;
use db::collection::Collection;
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;

use super::chunk_forged::{
    chunk, chunks_of, merge, node_with, stored, write_update, Node, EMBEDDED_SDL,
};

const TEXT: &str = "original text";

async fn untexted_article(node: &Node) -> DocID {
    let articles = node.db.get_collection("Article").unwrap().unwrap();
    let mut doc = Document::new(articles.schema_arc());
    doc.set("title", NormalValue::String("t".into())).unwrap();
    db::AutoCommitMutator::new(Arc::clone(&node.db))
        .create("Article", doc)
        .await
        .unwrap()
        .doc_id
}

/// A chunk with no vector, created on `author` and merged on `peer`.
async fn merged_chunk(author: &Node, peer: &Node) -> (Collection, DocID, u64) {
    let parent = untexted_article(peer).await;
    let collection = chunks_of(author);
    let mut doc = chunk(&collection, &parent, TEXT, &text_hash(TEXT));
    let (id, short_id, created) =
        super::merge_handler_tests::create_doc_locally(&author.handler, &collection, &mut doc)
            .await;
    let outcome = merge(author, peer, &collection, &created.cid, &id.to_string())
        .await
        .unwrap();
    assert!(outcome.is_merged(), "{outcome:?}");
    (collection, id, short_id)
}

async fn vector_update(
    author: &Node,
    collection: &Collection,
    id: &DocID,
    short_id: u64,
    vector: [f64; 2],
) -> cid::Cid {
    let mut doc = Document::new(collection.schema_arc());
    doc.set_id(id.clone());
    doc.set("body_v", NormalValue::Float64Array(vector.to_vec()))
        .unwrap();
    write_update(author, collection, short_id, &doc, &["body_v"]).await
}

async fn vector_of(node: &Node, id: &DocID) -> Option<Vec<f64>> {
    let chunk = stored(node, &chunks_of(node), id).await?;
    match chunk.get("body_v") {
        Some(NormalValue::Float64Array(vector)) => Some(vector.clone()),
        Some(NormalValue::Float32Array(vector)) => {
            Some(vector.iter().map(|v| f64::from(*v)).collect())
        }
        _ => None,
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.peer_order")]
fn a_vector_that_follows_its_chunk_merges_and_may_change() {
    workers::block_on(async {
        let author = node_with(EMBEDDED_SDL, None).await;
        let peer = node_with(EMBEDDED_SDL, None).await;
        let (collection, id, short_id) = merged_chunk(&author, &peer).await;
        assert_eq!(vector_of(&peer, &id).await, None);

        for vector in [[1.0, 0.0], [0.0, 1.0]] {
            let update = vector_update(&author, &collection, &id, short_id, vector).await;
            let outcome = merge(&author, &peer, &collection, &update, &id.to_string())
                .await
                .unwrap();
            assert!(outcome.is_merged(), "{outcome:?}");
            assert_eq!(vector_of(&peer, &id).await, Some(vector.to_vec()));
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.peer_order")]
fn a_vector_that_reaches_a_peer_after_the_chunks_delete_is_dropped() {
    workers::block_on(async {
        let author = node_with(EMBEDDED_SDL, None).await;
        let peer = node_with(EMBEDDED_SDL, None).await;
        let (collection, id, short_id) = merged_chunk(&author, &peer).await;
        let update = vector_update(&author, &collection, &id, short_id, [1.0, 0.0]).await;
        let parent = {
            let chunk = stored(&peer, &chunks_of(&peer), &id).await.unwrap();
            let parent = chunk.get("_sourceID").and_then(NormalValue::as_str);
            DocID::from_string(parent.unwrap()).unwrap()
        };
        db::AutoCommitMutator::new(Arc::clone(&peer.db))
            .delete("Article", &parent)
            .await
            .unwrap();
        assert!(stored(&peer, &chunks_of(&peer), &id).await.is_none());

        let outcome = merge(&author, &peer, &collection, &update, &id.to_string())
            .await
            .unwrap();

        assert!(
            matches!(&outcome, defra_core::merge::MergeOutcome::Skipped { .. }),
            "{outcome:?}"
        );
        assert!(stored(&peer, &chunks_of(&peer), &id).await.is_none());
        let txn = peer.db.new_txn(true).await.unwrap();
        let kept = chunks_of(&peer)
            .get_with_datastore_include_deleted(
                &txn.datastore().unwrap(),
                db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &id.to_string())
                    .await
                    .unwrap()
                    .unwrap()
                    .doc_short_id,
                &id,
                true,
            )
            .await
            .unwrap()
            .unwrap();
        txn.force_discard().unwrap();
        assert!(kept.1, "the chunk is still deleted");
        assert!(kept.0.get("body_v").is_none(), "{:?}", kept.0);
    })
    .unwrap()
}
