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
        for index in indexes.iter().filter(|index| index.is_vector()) {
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
                    EpochStart::Surviving => break,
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
        let options = IterOptions::new()
            .with_prefix(self.collection.collection_key_prefix())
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
        if epoch_cleanup::begin(&mut data, self.short_id, self.index_id).await? {
            Ok(EpochStart::Published)
        } else {
            Ok(EpochStart::Cleanup)
        }
    }
}
