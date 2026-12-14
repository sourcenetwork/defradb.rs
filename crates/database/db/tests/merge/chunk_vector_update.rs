//! A peer takes a chunk's vector when it comes after the chunk, and drops it
//! once the chunk is gone (`defra.chunk.embed.deferred.peer_order`).

use std::sync::Arc;

use db::chunk::hash::text_hash;
use db::collection::Collection;
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;

use super::chunk_forged::{
    chunks_of, merge, node_with, sourced_chunk, stored, write_sourced_chunk, write_update, Node,
    EMBEDDED_SDL,
};

const TEXT: &str = "original text";

/// The parent's DocID and the commit of its create, the source a chunk names.
async fn untexted_article(node: &Node) -> (DocID, String) {
    let articles = node.db.get_collection("Article").unwrap().unwrap();
    let mut doc = Document::new(articles.schema_arc());
    doc.set("title", NormalValue::String("t".into())).unwrap();
    let created = db::AutoCommitMutator::new(Arc::clone(&node.db))
        .create("Article", doc)
        .await
        .unwrap();
    (
        created.doc_id,
        created.commit_cid.expect("a create commits").to_string(),
    )
}

/// A chunk with no vector, created on `author` and merged on `peer`, and the
/// commit it was cut from.
async fn merged_chunk(author: &Node, peer: &Node) -> (Collection, DocID, u64, String) {
    let (parent, source) = untexted_article(peer).await;
    let collection = chunks_of(author);
    let mut doc = sourced_chunk(&collection, &parent, TEXT, &text_hash(TEXT), &source);
    let (id, short_id, first) = write_sourced_chunk(author, &collection, &mut doc).await;
    let outcome = merge(author, peer, &collection, &first, &id.to_string())
        .await
        .unwrap();
    assert!(outcome.is_merged(), "{outcome:?}");
    (collection, id, short_id, source)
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
        let (collection, id, short_id, _) = merged_chunk(&author, &peer).await;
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
        let (collection, id, short_id, _) = merged_chunk(&author, &peer).await;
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

/// An update of `fields` the author's own write path would never make.
async fn update_to(
    author: &Node,
    collection: &Collection,
    id: &DocID,
    short_id: u64,
    value: NormalValue,
) -> cid::Cid {
    let mut doc = Document::new(collection.schema_arc());
    doc.set_id(id.clone());
    doc.set_unchecked("body_v".to_string(), value);
    write_update(author, collection, short_id, &doc, &["body_v"]).await
}

const INDEXED_SDL: &str = r#"
    type Article {
        title: String
        body: String @chunk(maxChars: 64)
        body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://127.0.0.1:9") @index(vector: {dimensions: 2})
    }
"#;

/// Every peer refuses a delta of a chunk's vector that is no vector of the
/// declared length, whether or not the chunk holds one already.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.peer_vector")]
fn a_delta_that_is_no_vector_of_the_declared_length_is_refused() {
    workers::block_on(async {
        for (sdl, why) in [
            (
                INDEXED_SDL,
                "a chunk's vector must be 2 numbers. Field: body_v",
            ),
            (
                EMBEDDED_SDL,
                "a chunk's vector must be a list of numbers. Field: body_v",
            ),
        ] {
            let bad = [
                NormalValue::Null,
                NormalValue::String("no vector".into()),
                NormalValue::Float64Array(Vec::new()),
                NormalValue::Float64Array(vec![f64::NAN, 0.0]),
                NormalValue::Float64Array(vec![1.0, 0.0, 0.0]),
            ];
            for (at, value) in bad.into_iter().enumerate() {
                // With no declared length, a vector of any length will do.
                if sdl == EMBEDDED_SDL && at == 4 {
                    continue;
                }
                for stored in [false, true] {
                    let author = node_with(sdl, None).await;
                    let peer = node_with(sdl, None).await;
                    let (collection, id, short_id, _) = merged_chunk(&author, &peer).await;
                    let before = match stored {
                        true => {
                            let update =
                                vector_update(&author, &collection, &id, short_id, [1.0, 0.0])
                                    .await;
                            merge(&author, &peer, &collection, &update, &id.to_string())
                                .await
                                .unwrap();
                            Some(vec![1.0, 0.0])
                        }
                        false => None,
                    };
                    let update =
                        update_to(&author, &collection, &id, short_id, value.clone()).await;

                    let outcome =
                        merge(&author, &peer, &collection, &update, &id.to_string()).await;

                    let refused = match &outcome {
                        Ok(defra_core::merge::MergeOutcome::Rejected { reason }) => {
                            reason.contains(why)
                        }
                        _ => false,
                    };
                    assert!(refused, "{value:?}, stored: {stored}: {outcome:?}");
                    assert_eq!(vector_of(&peer, &id).await, before);
                }
            }
        }
    })
    .unwrap()
}

/// The delta decides, not the document it lands on: a bad one refused before
/// or after a real one leaves the real one.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.peer_vector")]
fn a_refused_delta_is_refused_in_any_order() {
    workers::block_on(async {
        for bad_first in [true, false] {
            let author = node_with(INDEXED_SDL, None).await;
            let peer = node_with(INDEXED_SDL, None).await;
            let (collection, id, short_id, source) = merged_chunk(&author, &peer).await;
            let other = node_with(INDEXED_SDL, None).await;
            let good = vector_update(&author, &collection, &id, short_id, [1.0, 0.0]).await;
            // The same chunk again: one DocID, so neither is behind the other.
            let mut doc = sourced_chunk(
                &collection,
                &parent_of(&peer, &id).await,
                TEXT,
                &text_hash(TEXT),
                &source,
            );
            let (other_id, other_short, _) =
                write_sourced_chunk(&other, &collection, &mut doc).await;
            assert_eq!(other_id, id, "the same chunk");
            let bad = update_to(
                &other,
                &chunks_of(&other),
                &id,
                other_short,
                NormalValue::Null,
            )
            .await;

            let order: [(&Node, &cid::Cid); 2] = match bad_first {
                true => [(&other, &bad), (&author, &good)],
                false => [(&author, &good), (&other, &bad)],
            };
            for (from, update) in order {
                let outcome = merge(from, &peer, &collection, update, &id.to_string())
                    .await
                    .unwrap();
                assert_eq!(outcome.is_merged(), update == &good, "{outcome:?}");
            }

            assert_eq!(vector_of(&peer, &id).await, Some(vec![1.0, 0.0]));
        }
    })
    .unwrap()
}

async fn parent_of(node: &Node, id: &DocID) -> DocID {
    let chunk = stored(node, &chunks_of(node), id).await.unwrap();
    let parent = chunk.get("_sourceID").and_then(NormalValue::as_str);
    DocID::from_string(parent.unwrap()).unwrap()
}
