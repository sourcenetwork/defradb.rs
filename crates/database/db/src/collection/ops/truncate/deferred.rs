//! Retiring vector builds and reclaiming orphaned deferred state, one page at a time.

use std::sync::Arc;

use async_trait::async_trait;
use schema::IndexDescription;
use storage::corekv::IterOptions;

use super::*;
use crate::index::pages::{Page, PAGE_ITEMS};
use crate::index::vector::epoch_cleanup::{self, CleanupPage};

impl crate::database::DB {
    /// Cleans every retained definition's indexes without removing surviving documents' work.
    pub(super) async fn truncate_deferred_indexes(
        self: &Arc<Self>,
        collection: &Collection,
    ) -> Result<()> {
        let short_id = collection.resolved_root_id();
        let indexes = self.indexes_for_cleanup(collection).await?;
        'indexes: for index in indexes.iter().filter(|index| index.is_vector()) {
            let mut size = PAGE_ITEMS;
            loop {
                let start = self
                    .run_page(
                        VectorEpochStartPage {
                            short_id,
                            index_id: index.id,
                            collection: collection.clone(),
                        },
                        &mut size,
                    )
                    .await?;
                match start {
                    EpochStart::Published => {
                        break;
                    }
                    EpochStart::Surviving | EpochStart::Absent => continue 'indexes,
                    EpochStart::Cleanup => {
                        while !self
                            .run_page(
                                CleanupPage {
                                    collection: short_id,
                                    index: index.id,
                                },
                                &mut size,
                            )
                            .await?
                        {}
                    }
                }
            }
            while !self
                .run_page(
                    CleanupPage {
                        collection: short_id,
                        index: index.id,
                    },
                    &mut size,
                )
                .await?
            {}
        }
        for index in indexes {
            let (mut size, mut after) = (PAGE_ITEMS, None);
            loop {
                let page = DeferredPage {
                    short_id,
                    index_id: index.id,
                    after: after.take(),
                    collection: collection.clone(),
                };
                let (exhausted, last) = self.run_page(page, &mut size).await?;
                if exhausted {
                    break;
                }
                after = last;
            }
        }
        Ok(())
    }

    async fn indexes_for_cleanup(&self, collection: &Collection) -> Result<Vec<IndexDescription>> {
        let txn = self.new_txn(true).await?;
        let versions = {
            let systemstore = txn.systemstore()?;
            crate::definition::loader::get_collections_by_collection_id(
                &systemstore,
                collection.collection_id(),
            )
            .await?
        };
        txn.discard()?;
        let mut indexes: Vec<_> = versions
            .into_iter()
            .flat_map(|version| version.indexes)
            .collect();
        indexes.sort_by_key(|index| index.id);
        indexes.dedup_by_key(|index| index.id);
        Ok(indexes)
    }
}

