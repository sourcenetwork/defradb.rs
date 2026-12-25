//! Collection operations for DefraDB.
//!
//! This module contains all collection-related operations including:
//! - Loading collections from storage
//! - Creating, deleting, and truncating collections
//! - Querying and listing collections
//! - Managing collection versions and active states

pub(crate) mod add;
mod chunk_versions;
mod create;
mod delete;
mod lookup;
mod prune_history;
pub(crate) mod purge;
mod resolve;
mod select;
pub(crate) use select::{select, selector_access_targets};
mod truncate;
pub(crate) mod version;
pub(crate) use version::{registered_collection_names, registered_name_for_collection};

use crate::collection::name::CollectionName;
use crate::collection::snapshot::CollectionSnapshot;
use crate::collection::{populate_collection_root_id, Collection};
use crate::error::{Error, Result};
use crate::txn::DbTxn;
pub use add::AddCollectionError;
use datastore::NamespaceView;
use rapidhash::HashMapExt;
use schema::CollectionVersion;
use storage::corekv::{IterOptions, Key};
use storage::keys::crdt::CRDTValueKey;
use storage::keys::systemstore::{
    CollectionKey, CollectionNameKey, CollectionVersionKey, IndexIDSequenceKey,
};
use tracing::instrument;
pub use truncate::TruncateError;

