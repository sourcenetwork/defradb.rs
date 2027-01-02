//! Shared collection loading utilities.
//!
//! This module provides common functions for loading collections from the SystemStore,
//! used by both DbDocFetcher and DbDocMutator.

use std::sync::Arc;

use datastore::NamespaceView;
use schema::CollectionVersion;
use storage::corekv::{IterOptions, Key};
use storage::keys::systemstore::{CollectionKey, CollectionNameKey};
use tracing::{error, warn};

use crate::collection::{populate_collection_root_id, Collection};
use crate::index::IndexManager;
use crate::read::lensed::generation_cache::GenerationCache;
use crate::txn::DbTxn;

/// Compare schema fields without cloning both definitions just to ignore
/// indexes. Indexes may change while preserving a collection version ID, but
/// all other persisted definition data must match the prepared schema. Keep
/// this list aligned with `CollectionVersion` when adding schema fields.
pub(crate) fn same_schema_except_indexes(
    left: &CollectionVersion,
    right: &CollectionVersion,
) -> bool {
    let CollectionVersion {
        name: left_name,
        version_id: left_version_id,
        collection_id: left_collection_id,
        collection_set: left_collection_set,
        query: left_query,
        previous_version: left_previous_version,
        fields: left_fields,
        indexes: _,
        encrypted_indexes: left_encrypted_indexes,
        fulltext_indexes: left_fulltext_indexes,
        policy: left_policy,
        policy_cid: left_policy_cid,
        governance_root: left_governance_root,
        is_active: left_is_active,
        view_storage: left_view_storage,
        view_head_merge: left_view_head_merge,
        view_source_retention: left_view_source_retention,
        downsample_interval: left_downsample_interval,
        downsample_time_field: left_downsample_time_field,
        downsample_retention: left_downsample_retention,
        downsample_source: left_downsample_source,
        retention_max_depth: left_retention_max_depth,
        is_dagless: left_is_dagless,
        is_branchable: left_is_branchable,
        is_embedded_only: left_is_embedded_only,
        is_placeholder: left_is_placeholder,
        vector_embeddings: left_vector_embeddings,
        vector_embedding_defaults: left_vector_embedding_defaults,
        chunked_fields: left_chunked_fields,
        chunk_of: left_chunk_of,
        embedding_generation: left_embedding_generation,
        root_id: left_root_id,
    } = left;
    let CollectionVersion {
        name: right_name,
        version_id: right_version_id,
        collection_id: right_collection_id,
        collection_set: right_collection_set,
        query: right_query,
        previous_version: right_previous_version,
        fields: right_fields,
        indexes: _,
        encrypted_indexes: right_encrypted_indexes,
        fulltext_indexes: right_fulltext_indexes,
        policy: right_policy,
        policy_cid: right_policy_cid,
        governance_root: right_governance_root,
        is_active: right_is_active,
        view_storage: right_view_storage,
        view_head_merge: right_view_head_merge,
        view_source_retention: right_view_source_retention,
        downsample_interval: right_downsample_interval,
        downsample_time_field: right_downsample_time_field,
        downsample_retention: right_downsample_retention,
        downsample_source: right_downsample_source,
        retention_max_depth: right_retention_max_depth,
        is_dagless: right_is_dagless,
        is_branchable: right_is_branchable,
        is_embedded_only: right_is_embedded_only,
        is_placeholder: right_is_placeholder,
        vector_embeddings: right_vector_embeddings,
        vector_embedding_defaults: right_vector_embedding_defaults,
        chunked_fields: right_chunked_fields,
        chunk_of: right_chunk_of,
        embedding_generation: right_embedding_generation,
        root_id: right_root_id,
    } = right;

    left_name == right_name
        && left_version_id == right_version_id
        && left_collection_id == right_collection_id
        && left_collection_set == right_collection_set
        && left_query == right_query
        && left_previous_version == right_previous_version
        && left_fields == right_fields
        && left_encrypted_indexes == right_encrypted_indexes
        && left_fulltext_indexes == right_fulltext_indexes
        && left_policy == right_policy
        && left_policy_cid == right_policy_cid
        && left_governance_root == right_governance_root
        && left_is_active == right_is_active
        && left_view_storage == right_view_storage
        && left_view_head_merge == right_view_head_merge
        && left_view_source_retention == right_view_source_retention
        && left_downsample_interval == right_downsample_interval
        && left_downsample_time_field == right_downsample_time_field
        && left_downsample_retention == right_downsample_retention
        && left_downsample_source == right_downsample_source
        && left_retention_max_depth == right_retention_max_depth
        && left_is_dagless == right_is_dagless
        && left_is_branchable == right_is_branchable
        && left_is_embedded_only == right_is_embedded_only
        && left_is_placeholder == right_is_placeholder
        && left_vector_embeddings == right_vector_embeddings
        && left_vector_embedding_defaults == right_vector_embedding_defaults
        && left_chunked_fields == right_chunked_fields
        && left_chunk_of == right_chunk_of
        && left_embedding_generation == right_embedding_generation
        && left_root_id == right_root_id
}

