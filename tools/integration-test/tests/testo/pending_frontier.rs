use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use defra_core::Block;
use defra_node::Node;
use integration_test::test_case::State;
use p2p::message::PushLogBroadcast;
use p2p::sync::{PeerStateTracker, SyncConfig, SyncEvent, SyncManager};
use serde::Serialize;
use storage::RegolithStore;
use testo::prelude::*;

#[derive(Clone, Debug, Serialize)]
struct PendingWindows {
    root_slots: usize,
}

impl Action for PendingWindows {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(check_pending_windows(self.root_slots));
    }
}

// Ordinary embedded writes supply every block; this test controls delivery
// order without a transport, a fetch clock, or a fault-injecting store.
#[test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
fn ordinary_document_heads_refill_their_own_pending_windows() {
    testo::action::execute::<State, PendingWindows, PendingWindows>(
        State::default(),
        &[
            ActionInstance::Sync(PendingWindows { root_slots: 1 }),
            ActionInstance::Sync(PendingWindows { root_slots: 2 }),
        ],
    );
}

async fn check_pending_windows(root_slots: usize) {
    let source = Node::builder().build().await.unwrap();
    source
        .add_collection("type Note { title: String body: String label: String }")
        .await
        .unwrap();
    let source_blocks = DefraBlockstore::new(source.database().store().clone(), false)
        .placed_on(source.database().pool());
    let receiver_blocks = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let (receiver, mut events) = SyncManager::new(
        receiver_blocks.clone(),
        Arc::new(PeerStateTracker::new()),
        SyncConfig {
            max_pending_dags: root_slots,
            max_pending_frontier_per_root: 1,
            ..Default::default()
        },
    );

    let mut pending = Vec::new();
    for name in ["first", "second"].into_iter().take(root_slots) {
        let created = source
                .execute(&format!(
                    r#"mutation {{
                        add_Note(input: {{title: "{name}", body: "{name} body", label: "{name} label"}}) {{
                            _docID
                            _version {{ cid }}
                        }}
                    }}"#
                ))
                .await;
        assert!(created.errors.is_empty(), "{:?}", created.errors);
        let data = created.data.unwrap();
        let note = &data["add_Note"][0];
        let doc_id = note["_docID"].as_str().unwrap();
        let root: Cid = note["_version"][0]["cid"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let bytes = source_blocks.get(&root).await.unwrap().unwrap();
        let block = Block::from_dag_cbor(&bytes).unwrap();
        let collection = block.delta.collection_version_id().unwrap().to_owned();
        let mut leaves = block.all_links();
        leaves.sort();
        assert_eq!(leaves.len(), 3, "a genesis root has one link per field");

        let hint = PushLogBroadcast::new(
            doc_id.to_owned(),
            root.to_bytes().into(),
            collection.clone(),
            String::new(),
            bytes,
        );
        receiver
            .process_pushlog(&hint, None, false, None)
            .await
            .unwrap();
        pending.push((root, doc_id.to_owned(), collection, leaves));
    }

    assert_eq!(
        receiver.pending_dag_count(),
        root_slots,
        "all pending slots are occupied"
    );
    for (root, _, _, leaves) in &pending {
        assert_eq!(receiver.pending_dag_missing(root), vec![leaves[0]]);
    }
    assert!(events.try_recv().is_err(), "no document is ready");

    for (index, (root, doc_id, collection, leaves)) in pending.iter().enumerate() {
        // After a refill, a leaf not in the window is still part of the
        // document. Deliver it before the last resident leaf.
        for (leaf, expected) in [
            (leaves[0], Some(leaves[1])),
            (leaves[2], Some(leaves[1])),
            (leaves[1], None),
        ] {
            let bytes = source_blocks.get(&leaf).await.unwrap().unwrap();
            let block = PushLogBroadcast::new(
                doc_id.clone(),
                leaf.to_bytes().into(),
                collection.clone(),
                String::new(),
                bytes,
            );
            receiver
                .process_pushlog(&block, None, false, None)
                .await
                .unwrap();
            assert!(receiver_blocks.has(&leaf).await.unwrap());
            if let Some(next) = expected {
                assert_eq!(receiver.pending_dag_missing(root), vec![next]);
                assert!(events.try_recv().is_err(), "still missing a field block");
            } else {
                match events.try_recv().expect("complete DAG reaches merge") {
                    SyncEvent::DagReady {
                        root_cid,
                        doc_id: ready,
                        ..
                    } => {
                        assert_eq!(root_cid, *root);
                        assert_eq!(&ready, doc_id);
                    }
                    other => panic!("expected DagReady, got {other:?}"),
                }
                assert!(receiver.pending_dag_missing(root).is_empty());
                assert!(
                    events.try_recv().is_err(),
                    "one ready event for this delivery"
                );
            }
            if let Some((other, _, _, leaves)) = pending.get(index + 1) {
                assert_eq!(receiver.pending_dag_missing(other), vec![leaves[0]]);
            }
        }
    }
    source.shutdown().await.unwrap();
}
