//! Native epoch identity and recovery, including physical storage assertions.

mod client;
mod errors;
mod identity;
mod recovery;
mod truncate;

use std::sync::Arc;

use db::index::vector::index::VectorIndex;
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
    vector: [Float32!] @index(name: "target_idx", vector: {dimensions: 4, hnsw: {metric: COSINE}})
}"#;
type Records = Vec<(Vec<u8>, Vec<u8>)>;

#[derive(Clone, Copy, Debug, Serialize)]
enum Check {
    Truncate,
    Reopen,
    Drop,
    Identity,
    Reindex,
    Errors,
}

impl Action for Check {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            match self {
                Self::Truncate => truncate::check().await,
                Self::Reopen => recovery::reopen().await,
                Self::Drop => recovery::drop_index().await,
                Self::Identity => identity::check().await,
                Self::Reindex => recovery::reindex_clear().await,
                Self::Errors => errors::check().await,
            }
        });
    }
}

fn run(check: Check) {
    testo::action::execute::<State, Check, Check>(State::default(), &[ActionInstance::Sync(check)]);
}

#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn truncate_retires_the_old_build_and_keeps_new_writes() {
    run(Check::Truncate);
}

#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn reopen_resumes_retired_epoch_cleanup() {
    run(Check::Reopen);
}

#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
#[mantra_macros::req_test("defra.index.vector.drop_pending_entries")]
fn drop_reclaims_retired_and_live_epochs() {
    run(Check::Drop);
}

#[test]
#[mantra_macros::req_test("defra.index.vector.epoch_identity")]
fn cache_reads_and_merge_plans_do_not_cross_epochs() {
    run(Check::Identity);
}

#[test]
#[mantra_macros::req_test("defra.index.vector.epoch_identity")]
fn reindex_clear_retains_epoch_and_counts_bounded_pages() {
    run(Check::Reindex);
}

#[test]
#[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
fn cleanup_keeps_storage_full_and_latched_errors_typed() {
    run(Check::Errors);
}

struct Fixture {
    db: Arc<DB>,
    index: VectorIndex,
    collection: u32,
    id: u32,
}

impl Fixture {
    async fn open(store: RegolithStore, sdl: Option<&str>) -> Self {
        let db = Arc::new(DB::open(store).await.unwrap());
        if let Some(sdl) = sdl {
            db.add_collection(&RequestContext::ambient(), sdl)
                .await
                .unwrap();
        }
        let collection = db.require_collection("Item").unwrap();
        let short = collection.resolved_root_id();
        let desc = collection
            .schema()
            .indexes
            .iter()
            .find(|index| index.name == "target_idx")
            .unwrap()
            .clone();
        let id = desc.id;
        Self {
            db,
            index: VectorIndex::try_new(short, desc).unwrap(),
            collection: short,
            id,
        }
    }

    async fn memory(sdl: &str) -> Self {
        Self::open(RegolithStore::in_memory().unwrap(), Some(sdl)).await
    }

    async fn save(&self, id: u64, vector: [f32; 4]) {
        let txn = self.db.new_txn(false).await.unwrap();
        self.index
            .save(&mut txn.datastore().unwrap(), id, &values(vector))
            .await
            .unwrap();
        txn.commit().await.unwrap();
    }

    async fn seed_old(&self) {
        self.save(1, [0.0, 1.0, 0.0, 0.0]).await;
        let txn = self.db.new_txn(false).await.unwrap();
        {
            let mut data = txn.datastore().unwrap();
            let mut store = KvNodeStore::new(&mut data, self.collection, self.id, 0);
            for id in 1..=300u64 {
                store
                    .put_aux(250, &id.to_be_bytes(), b"retired")
                    .await
                    .unwrap();
                store.append_pending_log(&[id as u8]).await.unwrap();
            }
        }
        txn.commit().await.unwrap();
        assert!(self.graph(0).await.len() > 256);
        assert_eq!(self.pending(0).await.len(), 300);
    }

    async fn switch(&self) {
        let txn = self.db.new_txn(false).await.unwrap();
        assert!(self
            .index
            .begin_epoch_cleanup(&mut txn.datastore().unwrap())
            .await
            .unwrap());
        txn.commit().await.unwrap();
    }

    async fn page(&self, size: usize) -> bool {
        let txn = self.db.new_txn(false).await.unwrap();
        let done = self
            .index
            .cleanup_page(&mut txn.datastore().unwrap(), size)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        done
    }

    async fn graph(&self, epoch: u32) -> Records {
        self.records(vector_epoch_prefix(self.collection, self.id, epoch))
            .await
    }

    async fn pending(&self, epoch: u32) -> Records {
        self.records(
            vector_pending_log(self.collection, self.id, epoch)
                .entry_prefix()
                .to_vec(),
        )
        .await
    }

    async fn records(&self, prefix: Vec<u8>) -> Records {
        let txn = self.db.new_txn(true).await.unwrap();
        let rows = records(&txn.datastore().unwrap(), prefix).await;
        txn.discard().unwrap();
        rows
    }

    async fn get(&self, key: &[u8]) -> Option<Vec<u8>> {
        let txn = self.db.new_txn(true).await.unwrap();
        let value = txn
            .datastore()
            .unwrap()
            .get(key)
            .await
            .unwrap()
            .map(|value| value.to_vec());
        txn.discard().unwrap();
        value
    }

    async fn nearest(&self, vector: [f32; 4]) -> u64 {
        let txn = self.db.new_txn(true).await.unwrap();
        let hits = self
            .index
            .search(&mut txn.datastore().unwrap(), &vector, 1, None)
            .await
            .unwrap();
        txn.discard().unwrap();
        hits[0].id.0
    }
}

fn values(vector: [f32; 4]) -> [NormalValue; 1] {
    [NormalValue::Float32Array(vector.to_vec())]
}

async fn records<T>(data: &T, prefix: Vec<u8>) -> Records
where
    T: Reader,
{
    let mut iter = data
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let mut rows = Vec::new();
    while let Some(row) = iter.next().await.unwrap() {
        rows.push((row.key, row.value.to_vec()));
    }
    iter.close().await.unwrap();
    rows
}
