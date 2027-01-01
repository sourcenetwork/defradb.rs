//! The sweep's merge gives back the codes it made old once it has committed,
//! and only then.

use std::sync::Arc;

use defra_core::vector::Metric;

use super::commit_merge;
use crate::collection::Collection;
use crate::database::DB;
use crate::index::vector::engine::ann::VectorIndexEngine;
use crate::index::vector::engine::diskann::{CodeCache, DiskAnn, Version};
use crate::index::vector::index::{VectorIndex, LIVE_EPOCH};
use crate::index::vector::store::{KvNodeStore, NodeId};

fn vector(id: u64) -> [f32; 4] {
    [1.0, (id % 7) as f32, (id % 11) as f32, (id % 13) as f32]
}

/// A database with one trained DiskANN index that has inserts pending and has
/// never been searched, and the index as the sweep opens it.
async fn backlog() -> (Arc<DB>, Collection, VectorIndex) {
    let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type ReleaseProbe { embedding: [Float32!] @index(name: \"by_embedding\", \
         vector: {dimensions: 4, diskann: {R: 8, m: 2, residentCodes: true}}) }",
    )
    .await
    .unwrap();
    let collection = db.get_collection("ReleaseProbe").unwrap().unwrap();
    let desc = collection.get_indexes()[0].clone();
    let index = VectorIndex::try_new(collection.resolved_root_id(), desc.clone())
        .unwrap()
        .with_code_caches(db.vector_codes());

    let txn = db.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        let store = KvNodeStore::new(
            &mut data,
            collection.resolved_root_id(),
            desc.id,
            LIVE_EPOCH,
        );
        let mut graph = DiskAnn::try_new(store, Metric::Cosine, index.diskann_params(), 7).unwrap();
        for id in 1..=300 {
            graph.insert(NodeId(id), &vector(id)).await.unwrap();
        }
        graph.build().await.unwrap();
        for id in 301..=340 {
            graph.insert(NodeId(id), &vector(id)).await.unwrap();
        }
    }
    txn.commit().await.unwrap();
    (db, collection, index)
}

/// The index's shared cache.
fn cache(db: &DB, collection: &Collection) -> Arc<CodeCache> {
    db.vector_codes().get(
        collection.resolved_root_id(),
        collection.get_indexes()[0].id,
    )
}

/// The version of the index's committed graph.
async fn committed(db: &DB, collection: &Collection, index: &VectorIndex) -> Version {
    let txn = db.new_txn(true).await.unwrap();
    let state = {
        let mut data = txn.datastore().unwrap();
        let store = KvNodeStore::new(
            &mut data,
            collection.resolved_root_id(),
            collection.get_indexes()[0].id,
            LIVE_EPOCH,
        );
        DiskAnn::try_new(store, Metric::Cosine, index.diskann_params(), 7)
            .unwrap()
            .state()
            .await
            .unwrap()
    };
    txn.discard().unwrap();
    state.unwrap().version()
}

/// The sweep's plan loads the codes of the graph it reads, and once its merge
/// commits, they leave the node's memory. The cache still names them.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_sweep_releases_the_codes_its_merge_made_old() {
    workers::block_on(async {
        let (db, collection, index) = backlog().await;
        let before = committed(&db, &collection, &index).await;

        db.rebuild_due_vector_indexes().await.unwrap();

        let after = committed(&db, &collection, &index).await;
        assert!(after.generation > before.generation, "the sweep merged");
        assert!(
            cache(&db, &collection).is_current(before),
            "the plan loaded"
        );
        assert_eq!(db.vector_memory_budget().used(), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_that_conflicts_releases_nothing() {
    workers::block_on(async {
        let (db, collection, index) = backlog().await;
        let snapshot = db.new_txn(true).await.unwrap();
        let plan = {
            let mut view = snapshot.datastore().unwrap();
            index.merge_plan(&mut view).await.unwrap().unwrap()
        };
        snapshot.discard().unwrap();
        let cache = cache(&db, &collection);
        let loaded = cache.resident_bytes();
        assert!(loaded > 0, "the plan loaded the codes");

        let winner = db.new_txn(false).await.unwrap();
        let loser = db.new_txn(false).await.unwrap();
        {
            let mut view = winner.datastore().unwrap();
            index.merge(&mut view, plan.clone()).await.unwrap();
        }
        let merged = {
            let mut view = loser.datastore().unwrap();
            index.merge(&mut view, plan).await.unwrap()
        };
        winner.commit().await.unwrap();

        let error = commit_merge(loser, &index, merged)
            .await
            .expect_err("the other merge committed first");
        assert!(error.is_txn_conflict(), "{error}");
        assert_eq!(cache.resident_bytes(), loaded);
    })
    .unwrap()
}
