//! A stored view's output: its rows, written in one replacement and read a
//! page at a time.

use async_trait::async_trait;
use bytes::Bytes;
use datastore::NamespaceView;
use query::error::QueryError;
use query::fetcher::{ViewCacheItem, ViewCachePage, ViewCacheStream};
use storage::corekv::{IterOptions, Iterator};

use crate::generation::{self, Generation};
use crate::position_read::PositionPages;
use crate::single::entry_count;
use storage::keys::datastore::ViewCacheKey;
use storage::keys::utils::decode_uvarint_ascending;

/// Builds the view `name` (`view`) whole in the caller's transaction: a new
/// `generation` holding `rows`, served from that transaction's commit, the
/// one it replaces removed, with a view-level tree kept when `storage` is
/// `Materialized`. A build inside an explicit transaction, and the
/// build `AddView` runs, take this path; an autocommit refresh writes a page
/// per transaction instead.
pub async fn replace_cache_rows(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    name: &str,
    generation: Generation,
    storage: schema::ViewStorage,
    rows: &[Vec<u8>],
) -> crate::Result<()> {
    let id = generation.id;
    generation::start_build(headstore, datastore, view, generation).await?;
    crate::tree::start(headstore, view, id, storage).await?;
    generation::write_page(headstore, datastore, view, name, id, 0, rows).await?;
    generation::complete_build(headstore, datastore, view, name, id).await
}

/// [`replace_cache_rows`] for a Single view: `groups` are written into the
/// new generation as a build page writes them, view blocks, position keys
/// and, under `Materialized`, the view-level tree.
pub async fn replace_single_groups(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    name: &str,
    generation: Generation,
    storage: schema::ViewStorage,
    groups: &[crate::single::SourceGroup],
) -> crate::Result<()> {
    let id = generation.id;
    generation::start_build(headstore, datastore, view, generation).await?;
    crate::tree::start(headstore, view, id, storage).await?;
    Box::pin(crate::single::write_single_page(
        headstore, datastore, view, name, id, groups,
    ))
    .await?;
    generation::complete_build(headstore, datastore, view, name, id).await
}

/// Every row the view `collection_id` serves, in order, read through
/// [`CacheStream`] a page at a time.
pub async fn read_cache_items(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    collection_id: u32,
) -> crate::Result<Vec<Bytes>> {
    let mut stream = CacheStream::open(headstore, datastore, collection_id).await?;
    let mut items = Vec::new();
    loop {
        let page = stream
            .next_page(
                query::fetcher::VIEW_CACHE_PAGE_MAX_ITEMS,
                query::fetcher::VIEW_CACHE_PAGE_MAX_BYTES,
            )
            .await?;
        items.extend(page.items.into_iter().map(|item| item.bytes));
        if page.exhausted {
            return Ok(items);
        }
    }
}

/// A bounded stream over what a stored view serves: the position keys of
/// its serving generation when it has any, as a Single view's has, and the
/// generation's cache rows otherwise. The caller keeps the transaction
/// behind the stores it was opened on alive while it reads.
pub struct CacheStream {
    source: Option<Source>,
}

enum Source {
    Rows {
        iter: Box<dyn Iterator>,
        prefix: Vec<u8>,
    },
    Positions(PositionPages),
}

impl CacheStream {
    /// Opens the stream over what the view `collection_id` serves.
    pub async fn open(
        headstore: &NamespaceView,
        datastore: &NamespaceView,
        collection_id: u32,
    ) -> crate::Result<Self> {
        let serving = generation::serving_generation(headstore, collection_id)
            .await
            .map_err(|error| {
                QueryError::execution(format!("failed to read view generation: {error}"))
            })?;
        let Some(serving) = serving else {
            return Ok(Self { source: None });
        };
        if entry_count(headstore, collection_id, serving).await? > 0 {
            let pages = PositionPages::open(datastore, collection_id, serving).await?;
            return Ok(Self {
                source: Some(Source::Positions(pages)),
            });
        }
        let prefix = ViewCacheKey::generation_prefix(collection_id, serving);
        let opts = IterOptions::new().with_prefix(prefix.clone());
        let iter = datastore.iterator(opts).await.map_err(|error| {
            QueryError::execution(format!("failed to iterate view cache: {error}"))
        })?;
        Ok(Self {
            source: Some(Source::Rows { iter, prefix }),
        })
    }

    /// Whether the stream has read its last row.
    pub fn is_closed(&self) -> bool {
        self.source.is_none()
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
        let page = match self.source.as_mut() {
            None => ViewCachePage {
                items: Vec::new(),
                exhausted: true,
            },
            Some(Source::Positions(pages)) => pages.next_page(max_items, max_bytes).await?,
            Some(Source::Rows { iter, prefix }) => {
                row_page(iter.as_mut(), prefix, max_items, max_bytes).await?
            }
        };
        if page.exhausted {
            self.close().await?;
        }
        Ok(page)
    }

    async fn close(&mut self) -> query::error::Result<()> {
        match self.source.take() {
            Some(Source::Rows { mut iter, .. }) => iter.close().await.map_err(|error| {
                QueryError::execution(format!("failed to close view cache iterator: {error}"))
            }),
            Some(Source::Positions(mut pages)) => Ok(pages.close().await?),
            None => Ok(()),
        }
    }
}

/// The next page of cache rows under `prefix`.
async fn row_page(
    iter: &mut dyn Iterator,
    prefix: &[u8],
    max_items: usize,
    max_bytes: usize,
) -> query::error::Result<ViewCachePage> {
    let mut pairs = Vec::new();
    let more = iter
        .next_page(max_items, max_bytes, &mut pairs)
        .await
        .map_err(|error| QueryError::execution(format!("view cache iteration error: {error}")))?;
    let items = pairs
        .into_iter()
        .map(|pair| {
            let suffix = pair.key.strip_prefix(prefix).ok_or_else(|| {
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
