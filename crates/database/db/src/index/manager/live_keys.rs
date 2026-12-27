//! A cursor over an oversized backlog seeks the collection's live index keys.
//! Native cursors merge sorted runs. Without scratch files on wasm, retain the
//! nearest page and resume from its last key on the next pass.

#[cfg(not(target_arch = "wasm32"))]
mod runs;

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use datastore::NamespaceView;
use lens::TransformStore;
use schema::IndexDescription;
use storage::corekv::{private::Sealed, IterOptions, Iterator, KvPair, Reader, Result};
use storage::keys::{doc_id_index::decode_doc_short_id, index_position_key, IndexDataStoreKey};

use super::{read::MAX_DEFERRED_OVERLAY_DOCS, IndexManager, LiveDocs};
use crate::collection::Collection;
use crate::index::deferred::Frame;

#[derive(Clone)]
pub(super) struct LiveKeys {
    collection: Collection,
    data: NamespaceView,
    system: NamespaceView,
    lenses: Option<Arc<dyn TransformStore>>,
    desc: IndexDescription,
}

impl LiveKeys {
    pub(super) fn new(
        collection: &Collection,
        data: &NamespaceView,
        system: &NamespaceView,
        lenses: Option<&Arc<dyn TransformStore>>,
        desc: &IndexDescription,
    ) -> Self {
        Self {
            collection: collection.clone(),
            data: data.clone(),
            system: system.clone(),
            lenses: lenses.cloned(),
            desc: desc.clone(),
        }
    }
}

impl Sealed for LiveKeys {}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Reader for LiveKeys {
    async fn get(&self, key: &[u8]) -> Result<Option<Bytes>> {
        Reader::get(&self.data, key).await
    }
    async fn get_parts(&self, key: &[u8], parts: &[u32]) -> Result<Option<Bytes>> {
        Reader::get_parts(&self.data, key, parts).await
    }
    async fn has(&self, key: &[u8]) -> Result<bool> {
        Reader::has(&self.data, key).await
    }
    async fn get_size(&self, key: &[u8]) -> Result<Option<usize>> {
        Reader::get_size(&self.data, key).await
    }

    async fn iterator(&self, opts: IterOptions) -> Result<Box<dyn Iterator>> {
        Ok(Box::new(Pages {
            source: self.clone(),
            opts,
            keys: BTreeSet::new(),
            more: true,
            #[cfg(not(target_arch = "wasm32"))]
            runs: runs::Runs::default(),
            last: None,
        }))
    }
}

struct Pages {
    source: LiveKeys,
    opts: IterOptions,
    keys: BTreeSet<Vec<u8>>,
    more: bool,
    #[cfg(not(target_arch = "wasm32"))]
    runs: runs::Runs,
    last: Option<Vec<u8>>,
}

impl Pages {
    async fn fill(&mut self, seek: Option<&[u8]>) -> Result<()> {
        if let Err(error) = self.load(seek).await {
            let _ = self.close().await;
            return Err(storage_error(error));
        }
        Ok(())
    }

