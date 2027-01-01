//! A collection block names the documents in a branchable collection's
//! verifiable history. Merging one walks its links, then writes the new
//! collection head.
//!
//! A root with an unprocessed link does not record a head or discharge the
//! block. An incomplete ancestor can still merge the documents it holds
//! without recording its own head, so a later delivery can finish it.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use crypto::PrivateKey as _;
use db::database::DB;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{
    Block, CollectionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload,
    Signature, SignatureHeader, SignatureType,
};
use defra_core::merge::{BlockMetadata, MergeBlock, MergeHandler, MergeOutcome};
use document::NormalValue;
use query::mutator::DocMutator;
use storage::RegolithStore;

fn collection_id() -> String {
    crate::common::schema::parsed(LEDGER_SDL).collection_id
}

const LEDGER_SDL: &str = "type Ledger @branchable { body: String }";

type Handler = DbMergeHandler;

async fn node() -> (Arc<DB>, Handler, Arc<DefraBlockstore>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), LEDGER_SDL)
        .await
        .unwrap();
    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    let handler = DbMergeHandler::new(db.clone(), blockstore.clone());
    (db, handler, blockstore)
}

/// A genesis composite setting `body`, with its field block.
fn document(value: &str) -> (Cid, Vec<(Cid, Vec<u8>)>) {
    let field = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "body".to_string(),
            priority: 1,
            collection_version_id: crate::common::schema::parsed(LEDGER_SDL).version_id,
            data: db::block::builder::encode_value_as_cbor(&NormalValue::String(value.to_string()))
                .unwrap(),
        }),
        vec![],
        vec![],
    );
    let field_cid = field.generate_cid().unwrap();
    let composite = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: crate::common::schema::parsed(LEDGER_SDL).version_id,
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new("body", field_cid)],
    );
    let composite_cid = composite.generate_cid().unwrap();
    (
        composite_cid,
        vec![
            (field_cid, field.to_dag_cbor().unwrap()),
            (composite_cid, composite.to_dag_cbor().unwrap()),
        ],
    )
}

/// A collection block linking `documents`.
fn collection_block(documents: &[Cid]) -> (Cid, Vec<u8>) {
    collection_block_over(documents, &[])
}

/// A collection block linking `documents`, superseding `heads`.
fn collection_block_over(documents: &[Cid], heads: &[Cid]) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Collection(CollectionDeltaPayload {
            collection_version_id: crate::common::schema::parsed(LEDGER_SDL).version_id,
            priority: if heads.is_empty() { 1 } else { 2 },
        }),
        heads.to_vec(),
        documents
            .iter()
            .map(|cid| DAGLink::new("_head", *cid))
            .collect(),
    );
    let cid = block.generate_cid().unwrap();
    (cid, block.to_dag_cbor().unwrap())
}

async fn merge(handler: &Handler, cid: &Cid, bytes: &[u8]) -> MergeOutcome {
    handler
        .handle_block(
            cid,
            bytes,
            BlockMetadata::normal("", &collection_id(), "peer-did", Some("peer"), false),
        )
        .await
        .unwrap()
}

async fn signed_collection_block(
    documents: &[Cid],
    key: &crypto::Ed25519PrivateKey,
    blockstore: &DefraBlockstore,
) -> (Cid, Vec<u8>, Cid) {
    let (_, bytes) = collection_block(documents);
    let mut block = Block::from_dag_cbor(&bytes).unwrap();
    let public_hex = hex::encode(key.public_key().raw());
    let signature = Signature::new(
        SignatureHeader::new(SignatureType::EdDSA, public_hex.into_bytes()),
        key.sign(&block.to_dag_cbor().unwrap()).unwrap(),
    );
    let signature_cid = signature.generate_cid().unwrap();
    blockstore
        .put(&signature_cid, &signature.to_dag_cbor().unwrap())
        .await
        .unwrap();
    block.signature = Some(signature_cid);
    let bytes = block.to_dag_cbor().unwrap();
    (block.generate_cid().unwrap(), bytes, signature_cid)
}

