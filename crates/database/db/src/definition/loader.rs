//! Schema loading from systemstore.
//!
//! This module provides functionality to load collection schemas from the
//! systemstore on database startup. It matches the Go DefraDB pattern of
//! storing collection definitions as JSON in the systemstore.
//!
//! # Collection Version History
//!
//! Collections can have multiple versions linked via the `previous_version` field.
//! The systemstore tracks all versions using:
//! - `/collection/id/{versionID}` - Full collection definition for each version
//! - `/collection/version/{collectionID}/{versionID}` - Index of all versions for a collection
//! - `/collection/name/{name}` - Maps active collection names to their current version
//!
//! The `get_collection_version_ids` and `get_collections_by_collection_id` functions
//! enable loading all versions for building the migration history graph.

use crate::error::{Error, Result};
use crate::DB;
use datastore::NamespaceView;
use schema::CollectionVersion;
use storage::corekv::{IterOptions, Iterator, Key, Store};
use storage::keys::systemstore::{CollectionKey, CollectionNameKey, CollectionVersionKey};

/// Load all active collections from the systemstore.
///
/// This iterates over `/collection/name/*` keys to find all collection names,
/// then looks up each collection's full definition from `/collection/id/<id>`.
///
/// Returns an empty Vec if no collections are stored (new database).
///
/// # Errors
///
/// Returns an error if:
/// - A collection name exists but its definition is missing (inconsistent state)
/// - A collection definition cannot be deserialized (corrupt data)
/// - Storage operations fail
pub async fn load_active_collections<S>(db: &DB<S>) -> Result<Vec<CollectionVersion>>
where
    S: Store,
{
    let txn = db.new_txn(true).await?;
    let systemstore = txn.systemstore()?;

    let mut collections = Vec::new();
    let mut load_error: Option<Error> = None;

    // Iterate over all collection name mappings
    let prefix = CollectionNameKey::name_prefix();
    let opts = IterOptions::new().with_prefix(prefix);
    let mut iter = systemstore.iterator(opts).await.map_err(Error::from)?;

    // Process iterator, capturing any error for later
    loop {
        match iter.next().await {
            Ok(Some(kv)) => {
                // The value at /collection/name/<name> is the collection ID
                let collection_id = match String::from_utf8(kv.value.into()) {
                    Ok(id) => id,
                    Err(e) => {
                        load_error = Some(Error::Other(format!(
                            "Invalid collection ID encoding: {}",
                            e
                        )));
                        break;
                    }
                };

                // Look up the full collection definition
                let collection_key = CollectionKey::new(&collection_id);
                let collection_json = match systemstore.get(&collection_key.bytes()).await {
                    Ok(Some(json)) => json,
                    Ok(None) => {
                        load_error = Some(Error::Other(format!(
                            "Collection definition not found for ID: {}",
                            collection_id
                        )));
                        break;
                    }
                    Err(e) => {
                        load_error = Some(Error::from(e));
                        break;
                    }
                };

                // Deserialize the collection
                match serde_json::from_slice::<CollectionVersion>(&collection_json) {
                    Ok(mut collection) => {
                        crate::collection::populate_collection_root_id(
                            &systemstore,
                            &mut collection,
                        )
                        .await?;
                        collections.push(collection);
                    }
                    Err(e) => {
                        load_error = Some(Error::Other(format!(
                            "Failed to deserialize collection {}: {}",
                            collection_id, e
                        )));
                        break;
                    }
                }
            }
            Ok(None) => break, // End of iteration
            Err(e) => {
                load_error = Some(Error::Storage(e));
                break;
            }
        }
    }

    // Always close the iterator, log if cleanup fails
    if let Err(e) = iter.close().await {
        tracing::warn!(error = %e, "Failed to close iterator during schema loading");
    }

    // Always discard the read-only transaction to release resources
    let _ = txn.discard();

    // Return error if any occurred during loading
    if let Some(err) = load_error {
        return Err(err);
    }

    tracing::info!(
        "Loaded {} collection(s) from systemstore",
        collections.len()
    );

    Ok(collections)
}