/// Compare persisted definitions while treating legacy `kind: None` index
/// declarations as their canonical ordered-index equivalent.
pub(crate) fn same_schema(left: &CollectionVersion, right: &CollectionVersion) -> bool {
    same_schema_except_indexes(left, right)
        && left.indexes.len() == right.indexes.len()
        && left
            .indexes
            .iter()
            .zip(&right.indexes)
            .all(|(left, right)| left.clone().normalized() == right.clone().normalized())
}

/// Load a collection for an engine-owned write attempt from that attempt's
/// snapshot. Index definitions are allowed to have changed since preparation,
/// because index creation currently preserves the collection version ID; the
/// collection fields and other schema content must still match. The active
/// mapping, definition, and action statuses are all read through this snapshot:
/// the reads of the name and the definition are what a definition change
/// committed by another transaction conflicts with.
///
/// `lens_staged` is whether the transaction has changed definitions of its own
/// that the reuse of `expected` cannot show, a lens among them.
pub(crate) async fn load_collection_for_write_attempt(
    systemstore: &NamespaceView,
    name: &str,
    expected: &Collection,
    lens_staged: bool,
) -> crate::error::Result<Collection> {
    let collection = load_collection_from_systemstore_impl(systemstore, name, Some(expected))
        .await
        .map_err(|error| crate::error::Error::Other(error.to_string()))?
        .ok_or_else(|| crate::error::Error::CollectionNotFound(name.to_string()))?;
    let collection = if lens_staged {
        with_fresh_lens(systemstore, collection).await
    } else {
        collection
    };
    if collection.version_id() != expected.version_id() {
        return Err(crate::error::Error::CollectionNotFound(name.to_string()));
    }
    if expected.schema() != collection.schema()
        && !same_schema_except_indexes(expected.schema(), collection.schema())
    {
        return Err(crate::error::Error::Other(format!(
            "collection schema changed during write preparation for '{}'",
            collection.name()
        )));
    }
    Ok(collection)
}

/// `collection` with its lens reading taken again from the stored versions.
///
/// A handle reused from the cache keeps the reading it was published with.
/// A lens that joined an earlier version in this transaction since leaves the
/// bytes of the handle's own version as they were, so a reuse cannot show it.
/// Only a collection with a `CodesOnly` index acts on the reading, and "yes" is
/// never taken back.
async fn with_fresh_lens(systemstore: &NamespaceView, collection: Collection) -> Collection {
    if !collection.lens_reading_may_be_stale() {
        return collection;
    }
    let lensed = crate::collection::lens_in_history(systemstore, collection.schema()).await;
    collection.with_lens_in_history(lensed)
}

/// Load a collection from the systemstore by name.
///
/// This is a standalone async function that doesn't hold any locks,
/// allowing it to be called outside the mutex lock scope.
///
/// Storage layout uses two-step lookup:
/// - `/collection/name/{name}` contains the version_id string
/// - `/collection/id/{version_id}` contains the full JSON schema
///
/// Returns `Ok(Some(collection))` if found, `Ok(None)` if not found,
/// or an error if storage/deserialization fails.
pub async fn load_collection_from_systemstore(
    systemstore: &NamespaceView,
    name: &str,
) -> crate::Result<Option<Collection>> {
    load_collection_from_systemstore_query(systemstore, name)
        .await
        .map_err(crate::Error::QueryBoundary)
}
pub(crate) async fn load_collection_from_systemstore_query(
    systemstore: &NamespaceView,
    name: &str,
) -> query::error::Result<Option<Collection>> {
    load_collection_from_systemstore_impl(systemstore, name, None).await
}

/// The names of the collections `txn` stores an active definition for, in
/// name order.
pub(crate) async fn collection_names_in(txn: &DbTxn) -> crate::Result<Vec<String>> {
    let prefix = CollectionNameKey::name_prefix();
    let systemstore = txn.systemstore()?;
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix.clone()))
        .await
        .map_err(crate::Error::from)?;
    let mut names = Vec::new();
    while let Some(pair) = iter.next().await.map_err(crate::Error::Storage)? {
        let name = pair
            .key
            .strip_prefix(prefix.as_slice())
            .unwrap_or(pair.key.as_slice());
        names.push(String::from_utf8(name.to_vec()).map_err(|error| {
            crate::Error::text_decode("collection key contains invalid UTF-8", error)
        })?);
    }
    iter.close().await.map_err(crate::Error::Storage)?;
    names.sort();
    Ok(names)
}