    async fn load(&mut self, seek: Option<&[u8]>) -> crate::Result<()> {
        self.keys.clear();
        self.more = false;
        #[cfg(not(target_arch = "wasm32"))]
        let mut batch_bytes = 0;
        let LiveKeys {
            collection,
            data,
            system,
            lenses,
            desc,
        } = &self.source;
        let root = collection.resolved_root_id();
        let manager = IndexManager::from_indexes(
            root,
            collection.schema(),
            std::slice::from_ref(desc),
            collection.crdts(),
        )?;
        let index = manager
            .get_index(&desc.name)
            .ok_or_else(|| crate::Error::Other(format!("missing index {}", desc.name)))?;
        let prefix = IndexDataStoreKey::index_prefix(root, desc.id);
        let mut live = LiveDocs::for_read(collection, data, system, lenses.as_ref());
        let docs = collection.collection_key_prefix();
        let len = docs.len();
        let mut iter = data
            .iterator(IterOptions::new().with_prefix(docs).with_keys_only(true))
            .await?;
        let mut budget = workers::Budget::new(128);
        let reverse = self.opts.reverse();
        while let Some(pair) = iter.next().await? {
            budget.spend(1).await;
            let Ok(id) = decode_doc_short_id(&pair.key[len..]) else {
                continue;
            };
            let Some(doc) = live.get(id).await? else {
                continue;
            };
            let frame = Frame::new(&prefix, id);
            let keys =
                match manager.live_entry_keys(index, id, &doc, collection.schema(), &frame, &[]) {
                    Err(crate::Error::Document(document::Error::StoredJsonTooDeep)) => {
                        let record = data
                            .get_parts(&index_position_key(root, desc.id, id), &[])
                            .await?;
                        let recorded = frame.recorded(record.as_deref(), desc)?;
                        manager.live_entry_keys(
                            index,
                            id,
                            &doc,
                            collection.schema(),
                            &frame,
                            &recorded,
                        )?
                    }
                    result => result?,
                };
            for key in keys {
                let bytes = key.as_slice();
                if self.opts.prefix().is_some_and(|p| !bytes.starts_with(p))
                    || self.opts.start().is_some_and(|s| bytes < s)
                    || self.opts.end().is_some_and(|e| bytes >= e)
                    || seek.is_some_and(|s| if reverse { bytes > s } else { bytes < s })
                    || self.last.as_deref().is_some_and(|s| {
                        if reverse {
                            bytes >= s
                        } else {
                            bytes <= s
                        }
                    })
                {
                    continue;
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if self.keys.len() == MAX_DEFERRED_OVERLAY_DOCS
                        || (!self.keys.is_empty() && batch_bytes + key.len() > runs::PAGE_BYTES)
                    {
                        self.runs
                            .push(std::mem::take(&mut self.keys), reverse)
                            .await?;
                        batch_bytes = 0;
                    }
                    batch_bytes += key.len();
                }
                #[cfg(target_arch = "wasm32")]
                if self.keys.len() == MAX_DEFERRED_OVERLAY_DOCS {
                    if self.keys.contains(&key) {
                        continue;
                    }
                    self.more = true;
                    if reverse {
                        if self.keys.first().is_some_and(|first| key < *first) {
                            continue;
                        }
                        self.keys.pop_first();
                    } else {
                        if self.keys.last().is_some_and(|last| key > *last) {
                            continue;
                        }
                        self.keys.pop_last();
                    }
                }
                self.keys.insert(key);
            }
        }
        iter.close().await?;
        #[cfg(not(target_arch = "wasm32"))]
        if self.runs.started() {
            self.runs
                .finish(std::mem::take(&mut self.keys), reverse)
                .await?;
            self.keys = self.runs.page().await?;
        }
        Ok(())
    }
}

fn storage_error(error: crate::Error) -> storage::Error {
    match error {
        crate::Error::Storage(source) => source,
        other => storage::Error::Other(other.to_string()),
    }
}

impl Sealed for Pages {}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Iterator for Pages {
    async fn next(&mut self) -> Result<Option<KvPair>> {
        if self.keys.is_empty() && self.more {
            self.fill(None).await?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.keys.is_empty() {
            self.keys = self.runs.page().await?;
        }
        let key = if self.opts.reverse() {
            self.keys.pop_last()
        } else {
            self.keys.pop_first()
        };
        if self.keys.is_empty() && self.more {
            self.last.clone_from(&key);
        }
        Ok(key.map(KvPair::key_only))
    }
    async fn close(&mut self) -> Result<()> {
        self.keys.clear();
        self.more = false;
        #[cfg(not(target_arch = "wasm32"))]
        self.runs.clear().await?;
        Ok(())
    }
    async fn seek(&mut self, key: &[u8]) -> Result<bool> {
        self.close().await?;
        self.last = None;
        self.fill(Some(key)).await?;
        Ok(!self.keys.is_empty())
    }
    async fn reset(&mut self) -> Result<()> {
        self.close().await?;
        self.last = None;
        self.more = true;
        Ok(())
    }
}