/// Helper to delete all keys with a given prefix from a namespace view, a
/// bounded page at a time, from one validated scan.
///
/// One iterator serves the whole sweep, so every key it holds came from one
/// snapshot and the deletion is one decision rather than a fresh one per
/// page; the page only bounds what is held before the keys are deleted. The
/// range is validated, so a write committed into it before this transaction
/// commits reruns the sweep instead of being missed between pages: the rerun
/// reads the new key and deletes it with the rest (AGENTS.md, "a set that
/// decides").
/// The schema versions of a collection a merge may have kept field registers
/// under.
pub(super) async fn register_versions(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<Vec<String>> {
    let versions =
        crate::definition::loader::get_collections_by_collection_id(systemstore, collection_id)
            .await?;
    Ok(versions
        .into_iter()
        .map(|version| version.version_id)
        .collect())
}

/// Delete the field registers merges kept for a document. One left behind
/// would outrank the document's own history when a peer offers it again.
pub(super) async fn delete_registers<I>(
    datastore: &NamespaceView,
    versions: &[String],
    doc_ids: I,
) -> Result<()>
where
    I: IntoIterator<Item = String>,
{
    for doc_id in doc_ids {
        for version in versions {
            delete_prefix(
                datastore,
                CRDTValueKey::document_prefix(version, doc_id.as_bytes()),
            )
            .await?;
        }
    }
    Ok(())
}

pub(super) async fn delete_prefix(store: &NamespaceView, prefix: Vec<u8>) -> Result<()> {
    let opts = IterOptions::new()
        .with_prefix(prefix)
        .with_keys_only(true)
        .with_validation(true);
    let mut iter = store.iterator(opts).await.map_err(Error::from)?;
    loop {
        let mut keys_to_delete = Vec::with_capacity(crate::index::pages::PAGE_ITEMS);
        while keys_to_delete.len() < crate::index::pages::PAGE_ITEMS {
            match iter.next().await.map_err(Error::Storage)? {
                Some(pair) => keys_to_delete.push(pair.key.to_vec()),
                None => break,
            }
        }
        if keys_to_delete.is_empty() {
            break;
        }
        for key in &keys_to_delete {
            store.delete(key).await.map_err(Error::from)?;
        }
        if keys_to_delete.len() < crate::index::pages::PAGE_ITEMS {
            break;
        }
        // A large index is several pages, so let another task run rather than
        // holding one worker for the whole sweep.
        workers::yield_now().await;
    }
    iter.close().await.map_err(Error::Storage)
}

/// Helper to extract the last path segment as a string.
pub(super) fn extract_last_path_segment_str(key: &[u8]) -> Option<String> {
    let key_str = std::str::from_utf8(key).ok()?;
    key_str.rsplit('/').next().map(|s| s.to_string())
}

impl crate::database::DB {
    /// Load all collections from the SystemStore into the in-memory cache.
    ///
    /// This also finalizes relations by:
    /// - Auto-generating `_id` fields for non-array relation fields
    /// - Auto-determining primary sides for one-to-many relations
    #[instrument(skip(self), name = "db.load_collections")]
    pub async fn load_collections(&self) -> Result<()> {
        let cache_epoch = self.collections.epoch();
        let txn = self.new_txn(true).await?;
        let prefix = CollectionNameKey::name_prefix();
        let mut schemas: rapidhash::RapidHashMap<String, CollectionVersion> =
            rapidhash::RapidHashMap::new();
        let mut index_actions = rapidhash::RapidHashMap::new();
        let mut lensed = rapidhash::RapidHashMap::new();

        // Block ensures systemstore reference is dropped before discard
        {
            let systemstore = txn.systemstore()?;
            let opts = IterOptions::new().with_prefix(prefix.clone());

            let mut iter = systemstore.iterator(opts).await.map_err(|e| {
                tracing::error!(error = ?e, "Failed to create iterator during collection load");
                Error::from(e)
            })?;

            while let Some(pair) = iter.next().await.map_err(|e| {
                tracing::error!(error = ?e, "Failed to iterate collections during database load");
                Error::Storage(e)
            })? {
                // Validate UTF-8 in key to catch data corruption early
                let key_str = String::from_utf8(pair.key.to_vec()).map_err(|e| {
                    tracing::error!(
                        error = ?e,
                        key_bytes = ?&pair.key[..pair.key.len().min(50)],
                        "Collection key contains invalid UTF-8"
                    );
                    Error::text_decode("collection key contains invalid UTF-8", e)
                })?;

                let prefix_str = String::from_utf8(prefix.clone()).map_err(|e| {
                    tracing::error!(
                        error = ?e,
                        prefix_bytes = ?&prefix[..prefix.len().min(50)],
                        "Internal error: collection key prefix contains invalid UTF-8"
                    );
                    Error::Other(format!("internal error: prefix is not valid UTF-8: {}", e))
                })?;

                let name = key_str
                    .strip_prefix(&prefix_str)
                    .ok_or_else(|| {
                        tracing::error!(
                            key = %key_str,
                            expected_prefix = %prefix_str,
                            "Collection key does not match expected prefix - possible data corruption"
                        );
                        Error::Other(format!(
                            "collection key '{}' does not match expected prefix '{}'",
                            key_str, prefix_str
                        ))
                    })?
                    .to_string();

                // The value at /collection/name/{name} is the version_id string, not full JSON
                let version_id = String::from_utf8(pair.value.to_vec()).map_err(|e| {
                    tracing::error!(
                        error = ?e,
                        collection_name = %name,
                        "Collection version ID contains invalid UTF-8"
                    );
                    Error::text_decode(
                        format!(
                            "collection version ID for '{}' contains invalid UTF-8",
                            name
                        ),
                        e,
                    )
                })?;

                // Look up the full collection definition from /collection/id/{version_id}
                let collection_key = CollectionKey::new(&version_id);
                let collection_json = systemstore
                    .get(&collection_key.bytes())
                    .await
                    .map_err(|e| {
                        tracing::error!(
                            error = ?e,
                            collection_name = %name,
                            version_id = %version_id,
                            "Failed to get collection definition"
                        );
                        Error::from(e)
                    })?
                    .ok_or_else(|| {
                        tracing::error!(
                            collection_name = %name,
                            version_id = %version_id,
                            "Collection definition not found - data inconsistency"
                        );
                        Error::Other(format!(
                            "collection definition not found for '{}' with version_id '{}'",
                            name, version_id
                        ))
                    })?;

                let mut schema: CollectionVersion = serde_json::from_slice(&collection_json)
                    .map_err(|e| {
                        tracing::error!(
                            error = ?e,
                            collection_name = %name,
                            version_id = %version_id,
                            json_preview = %String::from_utf8_lossy(&collection_json[..collection_json.len().min(200)]),
                            "Failed to deserialize collection schema"
                        );
                        Error::collection_schema_json(
                            format!("failed to deserialize schema for collection '{}'", name),
                            e,
                        )
                    })?;

                populate_collection_root_id(&systemstore, &mut schema).await?;

                // Store in map with collection name for relation finalization later
                schemas.insert(name.clone(), schema);
            }
            iter.close().await.map_err(|e| {
                tracing::error!(error = ?e, "Failed to close iterator during collection load");
                Error::Storage(e)
            })?;

            for schema in schemas.values() {
                index_actions.insert(
                    schema.collection_id.clone(),
                    crate::collection::IndexStatuses::load(&systemstore, &schema.collection_id)
                        .await?,
                );
                lensed.insert(
                    schema.collection_id.clone(),
                    crate::collection::lens_in_history(&systemstore, schema).await,
                );
            }
        }

        // Discard read transaction
        let _ = txn.discard();

        // Finalize relations across all collections
        // Use no-op functions since we're just loading (field/index IDs are already assigned)
        CollectionVersion::finalize_relations_hashmap(&mut schemas, String::new, || 0)?;

        // Update cache
        {
            let loaded: Vec<(String, Collection)> = schemas
                .into_iter()
                .map(|(name, schema)| {
                    tracing::trace!(
                        collection_name = %name,
                        version_id = %schema.version_id,
                        collection_id = %schema.collection_id,
                        field_count = schema.fields.len(),
                        "Loaded collection"
                    );
                    let actions = index_actions
                        .get(&schema.collection_id)
                        .cloned()
                        .unwrap_or_default();
                    let lensed = lensed.get(&schema.collection_id).copied().flatten();
                    (
                        name,
                        Collection::with_index_actions(schema, &actions, self.crdts().clone())
                            .with_lens_in_history(lensed),
                    )
                })
                .collect();

            let published = self.collections.rcu_if_epoch(cache_epoch, |_| {
                let mut cache = crate::collection::CollectionMap::default();
                // Cached under the name the index was read from: a schema's
                // own name can differ until the name index moves, and the
                // cache must answer the name that is registered.
                for (name, collection) in &loaded {
                    cache.put_named(name, collection.clone());
                }
                cache
            });
            if !published {
                tracing::debug!("Discarded stale collection cache reload");
            }

            tracing::info!(collection_count = loaded.len(), "Loaded collections");
        }

        // Reconstruct schema_heads from loaded collections.
        // For each collection, count all versions in its version chain to determine height,
        // then set the active version's CID as the head.
        {
            let all_versions = self.get_all_collection_versions().await?;
            // Group versions by collection_id
            let mut versions_by_collection: rapidhash::RapidHashMap<&str, Vec<&CollectionVersion>> =
                rapidhash::RapidHashMap::new();
            for v in &all_versions {
                versions_by_collection
                    .entry(v.collection_id.as_str())
                    .or_default()
                    .push(v);
            }

            for versions in versions_by_collection.values() {
                // Count only non-placeholder versions for height computation.
                // Placeholders are created by set_migration before the real version
                // exists and should not affect the CID priority calculation.
                let height = versions.iter().filter(|v| !v.is_placeholder).count() as u64;
                // Find the active version to use as head
                if let Some(active) = versions.iter().find(|v| v.is_active) {
                    if let Ok(cid) = cid::Cid::try_from(active.version_id.as_str()) {
                        self.schema_heads
                            .insert(active.collection_id.clone(), (vec![cid], height));
                    }
                }
            }
        }

        Ok(())
    }

    /// Reload the collection cache from persistent storage.
    ///
    /// This is useful for recovering from a `CacheUpdateFailedAfterCommit` error,
    /// or for refreshing the cache after external modifications to the store.
    ///
    /// # Example
    ///
    /// ```ignore
    /// match db.create_collection(schema).await {
    ///     Ok(()) => println!("Collection created successfully"),
    ///     Err(Error::CacheUpdateFailedAfterCommit(_)) => {
    ///         // Data was committed but cache wasn't updated
    ///         db.reload_cache().await?;
    ///         println!("Cache recovered");
    ///     }
    ///     Err(e) => return Err(e),
    /// }
    /// ```
    pub async fn reload_cache(&self) -> Result<()> {
        tracing::info!("Reloading collection cache from persistent storage");
        self.load_collections().await
    }
}