/// Load a collection's query-side schema by name from `systemstore`.
///
/// Performs every systemstore read (`CollectionNameKey`, `CollectionKey`,
/// `CollectionID`, and `IndexStatuses`) through the transaction so SSI
/// validation and uncommitted in-transaction changes are preserved. When the
/// persisted definition bytes and short ID match `expected`, reuses
/// `expected`'s prebuilt query schema `Arc` without JSON decoding, definition
/// wire serialization, or index-vector clones.
pub(crate) async fn load_query_schema_from_systemstore(
    systemstore: &NamespaceView,
    name: &str,
    expected: Option<&Collection>,
) -> query::error::Result<Option<Arc<CollectionVersion>>> {
    let name_key = CollectionNameKey::new(name);
    let Some(data) = systemstore
        .get(&name_key.bytes())
        .await
        .map_err(query_exec_error)?
    else {
        return Ok(None);
    };
    let version_id = match std::str::from_utf8(&data) {
        Ok(vid) if !vid.starts_with('{') => vid.to_string(),
        _ => {
            let mut schema: CollectionVersion =
                serde_json::from_slice(&data).map_err(query_exec_error)?;
            populate_collection_root_id(systemstore, &mut schema)
                .await
                .map_err(query_exec_error)?;
            let statuses = crate::collection::IndexStatuses::load_for(systemstore, &schema)
                .await
                .map_err(query_exec_error)?;
            return Ok(Some(Collection::query_schema_with_index_actions(
                schema,
                &statuses,
                systemstore.crdts(),
            )));
        }
    };

    let collection_key = CollectionKey::new(&version_id);
    let Some(data) = systemstore
        .get(&collection_key.bytes())
        .await
        .map_err(query_exec_error)?
    else {
        return Ok(None);
    };
    decode_query_schema_definition(systemstore, &version_id, &data, expected)
        .await
        .map(Some)
}

/// Load a collection version's query-side schema by ID from `systemstore`.
pub(crate) async fn load_query_schema_by_version_id(
    systemstore: &NamespaceView,
    version_id: &str,
    expected: Option<&Collection>,
) -> query::error::Result<Option<Arc<CollectionVersion>>> {
    let collection_key = CollectionKey::new(version_id);
    let Some(data) = systemstore
        .get(&collection_key.bytes())
        .await
        .map_err(query_exec_error)?
    else {
        return Ok(None);
    };
    decode_query_schema_definition(systemstore, version_id, &data, expected)
        .await
        .map(Some)
}

async fn decode_query_schema_definition(
    systemstore: &NamespaceView,
    version_id: &str,
    data: &[u8],
    expected: Option<&Collection>,
) -> query::error::Result<Arc<CollectionVersion>> {
    if let Some(expected) = expected {
        if wire_matches_expected(expected, version_id, data) {
            let root_id = crate::collection::load_persisted_collection_short_id(
                systemstore,
                &expected.schema().collection_id,
            )
            .await
            .map_err(query_exec_error)?;
            if root_id == Some(expected.schema().root_id) {
                let statuses =
                    crate::collection::IndexStatuses::load_for(systemstore, expected.schema())
                        .await
                        .map_err(query_exec_error)?;
                return Ok(expected.query_schema_with_index_actions_reusing(&statuses));
            }
        }
    }

    let mut schema: CollectionVersion = serde_json::from_slice(data).map_err(query_exec_error)?;
    populate_collection_root_id(systemstore, &mut schema)
        .await
        .map_err(query_exec_error)?;
    let statuses = crate::collection::IndexStatuses::load_for(systemstore, &schema)
        .await
        .map_err(query_exec_error)?;
    Ok(Collection::query_schema_with_index_actions(
        schema,
        &statuses,
        systemstore.crdts(),
    ))
}

fn query_exec_error<E>(error: E) -> query::error::QueryError
where
    E: std::fmt::Display,
{
    query::error::QueryError::execution(error.to_string())
}

