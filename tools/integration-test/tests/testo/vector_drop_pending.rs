use std::sync::Arc;

use db::index::vector::engine::diskann::codec::encode_log_entry;
use db::index::vector::index::{VectorIndex, LIVE_EPOCH};
use db::index::vector::pending::Backlogs;
use db::index::vector::store::{KvNodeStore, NodeId, VectorNodeStore};
use db::DB;
use defra_core::RequestContext;
use document::NormalValue;
use integration_test::test_case::State;
use serde::Serialize;
use storage::corekv::{IterOptions, Reader};
use storage::index::CollectionIndex;
use storage::keys::datastore::{vector_epoch_prefix, vector_pending_log};
use storage::RegolithStore;
use testo::prelude::*;

const SDL: &str = r#"type Item {
    target: [Float32!] @index(name: "target_idx", vector: {dimensions: 4, diskann: {metric: COSINE, m: 2}, maintenance: DEFERRED})
    neighbor: [Float32!] @index(name: "neighbor_idx", vector: {dimensions: 4, diskann: {metric: COSINE, m: 2}, maintenance: DEFERRED})
}"#;

#[derive(Clone, Debug, Serialize)]
struct DropWithPendingEntries;

impl Action for DropWithPendingEntries {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(drop_with_pending_entries());
    }
}

async fn drop_with_pending_entries() {
    let database = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let context = RequestContext::ambient();
    database.add_collection(&context, SDL).await.unwrap();
    let collection = database.get_collection("Item").unwrap().unwrap();
    let coll_id = collection.schema().resolved_root_id();
    let indexes = &collection.schema().indexes;
    let target = indexes
        .iter()
        .find(|index| index.name == "target_idx")
        .unwrap();
    let neighbor = indexes
        .iter()
        .find(|index| index.name == "neighbor_idx")
        .unwrap();

    let txn = database.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        // Write deferred entries without scheduling a drain. Seed the other
        // pending namespace through its append API, without training DiskANN.
        let backlogs = Backlogs::default();
        for desc in [target, neighbor] {
            let mut index = VectorIndex::try_new(coll_id, desc.clone()).unwrap();
            index.defer_through(&backlogs);
            let values = [NormalValue::Float32Array(vec![1.0, 0.0, 0.0, 0.0])];
            index.save(&mut data, 1, &values).await.unwrap();
            let mut store = KvNodeStore::new(&mut data, coll_id, desc.id, LIVE_EPOCH);
            for id in [2, 3] {
                store
                    .append_pending_log(&encode_log_entry(NodeId(id), &[0, 1]))
                    .await
                    .unwrap();
            }
        }
    }
    txn.commit().await.unwrap();

    let txn = database.new_txn(true).await.unwrap();
    let (target_before, neighbor_before) = {
        let data = txn.datastore().unwrap();
        (
            snapshot(&data, coll_id, target.id).await,
            snapshot(&data, coll_id, neighbor.id).await,
        )
    };
    txn.discard().unwrap();
    for before in [&target_before, &neighbor_before] {
        assert!(!before.epoch.is_empty(), "fixture has no deferred writes");
        assert!(
            !before.pending.is_empty(),
            "fixture has no pending log entries"
        );
    }

    database.drop_index("Item", &target.name).await.unwrap();

    let listings = database
        .list_indexes_as(&context, Some("Item"))
        .await
        .unwrap();
    let remaining = &listings[0].indexes;
    assert_eq!(remaining.len(), 1);
    assert_eq!(&remaining[0].0, neighbor);

    let txn = database.new_txn(true).await.unwrap();
    {
        let data = txn.datastore().unwrap();
        let target_after = snapshot(&data, coll_id, target.id).await;
        assert!(target_after.epoch.is_empty(), "drop left vector build keys");
        assert!(
            target_after.pending.is_empty(),
            "drop left pending log entries"
        );
        assert_eq!(
            target_after.head, target_before.head,
            "drop moved the append head"
        );
        assert_eq!(snapshot(&data, coll_id, neighbor.id).await, neighbor_before);
    }
    txn.discard().unwrap();
}

type Records = Vec<(Vec<u8>, Vec<u8>)>;

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    epoch: Records,
    pending: Records,
    head: Vec<u8>,
}

async fn snapshot(data: &impl Reader, coll_id: u32, index_id: u32) -> Snapshot {
    let log = vector_pending_log(coll_id, index_id, LIVE_EPOCH);
    Snapshot {
        epoch: records(data, vector_epoch_prefix(coll_id, index_id, LIVE_EPOCH)).await,
        pending: records(data, log.entry_prefix().to_vec()).await,
        head: data
            .get(log.head_key())
            .await
            .unwrap()
            .expect("pending log head")
            .to_vec(),
    }
}

async fn records(data: &impl Reader, prefix: Vec<u8>) -> Records {
    let mut iter = data
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let mut records = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        records.push((pair.key.to_vec(), pair.value.to_vec()));
    }
    iter.close().await.unwrap();
    records
}

#[test]
#[mantra_macros::req_test("defra.index.vector.drop_pending_entries")]
fn dropping_a_vector_index_reclaims_its_pending_entries() {
    testo::action::execute::<State, DropWithPendingEntries, DropWithPendingEntries>(
        State::default(),
        &[ActionInstance::Sync(DropWithPendingEntries)],
    );
}