/// The collection's live heads, as CID text.
async fn collection_heads(db: &Arc<DB>) -> Vec<String> {
    let collection = db.get_collection("Ledger").unwrap().unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let heads = db::block::heads::live_collection_heads(
        &txn.headstore().unwrap(),
        collection.resolved_root_id(),
    )
    .await
    .unwrap()
    .live;
    let _ = txn.discard();
    heads.iter().map(ToString::to_string).collect()
}

async fn document_is_stored(db: &Arc<DB>, genesis: &Cid) -> bool {
    let doc_id = document::DocID::from_string(&db::block::builder::derive_doc_id(genesis)).unwrap();
    db::AutoCommitMutator::new(db.clone())
        .get_for_update("Ledger", &doc_id)
        .await
        .unwrap()
        .is_some()
}

#[test]
fn a_collection_block_whose_link_is_not_held_installs_no_head() {
    workers::block_on(async {
        let (db, handler, blockstore) = node().await;
        // The composite is authored but never delivered, so the link is missing.
        let (composite_cid, _) = document("first");
        let (cid, bytes) = collection_block(&[composite_cid]);
        blockstore.put(&cid, &bytes).await.unwrap();

        let outcome = merge(&handler, &cid, &bytes).await;

        assert!(
            matches!(
                &outcome,
                MergeOutcome::Skipped {
                    terminal: false,
                    reason
                } if reason.contains("not held")
            ),
            "a block whose named document was never merged must be retryable, not \
         discharged: {outcome:?}"
        );
        assert!(
            collection_heads(&db).await.is_empty(),
            "no head may be installed for a history this node does not hold"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.orphan_gc.signature_owner")]
fn a_merged_collection_block_owns_its_detached_signature() {
    workers::block_on(async {
        for batched in [false, true] {
            let (db, handler, blockstore) = node().await;
            let (composite_cid, blocks) = document("first");
            for (block_cid, block_bytes) in &blocks {
                blockstore.put(block_cid, block_bytes).await.unwrap();
            }
            let key = crypto::generate_ed25519().unwrap();
            let (cid, bytes, signature_cid) =
                signed_collection_block(&[composite_cid], &key, &blockstore).await;
            blockstore.put(&cid, &bytes).await.unwrap();
            let outcome = if batched {
                merge_batch(&handler, &cid, &bytes).await
            } else {
                handler
                    .handle_block(
                        &cid,
                        &bytes,
                        BlockMetadata::normal(
                            "",
                            &collection_id(),
                            "peer-did",
                            Some("peer"),
                            false,
                        ),
                    )
                    .await
                    .unwrap()
            };
            assert_eq!(outcome, MergeOutcome::Merged);

            let txn = db.new_txn(true).await.unwrap();
            let owners = db::docid::map::get_doc_ids_for_block(
                &txn.systemstore().unwrap(),
                &signature_cid.to_string(),
            )
            .await
            .unwrap();
            assert!(
                owners.is_empty(),
                "a collection merge invents no document owner"
            );
            assert_eq!(
                db::block::attribution::collection_signature_version(
                    &txn.systemstore().unwrap(),
                    &signature_cid
                )
                .await
                .unwrap(),
                Some(collection_id()),
            );
            assert!(
                blockstore.is_merged(&signature_cid).await.unwrap(),
                "the merged signature is no longer an orphan candidate"
            );
        }
    })
    .unwrap()
}

/// A merged collection block replayed through a fresh handler, as after a
/// restart, is a terminal skip that names it applied, on the single and the
/// batch path, so replication forwards it before it marks it merged.
#[test]
fn a_merged_collection_block_replayed_after_a_restart_reads_as_applied() {
    workers::block_on(async {
        let (db, handler, blockstore) = node().await;
        let (composite_cid, blocks) = document("first");
        for (block_cid, block_bytes) in &blocks {
            blockstore.put(block_cid, block_bytes).await.unwrap();
        }
        let (cid, bytes) = collection_block(&[composite_cid]);
        blockstore.put(&cid, &bytes).await.unwrap();
        assert_eq!(merge(&handler, &cid, &bytes).await, MergeOutcome::Merged);

        let restarted = || DbMergeHandler::new(db.clone(), blockstore.clone());
        for outcome in [
            merge(&restarted(), &cid, &bytes).await,
            merge_batch(&restarted(), &cid, &bytes).await,
        ] {
            assert!(
                matches!(&outcome, MergeOutcome::Skipped { reason, terminal: true }
                    if MergeOutcome::skip_reason_is_applied(reason)),
                "{outcome:?}"
            );
        }
    })
    .unwrap()
}

#[test]
fn a_collection_block_whose_links_are_held_merges_and_installs_its_head() {
    workers::block_on(async {
        let (db, handler, blockstore) = node().await;
        let (composite_cid, blocks) = document("first");
        for (block_cid, block_bytes) in &blocks {
            blockstore.put(block_cid, block_bytes).await.unwrap();
        }
        let (cid, bytes) = collection_block(&[composite_cid]);
        blockstore.put(&cid, &bytes).await.unwrap();

        let outcome = merge(&handler, &cid, &bytes).await;

        assert_eq!(outcome, MergeOutcome::Merged);
        let heads = collection_heads(&db).await;
        assert_eq!(heads.len(), 1, "{heads:?}");
        assert!(heads[0].contains(&cid.to_string()), "{heads:?}");
    })
    .unwrap()
}

/// A partial DAG is an ordinary condition on the receive path: a CAR is
/// truncated at its block and byte caps and the receiver is handed whatever
/// fitted. A historical collection block missing a link must therefore not
/// abort the root's merge, or deep catch-up over a large branchable collection
/// never progresses.
#[test]
fn an_ancestor_missing_a_link_does_not_abort_the_root() {
    workers::block_on(async {
        let (db, handler, blockstore) = node().await;

        // The ancestor names a document that never arrived.
        let (absent, _) = document("historical");
        let (ancestor_cid, ancestor_bytes) = collection_block(&[absent]);
        blockstore
            .put(&ancestor_cid, &ancestor_bytes)
            .await
            .unwrap();

        // The root holds everything it names.
        let (present, blocks) = document("current");
        for (cid, bytes) in &blocks {
            blockstore.put(cid, bytes).await.unwrap();
        }
        let (root_cid, root_bytes) = collection_block_over(&[present], &[ancestor_cid]);
        blockstore.put(&root_cid, &root_bytes).await.unwrap();

        let outcome = merge(&handler, &root_cid, &root_bytes).await;

        assert_eq!(
            outcome,
            MergeOutcome::Merged,
            "the root's own links were all processed"
        );
        let heads = collection_heads(&db).await;
        assert!(
            heads.iter().any(|key| key.contains(&root_cid.to_string())),
            "the root's head must install: {heads:?}"
        );
    })
    .unwrap()
}

/// Unlike a missing link, a reserved priority below a linked composite
/// refuses the whole history, even when the link belongs to a parent frame.
#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn a_reserved_composite_ancestor_in_a_parent_collection_refuses_the_root() {
    workers::block_on(async {
        let composite = |priority, heads| {
            Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: crate::common::schema::parsed(LEDGER_SDL).version_id,
                    priority,
                    status: 1,
                }),
                heads,
                vec![],
            )
        };
        let reserved = composite(u64::MAX, vec![]);
        let reserved_cid = reserved.generate_cid().unwrap();
        let linked = composite(2, vec![reserved_cid]);
        let linked_cid = linked.generate_cid().unwrap();
        let (parent_cid, parent_bytes) = collection_block(&[linked_cid]);
        let (present, mut blocks) = document("current");
        blocks.push((reserved_cid, reserved.to_dag_cbor().unwrap()));
        blocks.push((linked_cid, linked.to_dag_cbor().unwrap()));
        blocks.push((parent_cid, parent_bytes));
        let (root_cid, root_bytes) = collection_block_over(&[present], &[parent_cid]);

        for transactional in [false, true] {
            let (db, handler, blockstore) = node().await;
            for (cid, bytes) in &blocks {
                blockstore.put(cid, bytes).await.unwrap();
            }
            blockstore.put(&root_cid, &root_bytes).await.unwrap();

            if transactional {
                assert_eq!(
                    merge(&handler, &root_cid, &root_bytes).await,
                    MergeOutcome::rejected(
                        db::merge::MergeError::UnadvanceablePriority.to_string()
                    )
                );
            } else {
                let root = Block::from_dag_cbor(&root_bytes).unwrap();
                let CrdtDelta::Collection(payload) = &root.delta else {
                    panic!("expected a collection root");
                };
                let id = collection_id();
                let metadata = BlockMetadata::normal("", &id, "peer-did", Some("peer"), false);
                let error = handler
                    .process_collection_delta(&root_cid, &root, payload, &metadata, 0)
                    .await
                    .unwrap_err();
                assert!(
                    matches!(&error, db::Error::Merge(cause)
                        if matches!(**cause, db::merge::MergeError::UnadvanceablePriority)),
                    "{error:?}"
                );
            }
            assert!(collection_heads(&db).await.is_empty());
            assert!(!document_is_stored(&db, &present).await);
        }
    })
    .unwrap()
}

