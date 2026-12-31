//! Rebuild secondary indexes when their on-disk encoding changes.
//!
//! Before format 4 the index namespace could overlap document keys. Those
//! entries stay untouched. Rebuilds clear only the tagged index namespace.

use schema::{CollectionVersion, IndexDescription, ScalarKind};
use storage::corekv::{IterOptions, Iterator as _};
use storage::keys::systemstore::CollectionKey;
use tracing::{info, warn};

use crate::error::{Error, Result};
use crate::DB;

/// Bumped whenever an index key encoding changes. Version 1 is the original
/// single-varint DateTime encoding; version 2 splits seconds from nanos;
/// version 3 gives each deferred index entry its position record, which the
/// check at every open does for the deferred indexes alone; version 4 tags the
/// index keyspace so collection short IDs cannot collide with another family;
/// version 5 moves descending JSON paths back into ascending order; version 6
/// adds an entry under each empty array in a JSON index, which only the JSON
/// indexes of a version 5 store lack; version 7 keeps only field values in
/// deferred position records; version 8 indexes reloaded JSON scalars and
/// arrays as JSON leaves, just like fresh writes. A store may contain both
/// native and leaf keys for one document, so the rebuild clears both first;
/// version 9 names a Blob by its identity instead of by the text it was stored as.
pub const CURRENT_INDEX_FORMAT: u32 = 9;

/// Systemstore key holding the format the indexes on disk were written with.
pub use storage::keys::systemstore::INDEX_FORMAT_KEY;

fn index_format_error(stored: Option<u32>) -> Error {
    Error::UnsupportedIndexFormat {
        stored,
        current: CURRENT_INDEX_FORMAT,
    }
}

/// Stamp a fresh store in the transaction that creates its first collection.
/// A collection made through a constructor that does not run the open sequence
/// must still be reopenable.
pub(crate) async fn ensure_index_format_for_collection_creation(
    systemstore: &datastore::NamespaceView,
) -> Result<()> {
    let raw = systemstore
        .get(INDEX_FORMAT_KEY)
        .await
        .map_err(Error::from)?;
    let stored = raw
        .and_then(|bytes| <[u8; 4]>::try_from(bytes.as_ref()).ok())
        .map(u32::from_be_bytes);
    match stored {
        Some(format) if format == CURRENT_INDEX_FORMAT => return Ok(()),
        Some(_) => return Err(index_format_error(stored)),
        None => {}
    }

    let mut existing = systemstore
        .iterator(IterOptions::new().with_prefix(CollectionKey::collection_prefix()))
        .await
        .map_err(Error::from)?;
    let has_collections = existing.next().await.map_err(Error::from)?.is_some();
    existing.close().await.map_err(Error::from)?;
    if has_collections {
        return Err(index_format_error(stored));
    }

    systemstore
        .set(INDEX_FORMAT_KEY, &CURRENT_INDEX_FORMAT.to_be_bytes())
        .await
        .map_err(Error::from)
}

/// Only an ordered index keys its entries by a field of one of these kinds. A
/// vector index on a JSON field stores one vector, not one key per leaf.
fn keyed_by_any(
    index: &IndexDescription,
    schema: &CollectionVersion,
    kinds: &[ScalarKind],
) -> bool {
    if !index.is_ordered() {
        return false;
    }
    for indexed in &index.fields {
        let Some(field) = schema.field_by_name(&indexed.name) else {
            continue;
        };
        let kind = field.kind.as_scalar().map(ScalarKind::base_kind);
        if kind.is_some_and(|kind| kinds.contains(&kind)) {
            return true;
        }
    }
    false
}

impl DB {
    /// Refuse a newer index layout before any startup migration writes.
    pub(crate) async fn check_index_format(&self) -> Result<()> {
        let stored = self.stored_index_format().await?;
        let compatible = match stored {
            Some(format) => format <= CURRENT_INDEX_FORMAT,
            None => true,
        };
        if compatible {
            Ok(())
        } else {
            Err(index_format_error(stored))
        }
    }

