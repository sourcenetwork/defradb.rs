//! A sweep's merge that fails because a drop or a reindex is clearing its
//! index lost a race; one that fails on an index nothing is clearing found
//! damage. Each test leaves what a clear's first page leaves of a trained
//! build: its training record and a pending insert, with no codebook.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use storage::keys::systemstore::REINDEX_OWED_PREFIX;

use crate::collection::Collection;
use crate::database::DB;
use crate::index::vector::engine::diskann::codec::{
    encode_log_entry, encode_trained, Trained, TRAINED,
};
use crate::index::vector::index::{VectorIndex, LIVE_EPOCH};
use crate::index::vector::store::{KvNodeStore, NodeId, VectorNodeStore};

use super::FailedMerge;

/// A database with one DiskANN index, and its collection.
async fn database() -> (Arc<DB>, Collection) {
    let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type OvertakenProbe { embedding: [Float32!] @index(name: \"by_embedding\", \
         vector: {dimensions: 4, diskann: {R: 8, m: 2, residentCodes: true}}) }",
    )
    .await
    .unwrap();
    let collection = db.get_collection("OvertakenProbe").unwrap().unwrap();
    (db, collection)
}

/// Leaves the index of `collection` trained, with one insert pending and no
/// codebook.
async fn lose_the_codebooks(db: &DB, collection: &Collection) {
    let index_id = collection.get_indexes()[0].id;
    let txn = db.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        let mut store = KvNodeStore::new(
            &mut data,
            collection.resolved_root_id(),
            index_id,
            LIVE_EPOCH,
        );
        let trained = Trained {
            dimensions: 4,
            m: 2,
            training: Some(1),
        };
        store
            .put_aux(TRAINED, b"", &encode_trained(&trained))
            .await
            .unwrap();
        store
            .append_pending_log(&encode_log_entry(NodeId(5), &[0, 0]))
            .await
            .unwrap();
    }
    txn.commit().await.unwrap();
}

/// Records the reindex a schema change owes `collection`.
async fn owe(db: &DB, collection: &Collection) {
    let txn = db.new_txn(false).await.unwrap();
    crate::definition::migration::owe_reindex(
        &txn.systemstore().unwrap(),
        &db.collections,
        collection.collection_id(),
        None,
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
}

/// The sweep's merge of the index `collection` was read with: the reason it
/// counted a failure under.
async fn merge(db: &DB, collection: &Collection) -> Option<&'static str> {
    let desc = &collection.get_indexes()[0];
    let index = VectorIndex::try_new(collection.resolved_root_id(), desc.clone())
        .unwrap()
        .over_collection(collection)
        .with_code_caches(db.vector_codes());
    db.merge_diskann(
        collection.name(),
        collection,
        desc,
        &std::sync::Arc::new(index),
    )
    .await
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_merge_of_a_healthy_index_without_its_codebook_is_a_failure() {
    workers::block_on(async {
        let (db, collection) = database().await;
        lose_the_codebooks(&db, &collection).await;

        assert_eq!(merge(&db, &collection).await, Some("failed"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_merge_that_meets_an_owed_reindex_is_a_conflict() {
    workers::block_on(async {
        let (db, collection) = database().await;
        lose_the_codebooks(&db, &collection).await;
        owe(&db, &collection).await;

        assert_eq!(merge(&db, &collection).await, Some("conflict"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_reindex_that_finishes_before_a_merge_reports_is_still_seen_as_owed() {
    workers::block_on(async {
        let (db, collection) = database().await;
        owe(&db, &collection).await;
        let merging = db.new_txn(false).await.unwrap();
        assert_eq!(db.settle_owed_reindexes().await.unwrap().settled, 1);

        let failed = FailedMerge::on(
            merging,
            collection.collection_id(),
            collection.get_indexes()[0].id,
            crate::Error::Other("vector index: codebook 0 is missing".into()),
        )
        .await;

        assert!(failed.reindex_owed);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_merge_of_a_dropped_index_is_a_conflict() {
    workers::block_on(async {
        let (db, collection) = database().await;
        db.drop_index("OvertakenProbe", "by_embedding")
            .await
            .unwrap();
        lose_the_codebooks(&db, &collection).await;

        assert_eq!(merge(&db, &collection).await, Some("conflict"));
    })
    .unwrap()
}

/// Writes `record` where the reindex owed to `collection` is kept.
async fn write_owed(db: &DB, collection: &Collection, record: &[u8]) {
    let txn = db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .set(
            &[REINDEX_OWED_PREFIX, collection.collection_id().as_bytes()].concat(),
            record,
        )
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

/// The record of a reindex of index `index_id` alone.
fn owed_for(index_id: u32) -> Vec<u8> {
    format!(r#"{{"token":1,"migration_destination":null,"indexes":[{index_id}]}}"#).into_bytes()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_merge_that_meets_a_reindex_of_its_index_alone_is_a_conflict() {
    workers::block_on(async {
        let (db, collection) = database().await;
        lose_the_codebooks(&db, &collection).await;
        let index_id = collection.get_indexes()[0].id;
        write_owed(&db, &collection, &owed_for(index_id)).await;

        assert_eq!(merge(&db, &collection).await, Some("conflict"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_merge_that_meets_a_reindex_of_another_index_is_a_failure() {
    workers::block_on(async {
        let (db, collection) = database().await;
        lose_the_codebooks(&db, &collection).await;
        let another = collection.get_indexes()[0].id + 1;
        write_owed(&db, &collection, &owed_for(another)).await;

        assert_eq!(merge(&db, &collection).await, Some("failed"));
    })
    .unwrap()
}

/// The record of a reindex of index `index_id`, and of the unique index it
/// stopped at.
fn stopped_for(index_id: u32) -> Vec<u8> {
    let unique = index_id + 1;
    format!(
        r#"{{"token":1,"migration_destination":null,"indexes":[{index_id},{unique}],"failure":{{"index":{unique},"reason":"violates unique index"}}}}"#
    )
    .into_bytes()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_merge_that_meets_a_stopped_reindex_of_its_index_is_a_failure() {
    workers::block_on(async {
        let (db, collection) = database().await;
        lose_the_codebooks(&db, &collection).await;
        let index_id = collection.get_indexes()[0].id;
        write_owed(&db, &collection, &stopped_for(index_id)).await;

        assert_eq!(merge(&db, &collection).await, Some("failed"));
    })
    .unwrap()
}

/// Counts the warnings the sweep emits on the thread it is set on.
struct SweepWarnings(Arc<AtomicUsize>);

impl tracing::Subscriber for SweepWarnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::WARN && metadata.target().contains("rebuild_task")
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_merge_that_cannot_read_the_owed_reindex_is_a_failure_and_warns_why() {
    let warnings = Arc::new(AtomicUsize::new(0));
    let _recording = tracing::subscriber::set_default(SweepWarnings(warnings.clone()));
    workers::block_on(async {
        let (db, collection) = database().await;
        lose_the_codebooks(&db, &collection).await;
        write_owed(&db, &collection, b"not a record").await;

        assert_eq!(merge(&db, &collection).await, Some("failed"));
    })
    .unwrap();
    assert_eq!(warnings.load(Ordering::Acquire), 1);
}
