//! Bounded streaming reads over materialized-view cache rows.

use async_trait::async_trait;
use query::error::QueryError;
use query::fetcher::{ViewCacheItem, ViewCachePage, ViewCacheStream};
use storage::corekv::{IterOptions, Iterator};
use storage::keys::datastore::ViewCacheKey;
use storage::keys::utils::decode_uvarint_ascending;

use crate::txn::{DbTxn, LentTxn};

pub(crate) struct DbViewCacheStream {
    iter: Option<Box<dyn Iterator>>,
    prefix: Vec<u8>,
    held_txn: Option<LentTxn>,
    owned_txn: Option<DbTxn>,
}

impl DbViewCacheStream {
    pub(crate) async fn open_lent(txn: LentTxn, collection_id: u32) -> query::error::Result<Self> {
        let datastore = txn
            .datastore()
            .map_err(|error| QueryError::execution(format!("failed to get datastore: {error}")))?;
        let (iter, prefix) = open_iterator(datastore, collection_id).await?;
        Ok(Self {
            iter: Some(iter),
            prefix,
            held_txn: Some(txn),
            owned_txn: None,
        })
    }

    pub(crate) async fn open_owned(txn: DbTxn, collection_id: u32) -> query::error::Result<Self> {
        let datastore = txn
            .datastore()
            .map_err(|error| QueryError::execution(format!("failed to get datastore: {error}")))?;
        let (iter, prefix) = match open_iterator(datastore, collection_id).await {
            Ok(opened) => opened,
            Err(error) => {
                let _ = txn.discard();
                return Err(error);
            }
        };
        Ok(Self {
            iter: Some(iter),
            prefix,
            held_txn: None,
            owned_txn: Some(txn),
        })
    }

    fn release_owned(&mut self) {
        if let Some(txn) = self.owned_txn.take() {
            if let Err(error) = txn.discard() {
                tracing::warn!(%error, "failed to discard view cache stream transaction");
            }
        }
    }

    async fn close_iterator(&mut self) -> query::error::Result<()> {
        let closed = match self.iter.take() {
            Some(mut iter) => iter.close().await.map_err(|error| {
                QueryError::execution(format!("failed to close view cache iterator: {error}"))
            }),
            None => Ok(()),
        };
        self.held_txn = None;
        self.release_owned();
        closed
    }
}

impl Drop for DbViewCacheStream {
    fn drop(&mut self) {
        self.iter = None;
        self.held_txn = None;
        self.release_owned();
    }
}

async fn open_iterator(
    datastore: datastore::NamespaceView,
    collection_id: u32,
) -> query::error::Result<(Box<dyn Iterator>, Vec<u8>)> {
    let prefix = ViewCacheKey::collection_prefix(collection_id);
    let opts = IterOptions::new().with_prefix(prefix.clone());
    let iter = datastore
        .iterator(opts)
        .await
        .map_err(|error| QueryError::execution(format!("failed to iterate view cache: {error}")))?;
    Ok((iter, prefix))
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ViewCacheStream for DbViewCacheStream {
    async fn next_page(
        &mut self,
        max_items: usize,
        max_bytes: usize,
    ) -> query::error::Result<ViewCachePage> {
        let Some(iter) = self.iter.as_mut() else {
            return Ok(ViewCachePage {
                items: Vec::new(),
                exhausted: true,
            });
        };
        let mut pairs = Vec::new();
        let more = iter
            .next_page(max_items, max_bytes, &mut pairs)
            .await
            .map_err(|error| {
                QueryError::execution(format!("view cache iteration error: {error}"))
            })?;
        if !more {
            self.close_iterator().await?;
        }

        let items = pairs
            .into_iter()
            .map(|pair| {
                let suffix = pair
                    .key
                    .strip_prefix(self.prefix.as_slice())
                    .ok_or_else(|| {
                        QueryError::execution("view cache key is outside its collection prefix")
                    })?;
                let (_, position) = decode_uvarint_ascending(suffix).map_err(|error| {
                    QueryError::execution(format!("invalid view cache row position: {error}"))
                })?;
                Ok(ViewCacheItem {
                    position,
                    bytes: pair.value,
                })
            })
            .collect::<query::error::Result<Vec<_>>>()?;
        Ok(ViewCachePage {
            items,
            exhausted: !more,
        })
    }

    async fn close(&mut self) -> query::error::Result<()> {
        self.close_iterator().await
    }
}