    /// Rebuild indexes written by an older encoding and indexes kept in a
    /// different mode. The format stamp is written after every rebuild succeeds.
    pub(crate) async fn migrate_index_format(&self) -> Result<()> {
        let stored = self.stored_index_format().await?;
        self.check_index_format().await?;
        match stored {
            Some(CURRENT_INDEX_FORMAT) => return self.rebuild_indexes_owed(&[]).await,
            Some(8) => {
                self.rebuild_indexes_owed(&[ScalarKind::NillableBlob])
                    .await?
            }
            Some(5..=7) => {
                self.rebuild_indexes_owed(&[ScalarKind::NillableJson, ScalarKind::NillableBlob])
                    .await?
            }
            _ => self.rebuild_every_index(stored).await?,
        }
        self.stamp_index_format().await
    }

    /// Rebuild the indexes keyed by a kind whose encoding changed. A failed one is
    /// owed too: it stays unavailable until settlement clears and rebuilds its keys.
    async fn rebuild_indexes_owed(&self, changed_kinds: &[ScalarKind]) -> Result<()> {
        for schema in self.get_all_active_collections_internal()? {
            if schema.indexes.is_empty() {
                continue;
            }
            let Some(collection) = self.get_collection(&schema.name)? else {
                continue;
            };
            let short_id = collection.resolved_root_id();
            let txn = self.new_txn(true).await?;
            let mut changed = Vec::new();
            let mut reset = false;
            {
                let datastore = txn.datastore()?;
                let indexes = if changed_kinds.is_empty() {
                    collection.write_indexes()
                } else {
                    collection.rebuilt_indexes()
                };
                for index in indexes {
                    if keyed_by_any(index, collection.schema(), changed_kinds) {
                        reset = true;
                        changed.push(index.id);
                        continue;
                    }
                    let deferred =
                        crdt::deferred_index(index, collection.schema(), collection.crdts());
                    if crate::index::deferred::kept_in_other_mode(
                        &datastore, short_id, index.id, deferred,
                    )
                    .await?
                    {
                        changed.push(index.id);
                    }
                }
            }
            txn.discard()?;
            if changed.is_empty() {
                continue;
            }
            info!(
                collection = %schema.name,
                indexes = ?changed,
                "rebuilding indexes with a different maintenance mode or key encoding"
            );
            if let Err(error) = self.reindex_indexes(&schema.name, changed, reset).await {
                warn!(collection = %schema.name, error = %error, "index rebuild failed");
                return Err(error);
            }
        }
        Ok(())
    }

    async fn rebuild_every_index(&self, stored: Option<u32>) -> Result<()> {
        let stale: Vec<String> = self
            .get_all_active_collections_internal()?
            .into_iter()
            .filter(|collection| !collection.indexes.is_empty())
            .map(|collection| collection.name)
            .collect();

        if !stale.is_empty() {
            info!(
                from = ?stored,
                to = CURRENT_INDEX_FORMAT,
                collections = stale.len(),
                "rebuilding secondary indexes for the new key encoding"
            );
        }

        for name in stale {
            if let Err(error) = self.reindex_for_format(&name).await {
                // Leaving the stamp unwritten means the next open retries, which
                // is the honest outcome: a half-rebuilt store must not report
                // itself as current.
                warn!(collection = %name, error = %error, "index rebuild failed");
                return Err(error);
            }
        }
        Ok(())
    }

    /// The format stamped on disk, or `None` on a store that predates it.
    pub async fn stored_index_format(&self) -> Result<Option<u32>> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let raw = systemstore
            .get(INDEX_FORMAT_KEY)
            .await
            .map_err(Error::from)?;
        let _ = txn.discard();

        Ok(raw
            .and_then(|bytes| <[u8; 4]>::try_from(bytes.as_ref()).ok())
            .map(u32::from_be_bytes))
    }

    async fn stamp_index_format(&self) -> Result<()> {
        let txn = self.new_txn(false).await?;
        txn.systemstore()?
            .set(INDEX_FORMAT_KEY, &CURRENT_INDEX_FORMAT.to_be_bytes())
            .await
            .map_err(Error::from)?;
        txn.commit().await
    }
}
