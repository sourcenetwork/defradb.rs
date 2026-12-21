//! A stored view's output: its rows, written in one replacement and read a
//! page at a time.

use async_trait::async_trait;
use bytes::Bytes;
use datastore::NamespaceView;
use query::error::QueryError;
use query::fetcher::{ViewCacheItem, ViewCachePage, ViewCacheStream};
use storage::corekv::{IterOptions, Iterator, Key};
use storage::keys::datastore::ViewCacheKey;
use storage::keys::utils::decode_uvarint_ascending;

/// Replaces the cached rows of the view `collection_id` with `rows` in the
/// transaction behind `datastore`. The old key range is read with
/// validation, so a row another transaction adds after the scan makes this
/// one conflict at commit instead of surviving the replacement.
pub async fn replace_cache_rows(
    datastore: &NamespaceView,
    collection_id: u32,
    rows: &[Vec<u8>],
) -> datastore::Result<()> {
    let prefix = ViewCacheKey::collection_prefix(collection_id);
    let opts = IterOptions::new()
        .with_prefix(prefix)
        .with_keys_only(true)
        .with_validation(true);
    let mut iter = datastore.iterator(opts).await?;
    let mut old_keys = Vec::new();
    while let Some(pair) = iter.next().await? {
        old_keys.push(pair.key.to_vec());
    }
    iter.close().await?;
    for key in old_keys {
        datastore.delete(&key).await?;
    }
    for (index, row) in rows.iter().enumerate() {
        let key = ViewCacheKey::new(collection_id, index as u64);
        datastore.set(&key.bytes(), row).await?;
    }
    Ok(())
}

/// Every stored row of the view `collection_id`, in order.
pub async fn read_cache_items(
    datastore: &NamespaceView,
    collection_id: u32,
) -> query::error::Result<Vec<Bytes>> {
    let prefix = ViewCacheKey::collection_prefix(collection_id);
    let opts = IterOptions::new().with_prefix(prefix);
    let mut iter = datastore
        .iterator(opts)
        .await
        .map_err(|e| QueryError::execution(format!("failed to iterate view cache: {}", e)))?;

    let mut items = Vec::new();
    while let Some(pair) = iter
        .next()
        .await
        .map_err(|e| QueryError::execution(format!("view cache iteration error: {}", e)))?
    {
        items.push(pair.value);
    }

    iter.close().await.map_err(|e| {
        QueryError::execution(format!("failed to close view cache iterator: {}", e))
    })?;
    Ok(items)
}

/// A bounded stream over a stored view's rows. The caller keeps the
/// transaction behind the datastore it was opened on alive while it reads.
pub struct CacheStream {
    iter: Option<Box<dyn Iterator>>,
    prefix: Vec<u8>,
}

impl CacheStream {
    /// Opens the stream over the view `collection_id`'s rows.
    pub async fn open(datastore: &NamespaceView, collection_id: u32) -> query::error::Result<Self> {
        let prefix = ViewCacheKey::collection_prefix(collection_id);
        let opts = IterOptions::new().with_prefix(prefix.clone());
        let iter = datastore.iterator(opts).await.map_err(|error| {
            QueryError::execution(format!("failed to iterate view cache: {error}"))
        })?;
        Ok(Self {
            iter: Some(iter),
            prefix,
        })
    }

    /// Whether the stream has read its last row.
    pub fn is_closed(&self) -> bool {
        self.iter.is_none()
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ViewCacheStream for CacheStream {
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
            self.close().await?;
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
        match self.iter.take() {
            Some(mut iter) => iter.close().await.map_err(|error| {
                QueryError::execution(format!("failed to close view cache iterator: {error}"))
            }),
            None => Ok(()),
        }
    }
}
