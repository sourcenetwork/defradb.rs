//! A stored view's output: its rows, written in one replacement and read a
//! page at a time.

use async_trait::async_trait;
use bytes::Bytes;
use datastore::NamespaceView;
use query::error::QueryError;
use query::fetcher::{ViewCacheItem, ViewCachePage, ViewCacheStream};
use storage::corekv::{IterOptions, Iterator};

use crate::generation::{self, Generation};
use storage::keys::datastore::ViewCacheKey;
use storage::keys::utils::decode_uvarint_ascending;

/// Builds the view `name` (`view`) whole in the caller's transaction: a new
/// `generation` holding `rows`, served from that transaction's commit, the
/// one it replaces removed. A build inside an explicit transaction, and the
/// build `AddView` runs, take this path; an autocommit refresh writes a page
/// per transaction instead.
pub async fn replace_cache_rows(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    name: &str,
    generation: Generation,
    rows: &[Vec<u8>],
) -> crate::Result<()> {
    let id = generation.id;
    generation::start_build(headstore, view, generation).await?;
    generation::write_page(headstore, datastore, view, name, id, 0, rows).await?;
    generation::complete_build(headstore, datastore, view, name, id).await
}

/// [`replace_cache_rows`] for a Single view: `groups` are written into the
/// new generation as a build page writes them, rows and view blocks both.
pub async fn replace_single_groups(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    name: &str,
    generation: Generation,
    groups: &[crate::single::SourceGroup],
) -> crate::Result<()> {
    let id = generation.id;
    generation::start_build(headstore, view, generation).await?;
    Box::pin(crate::single::write_single_page(
        headstore, datastore, view, name, id, 0, groups,
    ))
    .await?;
    generation::complete_build(headstore, datastore, view, name, id).await
}

/// Every row the view `collection_id` serves, in order.
pub async fn read_cache_items(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    collection_id: u32,
) -> crate::Result<Vec<Bytes>> {
    let Some(prefix) = serving_prefix(headstore, collection_id).await? else {
        return Ok(Vec::new());
    };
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

/// The key prefix of the generation the view serves, or `None` when it
/// serves none yet.
async fn serving_prefix(
    headstore: &NamespaceView,
    collection_id: u32,
) -> crate::Result<Option<Vec<u8>>> {
    let serving = generation::serving_generation(headstore, collection_id)
        .await
        .map_err(|error| {
            QueryError::execution(format!("failed to read view generation: {error}"))
        })?;
    Ok(serving.map(|generation| ViewCacheKey::generation_prefix(collection_id, generation)))
}

/// A bounded stream over a stored view's rows. The caller keeps the
/// transaction behind the datastore it was opened on alive while it reads.
pub struct CacheStream {
    iter: Option<Box<dyn Iterator>>,
    prefix: Vec<u8>,
}

impl CacheStream {
    /// Opens the stream over the rows the view `collection_id` serves.
    pub async fn open(
        headstore: &NamespaceView,
        datastore: &NamespaceView,
        collection_id: u32,
    ) -> crate::Result<Self> {
        let Some(prefix) = serving_prefix(headstore, collection_id).await? else {
            return Ok(Self {
                iter: None,
                prefix: Vec::new(),
            });
        };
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