/// Tolerating an incomplete ancestor must not discharge it. The ancestor
/// records no head and is not marked merged, so a later delivery of that same
/// ancestor block walks it again and merges the document it names.
///
/// The root is a separate question: its own links were all held, so it merges
/// and is discharged. Re-driving the root therefore does not reach the
/// ancestor — the walk prunes at a merged CID — which is why recovery depends
/// on the ancestor block arriving again rather than on a retry of the root.
#[test]
fn an_incomplete_ancestor_merges_once_its_missing_link_arrives() {
    workers::block_on(async {
        let (db, handler, blockstore) = node().await;

        let (absent, absent_blocks) = document("historical");
        let (held, held_blocks) = document("other historical document");
        for (cid, bytes) in &held_blocks {
            blockstore.put(cid, bytes).await.unwrap();
        }
        let (ancestor_cid, ancestor_bytes) = collection_block(&[absent, held]);
        blockstore
            .put(&ancestor_cid, &ancestor_bytes)
            .await
            .unwrap();

        let (present, blocks) = document("current");
        for (cid, bytes) in &blocks {
            blockstore.put(cid, bytes).await.unwrap();
        }
        let (root_cid, root_bytes) = collection_block_over(&[present], &[ancestor_cid]);
        blockstore.put(&root_cid, &root_bytes).await.unwrap();

        assert_eq!(
            merge(&handler, &root_cid, &root_bytes).await,
            MergeOutcome::Merged
        );
        assert!(document_is_stored(&db, &held).await);
        assert!(!document_is_stored(&db, &absent).await);
        assert!(
            !collection_heads(&db)
                .await
                .iter()
                .any(|key| key.contains(&ancestor_cid.to_string())),
            "an ancestor whose link went unprocessed must install no head"
        );

        // The missing document arrives, and the ancestor is delivered again.
        for (cid, bytes) in &absent_blocks {
            blockstore.put(cid, bytes).await.unwrap();
        }

        assert_eq!(
            merge(&handler, &ancestor_cid, &ancestor_bytes).await,
            MergeOutcome::Merged,
            "the ancestor was not discharged, so it merges when it arrives again"
        );
        assert!(document_is_stored(&db, &absent).await);
        assert_ancestor_superseded_by_root(&db, &root_cid, &ancestor_cid).await;
    })
    .unwrap()
}

