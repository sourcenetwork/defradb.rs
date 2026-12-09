//! Reads a collection's deletion markers in step with its documents.
//!
//! Document bodies and deletion markers sort by short id alike, so one forward
//! walk over the markers answers every document of an ascending scan with no
//! point read. Invariant: `current` is the smallest marker id not yet passed.

use datastore::NamespaceView;
use query::error::{QueryError, Result};
use storage::corekv::{IterOptions, Iterator as KvIterator};
use storage::keys::doc_id_index::decode_doc_short_id;

use crate::collection::Collection;

/// Steps taken one marker at a time before a seek to the wanted id.
const STEPS_BEFORE_SEEK: usize = 8;

pub(super) struct DeletedCursor {
    iter: Option<Box<dyn KvIterator>>,
    prefix_len: usize,
    current: Option<u64>,
    opened: bool,
}

fn storage_error<E>(error: E) -> QueryError
where
    E: std::fmt::Display,
{
    QueryError::execution(format!("storage error: {error}"))
}

impl DeletedCursor {
    pub(super) fn new() -> Self {
        Self {
            iter: None,
            prefix_len: 0,
            current: None,
            opened: false,
        }
    }

    async fn open(&mut self, collection: &Collection, datastore: &NamespaceView) -> Result<()> {
        if self.opened {
            return Ok(());
        }
        self.opened = true;
        let prefix = collection.deleted_key_prefix();
        self.prefix_len = prefix.len();
        let iter = datastore
            .iterator(IterOptions::new().with_prefix(prefix).with_keys_only(true))
            .await
            .map_err(storage_error)?;
        self.iter = Some(iter);
        self.current = self.pull().await?;
        Ok(())
    }

    /// Whether the collection has no deletion marker at this snapshot, from one seek.
    pub(super) async fn has_no_markers(
        &mut self,
        collection: &Collection,
        datastore: &NamespaceView,
    ) -> Result<bool> {
        self.open(collection, datastore).await?;
        Ok(self.current.is_none())
    }

    /// Whether document `id` carries a deletion marker. Ids must ascend between calls.
    pub(super) async fn is_deleted(
        &mut self,
        collection: &Collection,
        datastore: &NamespaceView,
        id: u64,
    ) -> Result<bool> {
        self.open(collection, datastore).await?;
        let mut steps = 0;
        while self.current.is_some_and(|marker| marker < id) {
            if steps == STEPS_BEFORE_SEEK {
                if let Some(iter) = self.iter.as_mut() {
                    iter.seek(&collection.deleted_key(id))
                        .await
                        .map_err(storage_error)?;
                }
                self.current = self.pull().await?;
                break;
            }
            self.current = self.pull().await?;
            steps += 1;
        }
        Ok(self.current == Some(id))
    }

    /// The next decodable marker id, closing the iterator at its end.
    async fn pull(&mut self) -> Result<Option<u64>> {
        while let Some(iter) = self.iter.as_mut() {
            match iter.next().await.map_err(storage_error)? {
                Some(pair) => {
                    if let Ok(id) = decode_doc_short_id(&pair.key[self.prefix_len..]) {
                        return Ok(Some(id));
                    }
                }
                None => {
                    self.close().await?;
                }
            }
        }
        Ok(None)
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        match self.iter.take() {
            Some(mut iter) => iter.close().await.map_err(storage_error),
            None => Ok(()),
        }
    }
}
