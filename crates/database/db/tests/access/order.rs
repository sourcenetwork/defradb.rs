//! A document's state is the merge of the blocks that count, whatever order
//! its blocks and its log arrived in. The history: the owner creates
//! "draft" and makes W an admin, W writes w1 and, on top of it, w2; the
//! owner makes E an admin and revokes W; E, having seen the revocation,
//! writes e1 on w1, at w2's height. Only the create and e1 count, so every
//! node reads "e1".

use cid::Cid;
use db::access::relationships::{ActionBody, CreateBody, OperationBlocks};
use defra_core::merge::MergeOutcome;

use super::documents::{admin, peer, Peer};
use super::relationships::op;

/// What a receiver takes in after the shared prefix, in some order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    /// W's w2.
    W2,
    /// The owner's grant to E and revocation of W.
    Log,
    /// The judgements the log owes.
    Drain,
    /// E's e1.
    E1,
}

struct History {
    doc: String,
    w2: (Cid, Vec<u8>),
    e1: (Cid, Vec<u8>),
    log: Vec<OperationBlocks>,
}

/// A fresh receiver holding the document's first block, w1 and the log up
/// to W's grant, everything judged; and the rest of the history.
async fn receiver(w2_text: &str) -> (Peer, History) {
    let peer = peer().await;
    let node = &peer.node;
    let (first, first_bytes) = peer.block(1, "draft", 1, &[], None).await;
    let doc = db::block::builder::derive_doc_id(&first);
    assert!(peer.merge(&first, &first_bytes, &doc, 1).await.is_merged());
    let (c, created) = op(
        node,
        1,
        ActionBody::Create(CreateBody {
            object: doc.clone(),
            collection: node.collection.clone(),
            links: vec![],
        }),
        &[],
    );
    let (g2, granted_w) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
    node.db
        .receive_relationship_operations(&node.policy, vec![created, granted_w])
        .await
        .unwrap();
    node.db.drain_document_judgements().await.unwrap();
    let (w1, w1_bytes) = peer.block(2, "w1", 2, &[first], Some(&[g2])).await;
    assert!(peer.merge(&w1, &w1_bytes, &doc, 2).await.is_merged());
    assert_eq!(peer.name(&doc).await.as_deref(), Some("w1"));

    let (g3, granted_e) = op(node, 1, ActionBody::Grant(admin(&doc, 3)), &[g2]);
    let (r, revoked) = op(node, 1, ActionBody::Revoke(admin(&doc, 2)), &[g3]);
    let w2 = peer.block(2, w2_text, 3, &[w1], Some(&[g2])).await;
    let e1 = peer.block(3, "e1", 3, &[w1], Some(&[r])).await;
    (
        peer,
        History {
            doc,
            w2,
            e1,
            log: vec![granted_e, revoked],
        },
    )
}

/// The text a fresh receiver reads once `arrivals` came in that order, w2
/// reading `w2_text`, after which it drains what is owed and lets what was
/// held back merge.
async fn text_after(arrivals: &[Arrival], w2_text: &str) -> Option<String> {
    let (peer, history) = receiver(w2_text).await;
    let node = &peer.node;
    let mut e1_held = false;
    for arrival in arrivals {
        match arrival {
            Arrival::W2 => {
                let (cid, bytes) = &history.w2;
                let merged = peer.merge(cid, bytes, &history.doc, 2).await;
                assert!(merged.is_merged(), "{arrivals:?}: w2 {merged:?}");
            }
            Arrival::Log => {
                let received = node
                    .db
                    .receive_relationship_operations(&node.policy, history.log.clone())
                    .await
                    .unwrap();
                peer.handler
                    .release_access(&received.stored, &[], &[])
                    .await;
            }
            Arrival::Drain => node.db.drain_document_judgements().await.unwrap(),
            Arrival::E1 => {
                let (cid, bytes) = &history.e1;
                match peer.merge(cid, bytes, &history.doc, 3).await {
                    MergeOutcome::Skipped {
                        terminal: false, ..
                    } => e1_held = true,
                    merged => assert!(merged.is_merged(), "{arrivals:?}: e1 {merged:?}"),
                }
            }
        }
    }
    node.db.drain_document_judgements().await.unwrap();
    if e1_held {
        peer.merged_later(&history.e1.0).await;
    }
    peer.name(&history.doc).await
}

fn permutations(items: &[Arrival]) -> Vec<Vec<Arrival>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut all = Vec::new();
    for (at, item) in items.iter().enumerate() {
        let mut rest = items.to_vec();
        rest.remove(at);
        for mut tail in permutations(&rest) {
            tail.insert(0, *item);
            all.push(tail);
        }
    }
    all
}

/// The revision scenario's order: the node holds w2 and takes in the log,
/// judged, before e1. It reads e1, as a node that took e1 first does.
#[test]
#[mantra_macros::req_test("defra.acp.documents.order")]
fn a_valid_block_merged_after_a_rebuild_from_void_blocks_counts() {
    workers::block_on(async {
        use Arrival::*;
        assert_eq!(
            text_after(&[W2, Log, Drain, E1], "w2").await.as_deref(),
            Some("e1"),
            "log first"
        );
        assert_eq!(
            text_after(&[W2, E1, Log, Drain], "w2").await.as_deref(),
            Some("e1"),
            "e1 first"
        );
    })
    .unwrap()
}

/// Every order of the same arrivals gives the same text: the merge of the
/// blocks that count.
#[test]
#[mantra_macros::req_test("defra.acp.documents.order")]
fn every_arrival_order_reads_the_merge_of_the_blocks_that_count() {
    workers::block_on(async {
        use Arrival::*;
        // A w2 that sorts after "draft" and "e1" would win their tie at its
        // height too, its data shown though it does not count.
        for w2 in ["w2", "w2, which sorts last"] {
            for order in permutations(&[W2, Log, Drain, E1]) {
                assert_eq!(
                    text_after(&order, w2).await.as_deref(),
                    Some("e1"),
                    "{w2:?} {order:?}"
                );
            }
        }
    })
    .unwrap()
}