/// Once merged, the ancestor is a superseded head: the root names it, so the
/// live head is the root alone, and the merge reclaimed the ancestor's keys.
async fn assert_ancestor_superseded_by_root(db: &Arc<DB>, root: &Cid, ancestor: &Cid) {
    let collection = db.get_collection("Ledger").unwrap().unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let live = db::block::heads::live_collection_heads(
        &txn.headstore().unwrap(),
        collection.resolved_root_id(),
    )
    .await
    .unwrap();
    let _ = txn.discard();
    assert_eq!(live.live, vec![*root]);
    let heads = collection_heads(db).await;
    assert!(
        !heads.iter().any(|key| key.contains(&ancestor.to_string())),
        "{heads:?}"
    );
}

fn batch_block(cid: &Cid, bytes: &[u8]) -> MergeBlock {
    MergeBlock {
        cid: *cid,
        block_data: bytes.to_vec().into(),
        doc_id: String::new(),
        collection_id: collection_id(),
        creator: "peer-did".to_string(),
        sender_peer: Some("peer".to_string()),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        verified_creator: None,
    }
}

async fn merge_batch(handler: &Handler, cid: &Cid, bytes: &[u8]) -> MergeOutcome {
    let results = handler
        .try_batch_merge(&[batch_block(cid, bytes)])
        .await
        .unwrap();
    match results.into_iter().next() {
        Some(Ok(outcome)) => outcome,
        other => panic!("{other:?}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.document.collection_link_recovery")]
fn an_applied_document_needs_no_field_to_install_a_later_collection_head() {
    workers::block_on(async {
        for batch in [false, true] {
            let (db, handler, store) = node().await;
            let (doc, blocks) = document("already applied");
            for (cid, bytes) in &blocks {
                store.put(cid, bytes).await.unwrap();
            }
            let (first, data) = collection_block(&[doc]);
            store.put(&first, &data).await.unwrap();
            assert_eq!(merge(&handler, &first, &data).await, MergeOutcome::Merged);
            assert!(document_is_stored(&db, &doc).await);
            store.delete(&blocks[0].0).await.unwrap();
            assert!(!store.has(&blocks[0].0).await.unwrap());

            let (next, data) = collection_block_over(&[doc], &[first]);
            store.put(&next, &data).await.unwrap();
            let fresh = DbMergeHandler::new(db.clone(), store.clone());
            let outcome = if batch {
                merge_batch(&fresh, &next, &data).await
            } else {
                merge(&fresh, &next, &data).await
            };
            // Only the collection head advances; the document was not applied twice.
            assert_eq!(
                outcome,
                MergeOutcome::terminal_skip(MergeOutcome::NO_LINKED_COMPOSITES_NEEDED_MERGING)
            );
            assert_ancestor_superseded_by_root(&db, &next, &first).await;
        }
    })
    .unwrap()
}

/// The batch walk keeps the available documents, but does not record the
/// ancestor as merged while one of its composites lacks a field block.
#[test]
#[mantra_macros::req_test("defra.document.collection_link_recovery")]
fn the_batch_walk_leaves_an_incomplete_ancestor_mergeable() {
    workers::block_on(async {
        let (db, handler, blockstore) = node().await;

        let (incomplete, incomplete_blocks) = document("historical");
        let (_, composite_bytes) = &incomplete_blocks[1];
        blockstore.put(&incomplete, composite_bytes).await.unwrap();
        let (held, held_blocks) = document("other historical document");
        for (cid, bytes) in &held_blocks {
            blockstore.put(cid, bytes).await.unwrap();
        }
        let (ancestor_cid, ancestor_bytes) = collection_block(&[incomplete, held]);
        blockstore
            .put(&ancestor_cid, &ancestor_bytes)
            .await
            .unwrap();

        let (present, blocks) = document("current");
        for (cid, bytes) in &blocks {
            blockstore.put(cid, bytes).await.unwrap();
        }
        let (root_cid, root_bytes) = collection_block_over(&[present], &[ancestor_cid]);
        blockstore.put(&root_cid, &root_bytes).await.unwrap();

        assert_eq!(
            merge_batch(&handler, &root_cid, &root_bytes).await,
            MergeOutcome::Merged
        );
        assert!(document_is_stored(&db, &held).await);
        assert!(!document_is_stored(&db, &incomplete).await);
        assert!(document_is_stored(&db, &present).await);

        assert_eq!(collection_heads(&db).await, vec![root_cid.to_string()]);

        let (field_cid, field_bytes) = &incomplete_blocks[0];
        blockstore.put(field_cid, field_bytes).await.unwrap();

        assert_eq!(
            merge_batch(&handler, &ancestor_cid, &ancestor_bytes).await,
            MergeOutcome::Merged,
            "the batch walk left the ancestor mergeable"
        );
        assert!(document_is_stored(&db, &incomplete).await);
        assert_ancestor_superseded_by_root(&db, &root_cid, &ancestor_cid).await;
    })
    .unwrap()
}

/// The walk loads a parent named in `heads` when it reaches it. A parent this
/// node does not hold, or one that is not a collection block, ends that branch
/// of the walk and never the root's merge, in either walk.
#[test]
fn a_parent_that_is_not_held_or_not_a_collection_block_is_skipped() {
    workers::block_on(async {
        for batch in [false, true] {
            let (db, handler, blockstore) = node().await;
            let (absent_parent, _) = collection_block(&[]);
            let (present, blocks) = document("current");
            for (cid, bytes) in &blocks {
                blockstore.put(cid, bytes).await.unwrap();
            }
            let (root_cid, root_bytes) =
                collection_block_over(&[present], &[absent_parent, present]);
            blockstore.put(&root_cid, &root_bytes).await.unwrap();

            let outcome = if batch {
                merge_batch(&handler, &root_cid, &root_bytes).await
            } else {
                merge(&handler, &root_cid, &root_bytes).await
            };

            assert_eq!(outcome, MergeOutcome::Merged, "batch walk: {batch}");
            let heads = collection_heads(&db).await;
            assert!(
                heads.iter().any(|key| key.contains(&root_cid.to_string())),
                "batch walk: {batch}: the root's head must install: {heads:?}"
            );
        }
    })
    .unwrap()
}

/// A dagless collection has no head set, so a peer's collection block that
/// names it, in the block or in the carrier, is refused on both merge paths.
#[test]
#[mantra_macros::req_test("defra.dagless.refused")]
fn a_collection_block_for_a_dagless_collection_is_refused() {
    workers::block_on(async {
        let (db, handler, blockstore) = node().await;
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Reading @dagless { value: Int }",
        )
        .await
        .unwrap();
        let reading = db.get_collection("Reading").unwrap().unwrap();
        let block_for = |version: &str| {
            let block = Block::new(
                CrdtDelta::Collection(CollectionDeltaPayload {
                    collection_version_id: version.to_string(),
                    priority: 1,
                }),
                vec![],
                vec![],
            );
            (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
        };
        let own = block_for(reading.version_id());
        let other = block_for(&crate::common::schema::parsed(LEDGER_SDL).version_id);
        let mut outcomes = Vec::new();
        for (cid, bytes) in [&own, &other] {
            blockstore.put(cid, bytes).await.unwrap();
            let metadata =
                BlockMetadata::normal("", reading.collection_id(), "peer-did", Some("peer"), false);
            outcomes.push(handler.handle_block(cid, bytes, metadata).await.unwrap());
        }
        // A batch holding a refused block fails whole, so its blocks are then
        // judged one by one, as above.
        let batch = handler
            .try_batch_merge(&[batch_block(&own.0, &own.1)])
            .await
            .unwrap_err();
        assert!(batch.to_string().contains("which a merge needs"), "{batch}");
        for outcome in outcomes {
            assert_eq!(
                outcome,
                MergeOutcome::rejected(
                    "collection Reading is @dagless: it keeps no commit history, which a merge needs"
                        .to_string()
                )
            );
        }
        let txn = db.new_txn(true).await.unwrap();
        let heads = db::block::heads::live_collection_heads(
            &txn.headstore().unwrap(),
            reading.resolved_root_id(),
        )
        .await
        .unwrap()
        .live;
        let _ = txn.discard();
        assert!(heads.is_empty(), "{heads:?}");
    })
    .unwrap()
}