/// Get all version IDs for a collection.
///
/// This returns the version IDs found in the
/// `/collection/version/{collectionID}/*` index. The collection ID itself is
/// included as the initial version when its definition exists, even on stores
/// written before the version index was complete.
///
/// Unlike Go's `description.GetCollectionVersionIDs`, a missing initial
/// definition is not synthesized into the result.
///
/// # Arguments
///
/// * `systemstore` - The systemstore namespace view
/// * `collection_id` - The collection ID (schema root)
///
/// # Returns
///
/// Indexed version IDs, with the collection ID first when indexed or stored.
pub async fn get_collection_version_ids(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<Vec<String>> {
    let mut version_ids = Vec::new();

    // Iterate over the version index to find additional versions
    let prefix = CollectionVersionKey::collection_prefix(collection_id);
    let opts = IterOptions::new().with_prefix(prefix);
    let mut iter = systemstore.iterator(opts).await.map_err(Error::from)?;

    loop {
        match iter.next().await {
            Ok(Some(kv)) => {
                // Parse the key to extract the version ID
                // Key format: /collection/version/{collectionID}/{versionID}
                let key_str = String::from_utf8_lossy(&kv.key);
                if let Some(version_id) = key_str.rsplit('/').next() {
                    if !version_id.is_empty()
                        && !version_ids.iter().any(|known| known == version_id)
                    {
                        version_ids.push(version_id.to_string());
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                let _ = iter.close().await;
                return Err(Error::Storage(e));
            }
        }
    }

    iter.close().await.map_err(Error::Storage)?;

    if let Some(position) = version_ids
        .iter()
        .position(|version_id| version_id == collection_id)
    {
        if position != 0 {
            let collection_id = version_ids.remove(position);
            version_ids.insert(0, collection_id);
        }
    } else if systemstore
        .has(&CollectionKey::new(collection_id).bytes())
        .await
        .map_err(Error::from)?
    {
        version_ids.insert(0, collection_id.to_string());
    }

    tracing::debug!(
        collection_id = %collection_id,
        version_count = version_ids.len(),
        "Retrieved collection version IDs"
    );

    Ok(version_ids)
}

/// Load all versions of a collection by collection ID.
///
/// This loads every version of the collection from the systemstore,
/// including both active and inactive (historical) versions.
///
/// Matches Go's `description.GetCollectionsByCollectionID`.
///
/// # Arguments
///
/// * `systemstore` - The systemstore namespace view
/// * `collection_id` - The collection ID (schema root)
///
/// # Returns
///
/// A list of all collection versions for the given collection ID.
pub async fn get_collections_by_collection_id(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<Vec<CollectionVersion>> {
    get_collections_by_collection_id_known(systemstore, collection_id, None).await
}

/// [`get_collections_by_collection_id`], reusing `known`'s decoded
/// definition for its version when the stored one is byte-equal to it and
/// the root ID stored apart is the same, as the collection loader does,
/// instead of parsing it again.
pub(crate) async fn get_collections_by_collection_id_known(
    systemstore: &NamespaceView,
    collection_id: &str,
    known: Option<&crate::collection::Collection>,
) -> Result<Vec<CollectionVersion>> {
    // Get all version IDs for this collection
    let version_ids = get_collection_version_ids(systemstore, collection_id).await?;

    tracing::debug!(
        collection_id = %collection_id,
        version_ids = ?version_ids,
        "Loading collection versions from systemstore"
    );

    let mut collections = Vec::with_capacity(version_ids.len());
    let mut missing_versions = Vec::new();

    // Load each version
    for version_id in &version_ids {
        let collection_key = CollectionKey::new(version_id);
        match systemstore.get(&collection_key.bytes()).await {
            Ok(Some(json)) => {
                let known = match known.filter(|known| {
                    known.version_id() == version_id && known.definition_wire() == Some(&json[..])
                }) {
                    Some(known) => crate::collection::load_persisted_collection_short_id(
                        systemstore,
                        collection_id,
                    )
                    .await?
                    .and_then(|root_id| {
                        crate::collection::loader::exact_schema_wire_matches(
                            known,
                            version_id,
                            &json,
                            Some(root_id),
                        )
                        .then(|| known.schema().clone())
                    }),
                    None => None,
                };
                let collection = match known {
                    Some(collection) => collection,
                    None => {
                        let mut collection: CollectionVersion = serde_json::from_slice(&json)
                            .map_err(|e| {
                                Error::collection_schema_json(
                                    format!(
                                        "failed to deserialize collection version '{}'",
                                        version_id
                                    ),
                                    e,
                                )
                            })?;
                        crate::collection::populate_collection_root_id(
                            systemstore,
                            &mut collection,
                        )
                        .await?;
                        collection
                    }
                };

                // Log the version with transform information
                tracing::debug!(
                    version_id = %collection.version_id,
                    collection_id = %collection.collection_id,
                    name = %collection.name,
                    has_previous = collection.previous_version.is_some(),
                    previous_transform = ?collection.previous_version.as_ref().and_then(|p| p.transform.as_ref()),
                    "Loaded collection version"
                );

                collections.push(collection);
            }
            Ok(None) => {
                missing_versions.push(version_id.clone());
            }
            Err(e) => {
                return Err(Error::from(e));
            }
        }
    }

    if !missing_versions.is_empty() {
        tracing::warn!(
            collection_id = %collection_id,
            count = missing_versions.len(),
            version_ids = ?missing_versions,
            "Collection version index entries have no matching definitions"
        );
    }

    tracing::debug!(
        collection_id = %collection_id,
        loaded_count = collections.len(),
        "Finished loading collection versions"
    );

    Ok(collections)
}

/// Remove collection version index entries whose definition is missing or
/// belongs to a different collection. Returns the number of entries removed.
pub(crate) async fn repair_orphaned_collection_version_indexes<S>(db: &DB<S>) -> Result<usize>
where
    S: Store,
{
    let txn = db.new_txn(false).await?;
    let systemstore = txn.systemstore()?;
    let mut orphaned = Vec::new();
    let mut samples = Vec::new();

    {
        let prefix = CollectionVersionKey::version_prefix();
        let mut iter = systemstore
            .iterator(IterOptions::new().with_prefix(prefix))
            .await
            .map_err(Error::from)?;
        while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
            let key = String::from_utf8_lossy(&pair.key);
            let Some(rest) = key.strip_prefix("/collection/version/") else {
                continue;
            };
            let Some((indexed_collection_id, version_id)) = rest.rsplit_once('/') else {
                continue;
            };

            let definition = systemstore
                .get(&CollectionKey::new(version_id).bytes())
                .await
                .map_err(Error::from)?;
            let orphaned_here = match definition {
                None => true,
                Some(bytes) => match serde_json::from_slice::<CollectionVersion>(&bytes) {
                    Ok(definition) => definition.collection_id != indexed_collection_id,
                    Err(error) => {
                        tracing::warn!(
                            %version_id,
                            %error,
                            "Cannot determine collection version index ownership; entry retained"
                        );
                        false
                    }
                },
            };

            if orphaned_here {
                if samples.len() < 8 {
                    samples.push(format!("{indexed_collection_id}/{version_id}"));
                }
                orphaned.push(pair.key.to_vec());
            }
        }
        iter.close().await.map_err(Error::Storage)?;
    }

    if orphaned.is_empty() {
        drop(systemstore);
        txn.discard()?;
        return Ok(0);
    }

    for key in &orphaned {
        systemstore.delete(key).await.map_err(Error::from)?;
    }
    drop(systemstore);
    txn.commit().await?;

    tracing::warn!(
        count = orphaned.len(),
        entries = ?samples,
        "Removed collection version index entries with no matching definitions"
    );
    Ok(orphaned.len())
}

/// Load a single collection version by its version ID.
///
/// # Arguments
///
/// * `systemstore` - The systemstore namespace view
/// * `version_id` - The specific version ID to load
///
/// # Returns
///
/// The collection version if found, None otherwise.
pub async fn get_collection_by_version_id(
    systemstore: &NamespaceView,
    version_id: &str,
) -> Result<Option<CollectionVersion>> {
    let collection_key = CollectionKey::new(version_id);
    match systemstore.get(&collection_key.bytes()).await {
        Ok(Some(json)) => {
            let mut collection: CollectionVersion = serde_json::from_slice(&json).map_err(|e| {
                Error::collection_schema_json(
                    format!("failed to deserialize collection version '{}'", version_id),
                    e,
                )
            })?;
            crate::collection::populate_collection_root_id(systemstore, &mut collection).await?;
            Ok(Some(collection))
        }
        Ok(None) => Ok(None),
        Err(e) => Err(Error::from(e)),
    }
}