async fn load_collection_from_systemstore_impl(
    systemstore: &NamespaceView,
    name: &str,
    expected: Option<&Collection>,
) -> query::error::Result<Option<Collection>> {
    // Step 1: Get version_id from /collection/name/{name}
    let name_key = CollectionNameKey::new(name);

    let version_id = match systemstore.get(&name_key.bytes()).await.map_err(|e| {
        error!(
            error = ?e,
            collection_name = %name,
            "Storage error while loading collection name mapping"
        );
        query::error::QueryError::execution(format!("storage error: {}", e))
    })? {
        Some(data) if data.starts_with(b"{") => {
            let mut schema = serde_json::from_slice(&data)
                .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
            populate_collection_root_id(systemstore, &mut schema)
                .await
                .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
            return Collection::load_index_actions(schema, systemstore)
                .await
                .map(Some)
                .map_err(|error| query::error::QueryError::execution(error.to_string()));
        }
        Some(data) => String::from_utf8(data.into()).map_err(|e| {
            error!(
                error = ?e,
                collection_name = %name,
                "Invalid UTF-8 in version_id for collection"
            );
            query::error::QueryError::execution(format!(
                "invalid version_id encoding for collection '{}': {}",
                name, e
            ))
        })?,
        None => return Ok(None),
    };

    load_collection_by_version_id(systemstore, name, &version_id, expected).await
}

/// A pin carries the planner's schema, which omits dynamic full-text indexes.
/// A transaction's other cached handles may also lack index statuses. Read
/// the full definition and statuses at the snapshot that holds the postings.
pub(crate) async fn load_collection_for_fulltext(
    txn: &DbTxn,
    systemstore: &NamespaceView,
    name: &str,
) -> query::error::Result<Collection> {
    let collection = if let Some(pin) = txn.pinned_collection(name) {
        let expected = txn.shared_collection_by_version_id(pin.version_id());
        load_collection_by_version_id(systemstore, name, pin.version_id(), expected.as_ref())
            .await?
    } else {
        let expected = txn.shared_collection(name);
        load_collection_from_systemstore_impl(systemstore, name, expected.as_ref()).await?
    };
    collection.ok_or_else(|| query::error::QueryError::collection_not_found(name))
}

async fn load_collection_by_version_id(
    systemstore: &NamespaceView,
    name: &str,
    version_id: &str,
    expected: Option<&Collection>,
) -> query::error::Result<Option<Collection>> {
    let collection_key = CollectionKey::new(version_id);

    match systemstore
        .get(&collection_key.bytes())
        .await
        .map_err(|e| {
            error!(
                error = ?e,
                collection_name = %name,
                version_id = %version_id,
                "Storage error while loading collection definition"
            );
            query::error::QueryError::execution(format!("storage error: {}", e))
        })? {
        Some(data) => {
            if let Some(expected) = expected {
                if wire_matches_expected(expected, version_id, &data) {
                    let root_id = crate::collection::load_persisted_collection_short_id(
                        systemstore,
                        &expected.schema().collection_id,
                    )
                    .await
                    .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
                    if root_id == Some(expected.schema().root_id) {
                        let statuses = crate::collection::IndexStatuses::load_for(
                            systemstore,
                            expected.schema(),
                        )
                        .await
                        .map_err(|e| {
                            query::error::QueryError::execution(format!(
                                "failed to load index actions for collection '{}': {}",
                                name, e
                            ))
                        })?;
                        return Ok(Some(Collection::with_index_actions_reusing_schema(
                            expected, &statuses,
                        )));
                    }
                }
            }

            let mut schema: CollectionVersion = serde_json::from_slice(&data).map_err(|e| {
                error!(
                    error = ?e,
                    collection_name = %name,
                    version_id = %version_id,
                    "Failed to deserialize schema for collection"
                );
                query::error::QueryError::execution(format!(
                    "failed to deserialize schema for collection '{}': {}",
                    name, e
                ))
            })?;

            populate_collection_root_id(systemstore, &mut schema)
                .await
                .map_err(|e| {
                    query::error::QueryError::execution(format!(
                        "failed to load persisted root_id for collection '{}': {}",
                        name, e
                    ))
                })?;

            let statuses = crate::collection::IndexStatuses::load_for(systemstore, &schema)
                .await
                .map_err(|e| {
                    query::error::QueryError::execution(format!(
                        "failed to load index actions for collection '{}': {}",
                        name, e
                    ))
                })?;

            let lensed = crate::collection::lens_in_history(systemstore, &schema).await;
            Ok(Some(
                Collection::with_index_actions(schema, &statuses, systemstore.crdts().clone())
                    .with_lens_in_history(lensed),
            ))
        }
        None => {
            warn!(
                collection_name = %name,
                version_id = %version_id,
                "Collection schema definition not found"
            );
            Ok(None)
        }
    }
}

fn wire_matches_expected(expected: &Collection, version_id: &str, persisted_wire: &[u8]) -> bool {
    expected.schema().root_id > 0
        && version_id == expected.version_id()
        && expected.definition_wire() == Some(persisted_wire)
}