struct DeferredPage {
    short_id: u32,
    index_id: u32,
    after: Option<Vec<u8>>,
    collection: Collection,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for DeferredPage {
    type Output = (bool, Option<Vec<u8>>);

    async fn run(&mut self, txn: &mut datastore::BasicTxn, size: usize) -> Result<Self::Output> {
        let (visited, last) = crate::index::deferred::remove_page(
            &txn.datastore(),
            self.short_id,
            self.index_id,
            self.after.as_deref(),
            size,
            Some(self.collection.collection_id()),
        )
        .await?;
        Ok((visited < size, last))
    }
}

enum EpochStart {
    Published,
    Cleanup,
    Surviving,
    Absent,
}

struct VectorEpochStartPage {
    short_id: u32,
    index_id: u32,
    collection: Collection,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for VectorEpochStartPage {
    type Output = EpochStart;

    async fn run(&mut self, txn: &mut datastore::BasicTxn, _size: usize) -> Result<Self::Output> {
        let mut data = txn.datastore();
        if data
            .get(&storage::keys::datastore::vector_epoch_cleanup_key(
                self.short_id,
                self.index_id,
            ))
            .await?
            .is_some()
        {
            return Ok(EpochStart::Cleanup);
        }
        let options = IterOptions::new()
            .with_prefix(self.collection.collection_key_prefix())
            .with_keys_only(true)
            .with_validation(true);
        let surviving = {
            let mut iter = data.iterator(options).await?;
            let surviving = iter.next().await?.is_some();
            iter.close().await?;
            surviving
        };
        if surviving {
            return Ok(EpochStart::Surviving);
        }
        use storage::keys::datastore::{vector_epoch_prefix, vector_pending_log};
        let epoch =
            crate::index::vector::index::read_live_epoch(&data, self.short_id, self.index_id)
                .await?;
        let log = vector_pending_log(self.short_id, self.index_id, epoch);
        let mut present = false;
        for prefix in [
            vector_epoch_prefix(self.short_id, self.index_id, epoch),
            log.entry_prefix().to_vec(),
        ] {
            let mut keys = data
                .iterator(
                    IterOptions::new()
                        .with_prefix(prefix)
                        .with_keys_only(true)
                        .with_validation(true),
                )
                .await?;
            present = keys.next().await?.is_some();
            keys.close().await?;
            if present {
                break;
            }
        }
        if !present {
            return Ok(EpochStart::Absent);
        }
        if epoch_cleanup::begin(&mut data, self.short_id, self.index_id).await? {
            Ok(EpochStart::Published)
        } else {
            Ok(EpochStart::Cleanup)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.collection.truncate.vector-epoch")]
    fn a_surviving_document_keeps_the_live_epoch() {
        workers::block_on(check_live_epoch()).unwrap();
    }
    async fn check_live_epoch() {
        let db = Arc::new(
            crate::DB::from_arc(Arc::new(storage::RegolithStore::in_memory().unwrap())).unwrap(),
        );
        db.add_collection(&RequestContext::ambient(), "type Item { vector: [Float32!] @index(vector: {dimensions: 4, hnsw: {metric: COSINE}}) }").await.unwrap();
        let collection = db.get_collection("Item").unwrap().unwrap();
        let short_id = collection.resolved_root_id();
        let index_id = collection
            .schema()
            .indexes
            .iter()
            .find(|i| i.is_vector())
            .unwrap()
            .id;
        use crate::index::vector::store::{KvNodeStore, VectorNodeStore};
        use query::{QueryExecutor, QueryRequest, QueryRunner};
        let runner = QueryRunner::new(
            crate::LensedAutoCommitFetcher::new(db.clone()),
            vec![collection.schema().clone()],
        )
        .with_mutator(Arc::new(crate::AutoCommitMutator::new(db.clone())));
        let mut size = PAGE_ITEMS;
        let empty = db
            .run_page(
                VectorEpochStartPage {
                    short_id,
                    index_id,
                    collection: collection.clone(),
                },
                &mut size,
            )
            .await
            .unwrap();
        assert!(matches!(empty, EpochStart::Absent));
        let response = runner
            .execute(QueryRequest::new(
                "mutation { add_Item(input: {vector: [1.0,0.0,0.0,0.0]}) { _docID } }",
            ))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        db.drain_deferred_indexes().await.unwrap();
        let mut size = PAGE_ITEMS;
        let result = db
            .run_page(
                VectorEpochStartPage {
                    short_id,
                    index_id,
                    collection,
                },
                &mut size,
            )
            .await
            .unwrap();
        assert!(matches!(result, EpochStart::Surviving));
        let txn = db.new_txn(true).await.unwrap();
        let mut data = txn.datastore().unwrap();
        assert!(data
            .get(&storage::keys::datastore::vector_live_epoch_key(
                short_id, index_id
            ))
            .await
            .unwrap()
            .is_none());
        let mut nodes = 0;
        KvNodeStore::new(&mut data, short_id, index_id, 0)
            .iterate_nodes(&mut |_| {
                nodes += 1;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(nodes, 1);
        drop(data);
        txn.discard().unwrap();
    }
}
