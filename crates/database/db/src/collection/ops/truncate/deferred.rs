//! Truncating what a deferred index keeps besides its entries: its position
//! records and its pending log.

use std::sync::Arc;

use async_trait::async_trait;

use super::*;
use crate::index::pages::{Page, PAGE_ITEMS};

impl<S> crate::database::DB<S>
where
    S: Store,
{
    /// Removes the position records and the pending log of every index
    /// `collection` ever declared, one page per transaction.
    pub(super) async fn truncate_deferred_indexes(
        self: &Arc<Self>,
        collection: &Collection,
    ) -> Result<()>
    where
        S: 'static,
    {
        let short_id = collection.resolved_root_id();
        // The truncated collection's cached definition holds only the indexes
        // it takes writes for: a retained version can declare an index the
        // active one dropped, or a build that failed, and either can still
        // have records. The versions are read after the purge chunks, so an
        // index the read does not see was defined after them.
        let txn = self.new_txn(true).await?;
        let index_ids = {
            let systemstore = txn.systemstore()?;
            let versions = crate::definition::loader::get_collections_by_collection_id(
                &systemstore,
                collection.collection_id(),
            )
            .await?;
            let mut ids: Vec<u32> = versions
                .iter()
                .flat_map(|version| version.indexes.iter())
                .map(|index| index.id)
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        txn.discard()?;
        for index_id in index_ids {
            let (mut size, mut after) = (PAGE_ITEMS, None);
            loop {
                let page = DeferredPage {
                    short_id,
                    index_id,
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
}

/// One page of position records after `after`, and the log once none is left.
struct DeferredPage {
    short_id: u32,
    index_id: u32,
    after: Option<Vec<u8>>,
    /// The collection the documents belong to: each page asks, in its own
    /// transaction, whether a document still exists.
    collection: Collection,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for DeferredPage {
    type Output = (bool, Option<Vec<u8>>);

    async fn run(
        &mut self,
        txn: &mut datastore::BasicTxn,
        size: usize,
    ) -> Result<(bool, Option<Vec<u8>>)> {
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
