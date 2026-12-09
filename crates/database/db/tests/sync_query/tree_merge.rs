//! Merged commits update the tree, so two nodes with the same documents at
//! the same heads have the same root.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{Block, CounterDeltaPayload, CrdtDelta};
use defra_core::merge::{BlockMetadata, MergeHandler};
use document::{Document, NormalValue};
use query::mutator::DocMutator;

use super::{filter, leaf, Node, Written};

impl Node {
    /// Merges `written`, a commit `from` made, as a peer's block, after
    /// copying every block it reaches, as a fetch would.
    async fn merge_from(&self, from: &Node, written: &Written) {
        let source = DefraBlockstore::new(Arc::clone(&from.store), false);
        let blocks = Arc::new(DefraBlockstore::new(Arc::clone(&self.store), false));
        let mut pending = vec![written.cid];
        while let Some(cid) = pending.pop() {
            if blocks.get(&cid).await.unwrap().is_some() {
                continue;
            }
            let data = source.get(&cid).await.unwrap().unwrap();
            let block = Block::from_dag_cbor(&data).unwrap();
            pending.extend(block.links.iter().flatten().map(|link| link.link));
            pending.extend(block.heads.iter().flatten().copied());
            if cid != written.cid {
                blocks.put(&cid, &data).await.unwrap();
            }
        }
        let collection_id = self.version().collection_id;
        DbMergeHandler::new(Arc::clone(&self.db), blocks)
            .handle_block(
                &written.cid,
                &written.block,
                BlockMetadata::normal(
                    &written.doc_id.to_string(),
                    &collection_id,
                    "did:key:z6MkSyncQueryMergeTest",
                    None,
                    false,
                ),
            )
            .await
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.merge")]
#[mantra_macros::req_test("defra.sync_query.tree.entry")]
fn a_merge_that_changes_only_the_heads_updates_the_entry() {
    workers::block_on(async {
        let (a, b) = (Node::open().await, Node::open().await);
        let on_a = a.add(r#"{"age": {"_gt": 1}}"#).await;
        let on_b = b.add(r#"{"age": {"_gt": 1}}"#).await;
        let ann = a.create("ann", 30).await;
        b.merge_from(&a, &ann).await;
        a.drain().await;
        b.drain().await;
        assert_eq!(a.status(&on_a.id).await.root, b.status(&on_b.id).await.root);

        // Concurrent writes of one field: whichever loses on a node changes
        // no field there when it merges, only the heads.
        let from_a = a
            .update(&ann.doc_id, "name", NormalValue::String("bob".into()))
            .await;
        let from_b = b
            .update(&ann.doc_id, "name", NormalValue::String("cat".into()))
            .await;
        a.drain().await;
        b.drain().await;
        assert_ne!(a.status(&on_a.id).await.root, b.status(&on_b.id).await.root);

        b.merge_from(&a, &from_a).await;
        a.merge_from(&b, &from_b).await;
        a.drain().await;
        b.drain().await;
        let entry = vec![(ann.doc_id.to_bytes(), leaf(&[from_a.cid, from_b.cid]))];
        assert_eq!(a.entries(&on_a.id).await, entry);
        assert_eq!(b.entries(&on_b.id).await, entry);
        assert_eq!(
            a.status(&on_a.id).await.root,
            b.status(&on_b.id).await.root,
            "the same documents at the same heads give the same root"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.merge")]
fn a_merged_counter_operation_moves_the_document_into_the_tree() {
    workers::block_on(async {
        let node = Node::open().await;
        node.db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Counters { score: Int @crdt(type: "pncounter") }"#,
            )
            .await
            .unwrap();
        let counters = node.db.get_collection("Counters").unwrap().unwrap();
        let counters = counters.schema().clone();
        let doc = Document::from_json_str(r#"{"score": 10}"#, counters.clone()).unwrap();
        let created = node.mutator().create("Counters", doc).await.unwrap().doc_id;
        let doc_id = created.to_string();
        let query = node
            .db
            .add_sync_query("Counters", filter(r#"{"score": {"_gt": 12}}"#))
            .await
            .unwrap();
        node.drain().await;
        assert!(node.members(&query.id).await.is_empty());

        // A peer's +5, merged as a standalone field block: it moves the
        // document's value and leaves its composite heads where they were.
        let mut data = Vec::new();
        ciborium::into_writer(&5i64, &mut data).unwrap();
        let payload = CounterDeltaPayload {
            field_name: "score".to_string(),
            collection_version_id: counters.version_id.clone(),
            priority: 2,
            data,
            nonce: 7,
        };
        let block = Block {
            delta: CrdtDelta::Counter(payload.clone()),
            heads: None,
            links: None,
            encryption: None,
            signature: None,
            no_owner: false,
        };
        let cid = block.generate_cid().unwrap();
        let blocks = Arc::new(DefraBlockstore::new(Arc::clone(&node.store), false));
        blocks
            .put(&cid, &block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let txn = node.db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        db::docid::map::set_block_doc_id_mapping(&systemstore, &cid.to_string(), &doc_id)
            .await
            .unwrap();
        let doc_short_id = db::docid::map::get_doc_ref(&systemstore, &doc_id)
            .await
            .unwrap()
            .unwrap()
            .doc_short_id;
        let merged = DbMergeHandler::new(Arc::clone(&node.db), blocks)
            .merge_field_in_txn(
                &mut txn.datastore().unwrap(),
                &txn.headstore().unwrap(),
                &cid,
                &CrdtDelta::Counter(payload),
                Some(&counters.collection_id),
                &doc_id,
                doc_short_id,
            )
            .await
            .unwrap();
        assert!(merged.applied());
        drop(systemstore);
        txn.force_commit().await.unwrap();
        node.drain().await;
        assert_eq!(node.members(&query.id).await, vec![created]);
    })
    .unwrap();
}