pub(crate) fn exact_schema_wire_matches(
    expected: &Collection,
    version_id: &str,
    persisted_wire: &[u8],
    persisted_root_id: Option<u32>,
) -> bool {
    wire_matches_expected(expected, version_id, persisted_wire)
        && persisted_root_id == Some(expected.schema().root_id)
}

/// Get a collection by name with lazy loading from the SystemStore.
///
/// This function checks the transaction's cache first. On cache miss, it loads
/// the collection from the SystemStore and adds it to the cache.
///
/// Returns the collection, datastore, and systemstore (for DocID <-> short-ID
/// resolution) for document operations.
pub async fn get_collection_with_lazy_load(
    txn: &DbTxn,
    collection_name: &str,
) -> crate::Result<(Collection, NamespaceView, NamespaceView)> {
    get_collection_with_lazy_load_query(txn, collection_name)
        .await
        .map_err(crate::Error::QueryBoundary)
}
pub(crate) async fn get_collection_with_lazy_load_query(
    txn: &DbTxn,
    collection_name: &str,
) -> query::error::Result<(Collection, NamespaceView, NamespaceView)> {
    let systemstore = txn.systemstore().map_err(|e| {
        query::error::QueryError::execution(format!(
            "failed to get systemstore for collection '{}': {}",
            collection_name, e
        ))
    })?;
    let datastore = txn.datastore().map_err(|e| {
        query::error::QueryError::execution(format!(
            "failed to get datastore for collection '{}': {}",
            collection_name, e
        ))
    })?;
    let collection = query_collection(txn, &systemstore, collection_name)
        .await?
        .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;
    Ok((collection, datastore, systemstore))
}

pub(crate) async fn query_collection(
    txn: &DbTxn,
    systemstore: &NamespaceView,
    collection_name: &str,
) -> query::error::Result<Option<Collection>> {
    let mut loaded = LoadedCollections::default();
    let collection =
        query_collection_unpublished(txn, systemstore, collection_name, &mut loaded).await?;
    loaded.publish();
    Ok(collection)
}

/// The collections a read-only transaction loaded and has yet to share with
/// the ones after it. Sharing copies the database's cache, so a caller that
/// loads many collections shares them together.
#[derive(Default)]
pub(crate) struct LoadedCollections<'txn> {
    /// Where the transaction may share, and the committed schema version its
    /// snapshot sees, both as its loads found them.
    kept: Option<(u64, &'txn GenerationCache<Collection>)>,
    loaded: Vec<(String, Arc<Collection>)>,
}

impl<'txn> LoadedCollections<'txn> {
    fn add(
        &mut self,
        kept: (u64, &'txn GenerationCache<Collection>),
        name: &str,
        collection: Collection,
    ) {
        self.kept = Some(kept);
        self.loaded.push((name.to_owned(), Arc::new(collection)));
    }

    /// Shares them, in one copy of the database's cache.
    pub(crate) fn publish(self) {
        if let Some((version, kept)) = self.kept {
            kept.publish_all(version, &self.loaded);
        }
    }
}

/// [`query_collection`], leaving a collection it loaded in `loaded` for the
/// caller to publish.
pub(crate) async fn query_collection_unpublished<'txn>(
    txn: &'txn DbTxn,
    systemstore: &NamespaceView,
    collection_name: &str,
    loaded: &mut LoadedCollections<'txn>,
) -> query::error::Result<Option<Collection>> {
    if let Some(collection) = txn.cached_collection(collection_name) {
        return Ok(Some(collection));
    }
    let committed = txn
        .committed_collections()
        .await
        .map_err(query_exec_error)?;
    if let Some((version, kept)) = committed {
        if let Some(collection) = kept.get(version, collection_name) {
            let collection = Collection::clone(&collection);
            txn.cache_collection_named(collection_name, collection.clone());
            return Ok(Some(collection));
        }
    }
    // Cache miss: load from SystemStore. A definition byte-equal to the
    // database's committed handle reuses that handle's decoded schema and
    // part-ID map instead of parsing them again. A load that is kept comes
    // from the snapshot alone: that handle follows this process's commits a
    // step late, and one kept from it would stay late.
    let shared = match committed {
        Some(_) => None,
        None => txn.shared_collection(collection_name),
    };
    let collection =
        load_collection_from_systemstore_impl(systemstore, collection_name, shared.as_ref())
            .await?;
    let collection = match collection {
        Some(collection)
            if collection.lens_reading_may_be_stale() && txn.has_staged_definitions() =>
        {
            Some(with_fresh_lens(systemstore, collection).await)
        }
        other => other,
    };
    if let Some(collection) = &collection {
        // Under the name this lookup was for, never the definition's own:
        // a placeholder rename leaves them different, and caching under the
        // definition's name would answer a later lookup of that name with
        // this collection.
        txn.cache_collection_named(collection_name, collection.clone());
        if let Some(committed) = committed {
            loaded.add(committed, collection_name, collection.clone());
        }
    }
    Ok(collection)
}

