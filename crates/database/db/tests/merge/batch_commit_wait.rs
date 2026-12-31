//! #4804: a batch commit with announcements pending waits for room before it
//! commits. A caller outside the crate cannot queue on the mutator it commits,
//! so this is tested from inside.

// Only the constructor is used here.
#[allow(dead_code)]
#[path = "connected_peer.rs"]
mod connected_peer;

use std::sync::Arc;
use std::time::Duration;

use blockstore::DefraBlockstore;
use defra_core::RequestContext;
use document::{Document, NormalValue};
use futures::future::{select, Either};
use p2p::sync::{SyncConfig, SyncCoordinator};
use query::mutator::{DocMutator, MutationBatchController};
use storage::RegolithStore;

use super::BroadcastBatchMutator;
use crate::database::DB;
use crate::merge::broadcast_mutator::BroadcastSeOptions;
use crate::write::autocommit::{AutoCommitMutator, BatchMutator};

const PATIENCE: Duration = Duration::from_millis(200);

#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_batch_commit_with_announcements_pending_waits_for_room() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.set_network(edge.clone());
        db.add_collection(&RequestContext::ambient(), "type User { name: String }")
            .await
            .unwrap();
        let (sync, _events) = SyncCoordinator::new(
            connected_peer::ConnectedPeerTransport::new("local", "connected-not-subscribed")
                .listing_replicators(Vec::new()),
            Arc::new(DefraBlockstore::new(store, true)),
            p2p::network::Network::on(edge.clone()),
            SyncConfig {
                broadcast_wait_deadline: Duration::from_secs(30),
                broadcast_pending_bytes: 1,
                ..SyncConfig::default()
            },
        )
        .await
        .unwrap();
        let sync = Arc::new(sync);
        let txn = Arc::new(db.new_txn(false).await.unwrap());
        let inner = Arc::new(BatchMutator::new(db.clone(), txn).await);
        let batch = BroadcastBatchMutator::new(
            inner.clone(),
            inner,
            sync.clone(),
            db.clone(),
            BroadcastSeOptions::default(),
        );
        let users = db.get_collection("User").unwrap().unwrap();
        let mut doc = Document::new(users.schema_arc());
        doc.set("name", NormalValue::String("Ada".into())).unwrap();
        let ada = batch.create("User", doc).await.unwrap().doc_id;
        let committed = AutoCommitMutator::new(db.clone());

        let (hold, held) = regolith::sync::unbounded::<()>();
        sync.spawn_non_authoritative_broadcast_task("filler", 1, async move {
            let _ = held.recv_async().await;
        })
        .unwrap();
        {
            let patience = std::pin::pin!(workers::delay(PATIENCE).unwrap());
            assert!(
                matches!(
                    select(std::pin::pin!(batch.commit()), patience).await,
                    Either::Right(_)
                ),
                "a full budget holds the commit back"
            );
        }
        assert!(!committed.exists("User", &ada).await.unwrap());

        drop(hold);
        batch.commit().await.unwrap();
        assert!(committed.exists("User", &ada).await.unwrap());
    })
    .unwrap();
}
