//! A stored view served from its position keys `d/vi/`, a page at a time
//! (`defra.view.order.read_order`): in key order, so a group's items come
//! together by output index, and groups by grouping ID, the same order on
//! every node and every read.

use bytes::Bytes;
use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::ViewItem;
use query::fetcher::{ViewCacheItem, ViewCachePage};
use storage::corekv::{IterOptions, Iterator, KvPair};
use storage::keys::view::ViewPositionKey;
use storage::namespace::Namespace;

use crate::error::{Error, Result};

/// A bounded stream over one generation's position keys, each item read
/// from the blockstore and returned as the JSON object it holds.
pub(crate) struct PositionPages {
    iter: Box<dyn Iterator>,
    blockstore: NamespaceView,
    next_position: u64,
}

impl PositionPages {
    /// Opens the stream over `generation` of the view `view`.
    pub(crate) async fn open(
        datastore: &NamespaceView,
        view: u32,
        generation: u64,
    ) -> Result<Self> {
        let opts =
            IterOptions::new().with_prefix(ViewPositionKey::generation_prefix(view, generation));
        Ok(Self {
            iter: datastore.iterator(opts).await?,
            blockstore: datastore.sibling(Namespace::Blockstore),
            next_position: 0,
        })
    }

    /// The next page of at most `max_items` positions and `max_bytes` of
    /// position keys, with at least one item unless the stream ended. A
    /// group's empty-version marker is no item.
    pub(crate) async fn next_page(
        &mut self,
        max_items: usize,
        max_bytes: usize,
    ) -> Result<ViewCachePage> {
        loop {
            let mut pairs = Vec::new();
            let more = self
                .iter
                .next_page(max_items, max_bytes, &mut pairs)
                .await?;
            let mut items = Vec::with_capacity(pairs.len());
            for pair in pairs {
                if let Some(bytes) = item(&self.blockstore, &pair).await? {
                    items.push(ViewCacheItem {
                        position: self.next_position,
                        bytes,
                    });
                    self.next_position += 1;
                }
            }
            if !items.is_empty() || !more {
                return Ok(ViewCachePage {
                    items,
                    exhausted: !more,
                });
            }
        }
    }

    /// Releases the iterator.
    pub(crate) async fn close(&mut self) -> Result<()> {
        self.iter.close().await?;
        Ok(())
    }
}

/// The output the position `pair` serves, read from `blockstore`, or `None`
/// for a marker.
async fn item(blockstore: &NamespaceView, pair: &KvPair) -> Result<Option<Bytes>> {
    let corrupt = || Error::CorruptPosition(String::from_utf8_lossy(&pair.key).into_owned());
    let key = ViewPositionKey::parse(&pair.key).ok_or_else(corrupt)?;
    if key.is_empty_group() {
        return Ok(None);
    }
    let cid = Cid::try_from(pair.value.as_ref()).map_err(|_| corrupt())?;
    let block = blockstore
        .get(&cid.to_bytes())
        .await?
        .ok_or(Error::MissingViewItem(cid))?;
    let output = ViewItem::decode(&block)?.output.to_json()?;
    let bytes = serde_json::to_vec(&output).map_err(Error::SerializeItem)?;
    Ok(Some(Bytes::from(bytes)))
}