/// Get a collection by name with lazy loading and create an IndexManager.
///
/// This function is similar to `get_collection_with_lazy_load` but also creates
/// an IndexManager for the collection, which is needed for document mutations
/// that maintain index consistency (unique constraints, etc.).
///
/// Returns the collection, datastore, systemstore, and IndexManager for
/// document operations.
pub async fn get_collection_with_index_manager(
    txn: &DbTxn,
    collection_name: &str,
) -> crate::Result<(Collection, NamespaceView, NamespaceView, IndexManager)> {
    get_collection_with_index_manager_query(txn, collection_name)
        .await
        .map_err(crate::Error::QueryBoundary)
}
pub(crate) async fn get_collection_with_index_manager_query(
    txn: &DbTxn,
    collection_name: &str,
) -> query::error::Result<(Collection, NamespaceView, NamespaceView, IndexManager)> {
    let (collection, datastore, systemstore) =
        get_collection_with_lazy_load_query(txn, collection_name).await?;

    // Mutation turns can pin a query schema, whose index list omits
    // unfinished builds. Resolve the pinned version, not the active name,
    // before deciding which indexes this write must maintain.
    let collection = if txn.pinned_collection(collection_name).is_some() {
        let schema = crate::definition::loader::get_collection_by_version_id(
            &systemstore,
            collection.version_id(),
        )
        .await
        .map_err(|error| crate::error::storage_query_error(error, "load pinned collection"))?
        .ok_or_else(|| {
            query_exec_error(crate::Error::CollectionNotFound(collection_name.to_owned()))
        })?;
        Collection::load_index_actions(schema, &systemstore)
            .await
            .map_err(|error| {
                crate::error::storage_query_error(error, "load pinned index actions")
            })?
    } else {
        collection
    };

    // Create an IndexManager from the collection schema, sharing the
    // database's DiskANN quantizers so a write does not rebuild one.
    let short_id = collection.resolved_root_id();
    let index_manager = IndexManager::from_indexes(
        short_id,
        collection.schema(),
        collection.write_indexes(),
        collection.crdts(),
    )
    .map_err(|e| {
        query::error::QueryError::execution(format!(
            "failed to create index manager for collection '{}': {}",
            collection_name, e
        ))
    })?
    .over_collection(&collection)
    .with_vector_caches(txn.vector_codes())
    .with_drains(txn.owed_requests());

    Ok((collection, datastore, systemstore, index_manager))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{exact_schema_wire_matches, same_schema_except_indexes};
    use crate::collection::Collection;
    use schema::{CollectionVersion, IndexDescription};

    #[test]
    fn schema_comparison_allows_index_drift_but_rejects_other_changes() {
        let left = CollectionVersion::new("users", "version", "collection", vec![]);
        let mut right = left.clone();
        right.indexes.push(IndexDescription::new("by_name"));
        assert!(same_schema_except_indexes(&left, &right));

        right.is_branchable = true;
        assert!(!same_schema_except_indexes(&left, &right));
    }

    #[test]
    fn exact_definition_fast_path_requires_schema_and_runtime_root_match() {
        let mut schema = CollectionVersion::new("users", "version", "collection", vec![]);
        schema.root_id = 17;
        let expected = Collection::new(schema.clone(), crdt::Crdts::default());
        let wire = serde_json::to_vec(&schema).unwrap();

        assert!(exact_schema_wire_matches(
            &expected,
            "version",
            &wire,
            Some(17)
        ));
        assert!(!exact_schema_wire_matches(
            &expected,
            "version",
            &wire,
            Some(18)
        ));
        assert!(!exact_schema_wire_matches(
            &expected, "version", &wire, None
        ));

        schema.is_branchable = true;
        let stale_schema_wire = serde_json::to_vec(&schema).unwrap();
        assert!(!exact_schema_wire_matches(
            &expected,
            "version",
            &stale_schema_wire,
            Some(17)
        ));
        schema.is_branchable = false;
        schema.indexes.push(IndexDescription::new("by_name"));
        assert!(!exact_schema_wire_matches(
            &expected,
            "version",
            &serde_json::to_vec(&schema).unwrap(),
            Some(17)
        ));
        assert!(same_schema_except_indexes(expected.schema(), &schema));
    }

    /// The question whether a lens is in a collection's history is only asked
    /// for one whose index sets `CodesOnly`: loading any other collection reads
    /// no version history.
    #[test]
    fn only_a_collection_with_a_codes_only_index_reads_its_lens_history() {
        workers::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let db = Arc::new(
                crate::DB::new(storage::RegolithStore::open(dir.path()).unwrap()).unwrap(),
            );
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Plain {
                    embedding: [Float32!] @index(name: "by_embedding", vector: {dimensions: 8, diskann: {}})
                }
                type Codes {
                    embedding: [Float32!] @index(name: "by_embedding", vector: {dimensions: 8, diskann: {codesOnly: true}})
                }"#,
            )
            .await
            .unwrap();
            db.close().await.unwrap();
            drop(db);

            let db = Arc::new(
                crate::DB::new(storage::RegolithStore::open(dir.path()).unwrap()).unwrap(),
            );
            db.load_collections().await.unwrap();
            let plain = db.get_collection("Plain").unwrap().unwrap();
            let codes = db.get_collection("Codes").unwrap().unwrap();
            assert!(
                !plain.stored_values_are_indexed() && !plain.lens_reading_may_be_stale(),
                "a collection with no CodesOnly index was asked about its history"
            );
            assert!(
                codes.stored_values_are_indexed(),
                "a CodesOnly collection's history was read"
            );
        })
        .unwrap()
    }

    /// A version history that cannot be read does not stop the collection
    /// loading, and does not disable reading its nodes' vectors from the
    /// documents: it is taken to hold a lens, so a writer keeps vectors in the
    /// nodes it writes, and a node written without one is still filled in.
    #[test]
    fn an_unreadable_version_history_is_a_lens_and_documents_are_still_read() {
        workers::block_on(async {
            let (db, stale, _) = stale_handle_and_lens().await;
            let first = {
                let txn = db.new_txn(true).await.unwrap();
                let systemstore = txn.systemstore().unwrap();
                let versions = crate::definition::loader::get_collections_by_collection_id_known(
                    &systemstore,
                    &stale.schema().collection_id,
                    None,
                )
                .await
                .unwrap();
                drop(systemstore);
                txn.force_discard().unwrap();
                versions
                    .into_iter()
                    .find(|version| version.previous_version.is_none())
                    .expect("the first version")
                    .version_id
            };
            let txn = db.new_txn(false).await.unwrap();
            txn.systemstore()
                .unwrap()
                .set(
                    &storage::corekv::Key::bytes(&super::CollectionKey::new(&first)),
                    b"not a definition",
                )
                .await
                .unwrap();
            txn.commit().await.unwrap();

            let txn = db.new_txn(true).await.unwrap();
            let systemstore = txn.systemstore().unwrap();
            let lensed = crate::collection::lens_in_history(&systemstore, stale.schema()).await;
            let loaded = Collection::load_index_actions(stale.schema().clone(), &systemstore).await;
            drop(systemstore);
            txn.force_discard().unwrap();
            assert_eq!(lensed, Some(true));
            let loaded = loaded.expect("an unreadable history does not fail the load");
            assert!(!loaded.stored_values_are_indexed());
            let index = loaded.schema().indexes.first().unwrap();
            assert!(
                crate::index::vector::documents::VectorField::on(&loaded, index).is_some(),
                "the documents are still where a node with no vector reads it from"
            );
        })
        .unwrap()
    }

    /// A database of a DiskANN collection with three versions, a handle read
    /// at the third, and the lens from the first to the second, not yet set.
    async fn stale_handle_and_lens() -> (Arc<crate::DB>, Collection, lens::LensConfig) {
        let db = Arc::new(crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
        let context = defra_core::RequestContext::ambient();
        db.add_collection(
            &context,
            r#"type Embeddings {
                embedding: [Float32!] @index(name: "by_embedding", vector: {dimensions: 8, diskann: {metric: COSINE, codesOnly: true}})
            }"#,
        )
        .await
        .unwrap();
        let first = db
            .get_collection("Embeddings")
            .unwrap()
            .unwrap()
            .version_id()
            .to_string();
        for field in ["a", "b"] {
            db.patch_collection(
                &context,
                &format!(
                    r#"[{{"op":"add","path":"/Embeddings/Fields/-","value":{{"Name":"{field}","Kind":"Int"}}}}]"#
                ),
                None,
            )
            .await
            .unwrap();
        }
        let stale = db.get_collection("Embeddings").unwrap().unwrap();
        assert!(stale.stored_values_are_indexed());
        let txn = db.new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let versions = crate::definition::loader::get_collections_by_collection_id_known(
            &systemstore,
            &stale.schema().collection_id,
            None,
        )
        .await
        .unwrap();
        drop(systemstore);
        txn.force_discard().unwrap();
        let second = versions
            .into_iter()
            .find(|version| {
                version
                    .previous_version
                    .as_ref()
                    .is_some_and(|source| source.source_collection_id == first)
            })
            .expect("the version after the first")
            .version_id;
        let config = lens::LensConfig::new(
            &first,
            &second,
            lens::LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
        );
        (db, stale, config)
    }

    /// A lens that committed on an earlier version since a write attempt's
    /// handle was read reaches the attempt through the database's handle.
    #[test]
    fn a_write_attempt_over_a_stale_handle_reads_a_committed_lens() {
        workers::block_on(async {
            let (db, stale, config) = stale_handle_and_lens().await;
            db.set_migration(config, None).await.unwrap();

            let txn = db.new_txn(false).await.unwrap();
            let reloaded = txn
                .load_collection_for_write_attempt("Embeddings", &stale)
                .await
                .unwrap();
            assert!(
                !reloaded.stored_values_are_indexed(),
                "the attempt kept a reading taken before the lens"
            );
            txn.force_discard().unwrap();
        })
        .unwrap()
    }

    /// A lens a caller stages with `set_migration_in_txn` and commits itself
    /// reaches the committed collections' flag too, as `set_migration`'s does,
    /// or a trained CodesOnly index would go on writing nodes without a vector
    /// for a collection whose history now holds a lens.
    #[test]
    fn a_lens_a_caller_stages_in_a_transaction_and_commits_is_noted_on_the_cache() {
        workers::block_on(async {
            let (db, stale, config) = stale_handle_and_lens().await;
            let txn = db.new_txn(false).await.unwrap();
            db.set_migration_in_txn(&txn, config, None).await.unwrap();
            txn.commit().await.unwrap();

            let txn = db.new_txn(false).await.unwrap();
            let reloaded = txn
                .load_collection_for_write_attempt("Embeddings", &stale)
                .await
                .unwrap();
            assert!(
                !reloaded.stored_values_are_indexed(),
                "the attempt kept a reading taken before a committed lens"
            );
            txn.force_discard().unwrap();
        })
        .unwrap()
    }

    /// A lens the transaction itself configured on an earlier version is on no
    /// cached handle yet, so the attempt reads it from the stored versions.
    #[test]
    fn a_write_attempt_over_a_stale_handle_reads_its_transactions_lens() {
        workers::block_on(async {
            let (db, stale, config) = stale_handle_and_lens().await;
            let mut txn = db.new_txn(false).await.unwrap();
            txn.make_explicit();
            db.set_migration_in_txn(&txn, config, None).await.unwrap();

            let reloaded = txn
                .load_collection_for_write_attempt("Embeddings", &stale)
                .await
                .unwrap();
            assert!(
                !reloaded.stored_values_are_indexed(),
                "the attempt kept a reading taken before the transaction's lens"
            );
            txn.force_discard().unwrap();
        })
        .unwrap()
    }

    /// A handle the transaction cached before it configured a lens is not the
    /// one its next lookup answers.
    #[test]
    fn a_lens_a_transaction_configures_drops_the_handles_it_cached() {
        workers::block_on(async {
            let (db, stale, config) = stale_handle_and_lens().await;
            let mut txn = db.new_txn(false).await.unwrap();
            txn.make_explicit();
            let cached = txn
                .load_collection_for_write_attempt("Embeddings", &stale)
                .await
                .unwrap();
            assert!(cached.stored_values_are_indexed());
            db.set_migration_in_txn(&txn, config, None).await.unwrap();

            let systemstore = txn.systemstore().unwrap();
            let looked_up = super::query_collection(&txn, &systemstore, "Embeddings")
                .await
                .unwrap()
                .unwrap();
            assert!(
                !looked_up.stored_values_are_indexed(),
                "the lookup answered the handle cached before the lens"
            );
            drop(systemstore);
            txn.force_discard().unwrap();
        })
        .unwrap()
    }

    /// An explicit transaction's writes load their index manager here, so it
    /// must share the database's DiskANN quantizers as autocommit writes do.
    #[test]
    fn a_loaded_index_manager_shares_the_database_vector_caches() {
        workers::block_on(async {
            let db = Arc::new(crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Embeddings {
                    embedding: [Float32!] @index(name: "by_embedding", vector: {dimensions: 8, diskann: {metric: COSINE, codesOnly: true}})
                }"#,
            )
            .await
            .unwrap();
            let before = db.vector_codes().len();
            let mut txn = db.new_txn(false).await.unwrap();
            txn.make_explicit();
            super::get_collection_with_index_manager_query(&txn, "Embeddings")
                .await
                .unwrap();
            assert_eq!(
                db.vector_codes().len(),
                before + 1,
                "the manager's DiskANN index took its cache from the database"
            );
            txn.force_discard().unwrap();
        })
        .unwrap()
    }
}
