/// Collection struct for DefraDB matching Go's internal/db/collection.go.
///
/// A Collection represents a set of documents that share the same schema.
/// It provides CRUD operations for documents.
///
/// # Transaction Semantics
///
/// Methods that perform both document storage and index updates (e.g., `create_with_indexes`,
/// `update_with_indexes`, `delete_with_indexes`) are NOT atomic within a single operation.
/// If the document write succeeds but the index update fails, the caller MUST discard the
/// transaction (do not commit) to maintain consistency. The underlying transaction will
/// roll back both operations when discarded.
use crate::error::{Error, Result};
use crate::index::IndexManager;
use datastore::NamespaceView;
use document::{DocID, Document, NormalValue};
use schema::{
    legacy_collection_short_id, CollectionVersion, FieldKind, IndexDescription, ScalarArrayKind,
    ScalarKind,
};
use std::sync::Arc;
use storage::corekv::{IterOptions, Key};
use storage::keys::doc_id_index::encode_doc_short_id;
use storage::keys::systemstore::CollectionID;

pub mod acp;
pub mod cache;
pub mod create_gate;
mod crud;
mod encrypted_index;
pub(crate) mod epoch;
mod index;
pub(crate) mod index_status;
pub mod loader;
pub mod map;
pub mod name;
pub(crate) mod ops;
mod series;
pub(crate) mod views;

#[cfg(test)]
mod schema_version_tests;
pub use encrypted_index::EncryptedIndexError;
pub use map::{Cached, CollectionMap};
pub(crate) mod provider;
pub mod retriever;
mod roots;
pub(crate) use roots::CollectionRoots;
pub mod snapshot;
pub mod stream;
mod truncator;
mod unchanged;
pub mod validation;

pub(crate) use index_status::IndexStatuses;
pub use truncator::DbCollectionTruncator;

/// Derive the legacy short ID from a collection_id string.
///
/// This is retained only for compatibility with older metadata and tests. Store-backed code
/// should resolve or require the persisted `root_id` instead.
#[deprecated(note = "use persisted collection root IDs instead")]
pub fn collection_short_id(collection_id: &str) -> u32 {
    legacy_collection_short_id(collection_id)
}

/// Load the persisted short ID for a collection if one exists.
pub async fn load_persisted_collection_short_id(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<Option<u32>> {
    let short_id_key = CollectionID::new(collection_id);
    let Some(short_id_bytes) = systemstore
        .get(&short_id_key.bytes())
        .await
        .map_err(Error::from)?
    else {
        return Ok(None);
    };

    let Ok(short_id_str) = String::from_utf8(short_id_bytes.to_vec()) else {
        return Ok(None);
    };

    Ok(short_id_str.parse::<u32>().ok())
}

/// The collection a persisted root ID was given to. The mapping is stored by
/// collection, so this reads every one; only a cache miss needs it.
pub(crate) async fn collection_id_of_root(
    systemstore: &NamespaceView,
    root_id: u32,
) -> Result<Option<String>> {
    let prefix = CollectionID::short_id_prefix();
    let mut mappings = systemstore
        .iterator(IterOptions::new().with_prefix(prefix.clone()))
        .await?;
    let wanted = root_id.to_string();
    let mut found = None;
    while let Some(pair) = mappings.next().await.map_err(Error::Storage)? {
        if pair.value[..] == *wanted.as_bytes() {
            let id = pair
                .key
                .strip_prefix(prefix.as_slice())
                .ok_or_else(|| Error::Other("invalid collection short ID key".into()))?;
            found = Some(
                std::str::from_utf8(id)
                    .map_err(|error| Error::Other(format!("invalid collection ID: {error}")))?
                    .to_owned(),
            );
            break;
        }
    }
    mappings.close().await.map_err(Error::Storage)?;
    Ok(found)
}

/// Load the persisted root ID for a collection, returning an error if the mapping is missing.
pub async fn require_persisted_collection_short_id(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<u32> {
    load_persisted_collection_short_id(systemstore, collection_id)
        .await?
        .ok_or_else(|| {
            Error::Other(format!(
                "missing persisted collection root_id for collection_id '{}'",
                collection_id
            ))
        })
}

/// Populate a deserialized collection schema with its persisted root ID.
pub async fn populate_collection_root_id(
    systemstore: &NamespaceView,
    schema: &mut CollectionVersion,
) -> Result<()> {
    if schema.root_id == 0 {
        schema.root_id =
            require_persisted_collection_short_id(systemstore, &schema.collection_id).await?;
    }
    Ok(())
}

/// Shared by collection reads, truncation and definition removal.
fn document_prefix(collection_id: &str) -> Vec<u8> {
    let prefix = storage::keys::DOC_KEY_PREFIX;
    let mut key = Vec::with_capacity(prefix.len() + collection_id.len() + 1);
    key.extend_from_slice(prefix);
    key.extend_from_slice(collection_id.as_bytes());
    key.push(b'/');
    key
}

/// Key prefix for per-document schema versions in datastore.
pub(super) const VERSION_KEY_PREFIX: &[u8] = b"/v/";

/// Older stores used Go's DeletedObjectMarker for both kinds of deletion.
pub(super) const LEGACY_DELETED_MARKER: u8 = 0x01;
/// Truncate committed the marker but has not yet removed the indexes.
pub(super) const TRUNCATE_MARKER: u8 = 0x02;
/// Index cleanup committed, including a peer finishing a truncate without
/// publishing a delete block. Visibility depends only on marker presence.
pub(super) const DELETED_MARKER: u8 = 0x03;

/// A collection of documents with a shared schema.
#[derive(Debug, Clone)]
pub struct Collection {
    /// The collection schema definition.
    def: Arc<CollectionVersion>,
    /// A canonical serialized definition captured once when this immutable
    /// collection is built. It is only a fast-path hint: snapshot readers must
    /// still fetch the persisted value and require an exact byte match.
    definition_wire: Option<Arc<[u8]>>,
    /// The indexes writers maintain.
    write_indexes: Arc<[IndexDescription]>,
    /// The indexes a rebuild fills: those writers maintain, and the unique
    /// index the owed reindex's last rebuild could not fill.
    rebuilt_indexes: Arc<[IndexDescription]>,
    /// The indexes that were built and that no action is changing.
    built_indexes: Arc<[IndexDescription]>,
    /// A reindex is owed, so no index answers queries ([`index_status`]).
    reindex_owed: bool,
    failed_rebuild: Option<u32>,
    /// `def` with the queryable index set substituted, built once here
    /// because a `Collection` never changes after construction. Query-side
    /// callers take a pointer clone of this instead of deep-copying the
    /// definition on every lookup.
    query_schema: Arc<CollectionVersion>,
    /// This version's decoded part-ID map, shared with every handle built
    /// from the same definition (see `parts`).
    part_id_snapshot: Arc<parts::PartIdSnapshot>,
    /// The CRDT types of the node the collection belongs to: each field's
    /// writes, merges and reads go through its type.
    crdts: crdt::Crdts,
    /// Whether any version of this collection's history was reached through a
    /// lens transform, as the loader read it. `None` until it is known, and a
    /// reader of stored document bytes must treat that as "yes": a migrated
    /// value need not be the stored one.
    lens_in_history: Option<bool>,
}

/// Whether any version of `def`'s collection came through a lens transform,
/// for a collection loaded without one of those in hand.
///
/// Reads every stored version rather than `def`'s own link: a plain patch on a
/// lensed version carries no transform itself ([`Collection::stored_values_are_indexed`]).
///
/// `None` when nothing is read: no index of `def` is `CodesOnly`, so no writer
/// asks, and a collection pays nothing for the question. When the stored
/// versions cannot be read, as a node with an unreadable history entry still
/// loads its collections, a lens is taken to be there: the safe answer, which
/// keeps vectors in the nodes, and one no later reading takes back.
pub(crate) async fn lens_in_history(
    systemstore: &datastore::NamespaceView,
    def: &CollectionVersion,
) -> Option<bool> {
    if !def.has_codes_only_index() {
        return None;
    }
    let versions = match crate::definition::loader::get_collections_by_collection_id_known(
        systemstore,
        &def.collection_id,
        None,
    )
    .await
    {
        Ok(versions) => versions,
        Err(error) => {
            tracing::warn!(
                collection_id = %def.collection_id,
                %error,
                "could not read the version history for lens transforms; \
                 the collection keeps its vectors in its index nodes"
            );
            return Some(true);
        }
    };
    Some(versions.iter().any(|version| {
        version
            .previous_version
            .as_ref()
            .is_some_and(|source| source.transform.is_some())
    }))
}

/// What two readings of "has a lens in its history" say together. A lens never
/// leaves a collection's history, so a reading taken before one joined must
/// not replace one taken after: a publication from a transaction that began
/// earlier keeps what the cache already knows. A side that was not read says
/// nothing; one that could not be read is a lens ([`lens_in_history`]).
fn lens_flags_joined(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), _) | (_, Some(false)) => Some(false),
        (None, None) => None,
    }
}

/// The indexes of `built_indexes` that answer queries.
fn queryable(built_indexes: &[IndexDescription], reindex_owed: bool) -> &[IndexDescription] {
    if reindex_owed {
        &[]
    } else {
        built_indexes
    }
}

/// The definition the query planner sees. BM25 finds full-text indexes
/// through its fetcher, and fields of unregistered CRDT types are hidden.
fn query_schema_of(
    def: &Arc<CollectionVersion>,
    queryable_indexes: &[IndexDescription],
    crdts: &crdt::Crdts,
) -> Arc<CollectionVersion> {
    let lacks = |field: &schema::FieldDescription| crdts.is_unregistered(field.crdt_type);
    if def.indexes == queryable_indexes
        && queryable_indexes
            .iter()
            .all(|index| index.fulltext().is_none())
        && !def.fields.iter().any(lacks)
    {
        return Arc::clone(def);
    }
    let mut schema = def.as_ref().clone();
    schema.indexes = queryable_indexes
        .iter()
        .filter(|index| index.fulltext().is_none())
        .cloned()
        .collect();
    schema.fields.retain(|field| !lacks(field));
    Arc::new(schema)
}

/// `rebuilt` without `failed`, the index writers stop maintaining.
fn maintained(rebuilt: &[IndexDescription], failed: Option<u32>) -> Arc<[IndexDescription]> {
    rebuilt
        .iter()
        .filter(|index| failed != Some(index.id))
        .cloned()
        .collect()
}

fn serialize_definition_hint(def: &CollectionVersion) -> Option<Arc<[u8]>> {
    serde_json::to_vec(def).ok().map(Arc::from)
}

impl Collection {
    /// `def` with the index statuses its transaction reads. A publication
    /// takes the statuses of indexes already in the cache at its ordered
    /// commit callback, so this snapshot supplies only indexes the cache has
    /// not seen and the reindex marker this transaction read.
    pub(crate) async fn load_index_actions(
        def: CollectionVersion,
        systemstore: &datastore::NamespaceView,
    ) -> crate::error::Result<Self> {
        let lensed = lens_in_history(systemstore, &def).await;
        let statuses = IndexStatuses::load_for(systemstore, &def).await?;
        Ok(
            Self::with_index_actions(def, &statuses, systemstore.crdts().clone())
                .with_lens_in_history(lensed),
        )
    }

    /// Create a new collection with the given schema definition, on a node
    /// with `crdts`.
    pub fn new(def: CollectionVersion, crdts: crdt::Crdts) -> Self {
        let def = Arc::new(def);
        let definition_wire = serialize_definition_hint(&def);
        let indexes: Arc<[IndexDescription]> = def.indexes.clone().into();
        let query_schema = query_schema_of(&def, &indexes, &crdts);
        Self {
            def,
            definition_wire,
            write_indexes: Arc::clone(&indexes),
            rebuilt_indexes: Arc::clone(&indexes),
            built_indexes: indexes,
            reindex_owed: false,
            failed_rebuild: None,
            query_schema,
            part_id_snapshot: Arc::default(),
            crdts,
            lens_in_history: None,
        }
    }

    pub(crate) fn with_index_actions(
        def: CollectionVersion,
        statuses: &IndexStatuses,
        crdts: crdt::Crdts,
    ) -> Self {
        let def = Arc::new(def);
        let definition_wire = serialize_definition_hint(&def);
        Self::with_index_actions_and_wire(def, definition_wire, Arc::default(), statuses, crdts)
    }

    /// `def` with `statuses`, keeping no serialized definition: for a handle
    /// that is only compared, never loaded through.
    pub(crate) fn with_index_actions_unwired(
        def: CollectionVersion,
        statuses: &IndexStatuses,
        crdts: crdt::Crdts,
    ) -> Self {
        Self::with_index_actions_and_wire(Arc::new(def), None, Arc::default(), statuses, crdts)
    }

    /// The query-side schema for `def` under `statuses`, without building a
    /// full `Collection` or serializing a definition wire hint.
    pub(crate) fn query_schema_with_index_actions(
        def: CollectionVersion,
        statuses: &IndexStatuses,
        crdts: &crdt::Crdts,
    ) -> Arc<CollectionVersion> {
        let def = Arc::new(def);
        if statuses.reindex_owed() {
            return query_schema_of(&def, &[], crdts);
        }
        let built_indexes: Vec<IndexDescription> = def
            .indexes
            .iter()
            .filter(|index| statuses.is_built(index))
            .cloned()
            .collect();
        query_schema_of(&def, &built_indexes, crdts)
    }

    /// This collection's query-side schema under fresh `statuses`, sharing the
    /// prebuilt `Arc<CollectionVersion>` with no index-vector allocations when
    /// the queryable index set matches.
    pub(crate) fn query_schema_with_index_actions_reusing(
        &self,
        statuses: &IndexStatuses,
    ) -> Arc<CollectionVersion> {
        if statuses.reindex_owed() {
            if self.queryable_indexes().is_empty() {
                return Arc::clone(&self.query_schema);
            }
            return query_schema_of(&self.def, &[], &self.crdts);
        }
        if self
            .def
            .indexes
            .iter()
            .filter(|index| statuses.is_built(index))
            .eq(self.queryable_indexes().iter())
        {
            return Arc::clone(&self.query_schema);
        }
        let built_indexes: Vec<IndexDescription> = self
            .def
            .indexes
            .iter()
            .filter(|index| statuses.is_built(index))
            .cloned()
            .collect();
        query_schema_of(&self.def, &built_indexes, &self.crdts)
    }

    /// `expected`'s definition with fresh index statuses. The definition is
    /// the same version, so its decoded part-ID map is shared as well; when the
    /// queryable index set also matches, the prebuilt query schema is shared.
    pub(crate) fn with_index_actions_reusing_schema(
        expected: &Self,
        statuses: &IndexStatuses,
    ) -> Self {
        Self::build_with_index_actions(
            Arc::clone(&expected.def),
            expected.definition_wire.clone(),
            Arc::clone(&expected.part_id_snapshot),
            statuses,
            expected.crdts.clone(),
            Some((expected.queryable_indexes(), &expected.query_schema)),
        )
        .with_lens_in_history(expected.lens_in_history)
    }

    fn with_index_actions_and_wire(
        def: Arc<CollectionVersion>,
        definition_wire: Option<Arc<[u8]>>,
        part_id_snapshot: Arc<parts::PartIdSnapshot>,
        statuses: &IndexStatuses,
        crdts: crdt::Crdts,
    ) -> Self {
        Self::build_with_index_actions(
            def,
            definition_wire,
            part_id_snapshot,
            statuses,
            crdts,
            None,
        )
    }

    fn build_with_index_actions(
        def: Arc<CollectionVersion>,
        definition_wire: Option<Arc<[u8]>>,
        part_id_snapshot: Arc<parts::PartIdSnapshot>,
        statuses: &IndexStatuses,
        crdts: crdt::Crdts,
        reusable_query_schema: Option<(&[IndexDescription], &Arc<CollectionVersion>)>,
    ) -> Self {
        let write_indexes: Arc<[IndexDescription]> = def
            .indexes
            .iter()
            .filter(|index| statuses.takes_writes(index))
            .cloned()
            .collect();
        let rebuilt_indexes: Arc<[IndexDescription]> = def
            .indexes
            .iter()
            .filter(|index| statuses.rebuilds(index))
            .cloned()
            .collect();
        let built_indexes: Arc<[IndexDescription]> = def
            .indexes
            .iter()
            .filter(|index| statuses.is_built(index))
            .cloned()
            .collect();
        let reindex_owed = statuses.reindex_owed();
        let queryable_indexes = queryable(&built_indexes, reindex_owed);
        let query_schema = match reusable_query_schema {
            Some((expected_queryable, expected_schema))
                if expected_queryable == queryable_indexes =>
            {
                Arc::clone(expected_schema)
            }
            _ => query_schema_of(&def, queryable_indexes, &crdts),
        };
        Self {
            def,
            definition_wire,
            write_indexes,
            rebuilt_indexes,
            built_indexes,
            reindex_owed,
            failed_rebuild: statuses.failed_rebuild(),
            query_schema,
            part_id_snapshot,
            crdts,
            lens_in_history: None,
        }
    }

    /// The CRDT types of the node the collection belongs to.
    pub fn crdts(&self) -> &crdt::Crdts {
        &self.crdts
    }

    /// Says whether any version of this collection's history came through a
    /// lens transform: what decides whether an index may read its vectors from
    /// the stored documents rather than keep them in its nodes.
    pub(crate) fn with_lens_in_history(mut self, lensed: Option<bool>) -> Self {
        self.lens_in_history = lensed;
        self
    }

    /// `with_lens_in_history` for a reading joined from the cache's: a
    /// collection no `CodesOnly` index of which asks keeps only a lens, which
    /// a later index will find again when it reads the history.
    fn with_lens_in_history_of(self, joined: Option<bool>) -> Self {
        let joined = if self.def.has_codes_only_index() {
            joined
        } else {
            joined.filter(|lensed| *lensed)
        };
        self.with_lens_in_history(joined)
    }

    /// This collection with its lens reading joined with `other`'s, as the
    /// cache joins them when it publishes.
    pub(crate) fn joined_lens_reading(self, other: &Collection) -> Self {
        if !self.def.has_codes_only_index() {
            return self;
        }
        let joined = lens_flags_joined(self.lens_in_history, other.lens_in_history);
        self.with_lens_in_history(joined)
    }

    /// Whether this collection's lens reading is one a writer acts on and may
    /// have been overtaken: an index of it is `CodesOnly`, and no lens is
    /// known to be in its history. Any other collection has nothing to read.
    pub(crate) fn lens_reading_may_be_stale(&self) -> bool {
        self.lens_in_history != Some(true) && self.def.has_codes_only_index()
    }

    /// Whether every stored document value is the value the collection's
    /// indexes were built from.
    ///
    /// False when any version of the history came through a lens transform: a
    /// migrated document is indexed as migrated, and is not always written
    /// back, so its stored bytes can differ from what the index recorded.
    /// False too until the history is known, so a collection built off a
    /// version that has a previous one keeps its vectors in its indexes'
    /// nodes rather than read the wrong ones.
    ///
    /// What it decides is whether an index over this collection may *write* a
    /// node without its vector: in a write after training, or in the training
    /// pass, which drops the vector of every node, those a reindex wrote from
    /// migrated values included. Reading a node that holds none is always
    /// allowed.
    pub fn stored_values_are_indexed(&self) -> bool {
        self.lens_in_history == Some(false)
    }

    /// This collection with a reindex owed or settled, and writers no longer
    /// maintaining `failed_rebuild`, the unique index the owed reindex's last
    /// rebuild could not fill: as the cache publishes it when the owed record
    /// commits or is cleared.
    pub(crate) fn with_reindex_owed(
        &self,
        reindex_owed: bool,
        failed_rebuild: Option<u32>,
    ) -> Self {
        Self {
            reindex_owed,
            failed_rebuild,
            write_indexes: maintained(&self.rebuilt_indexes, failed_rebuild),
            query_schema: query_schema_of(
                &self.def,
                queryable(&self.built_indexes, reindex_owed),
                &self.crdts,
            ),
            ..self.clone()
        }
    }

    /// This definition with index statuses current at its commit callback.
    /// `changes` carries only the statuses this transaction changed; every
    /// other index keeps the status already in the cache, or this snapshot's
    /// status when the cache has not seen that index. A version switch takes
    /// its index list from the incoming definition.
    pub(crate) fn with_current_index_actions(
        &self,
        current: Option<&Self>,
        changes: &[(u32, Option<defra_core::ActionStatus>)],
    ) -> Self {
        let mut def = self.schema().clone();
        if let Some(current) = current.filter(|cached| cached.version_id() == self.version_id()) {
            def.indexes = current.schema().indexes.clone();
            for (index_id, _) in changes {
                if let Some(index) = self
                    .schema()
                    .indexes
                    .iter()
                    .find(|index| index.id == *index_id)
                {
                    match def.indexes.iter_mut().find(|index| index.id == *index_id) {
                        Some(current) => *current = index.clone(),
                        None => def.indexes.push(index.clone()),
                    }
                } else {
                    def.indexes.retain(|index| index.id != *index_id);
                }
            }
        }
        let def = Arc::new(def);
        let definition_wire = serialize_definition_hint(&def);
        let mut actions = rapidhash::RapidHashMap::default();
        for index in &def.indexes {
            let change = changes
                .iter()
                .find_map(|(id, status)| (*id == index.id).then_some(status));
            let status = match change {
                Some(status) => *status,
                None => current
                    .filter(|collection| {
                        collection
                            .schema()
                            .indexes
                            .iter()
                            .any(|cached| cached.id == index.id)
                    })
                    .unwrap_or(self)
                    .index_action_status(index.id),
            };
            if let Some(status) = status {
                actions.insert(index.id, status);
            }
        }
        let statuses = IndexStatuses::from_parts(actions, self.reindex_owed, self.failed_rebuild);
        Self::with_index_actions_and_wire(
            def,
            definition_wire,
            Arc::clone(&self.part_id_snapshot),
            &statuses,
            self.crdts.clone(),
        )
        .with_lens_in_history_of(current.map_or(self.lens_in_history, |collection| {
            lens_flags_joined(self.lens_in_history, collection.lens_in_history)
        }))
    }

    fn index_action_status(&self, index_id: u32) -> Option<defra_core::ActionStatus> {
        if self.built_indexes.iter().any(|index| index.id == index_id) {
            None
        } else if self
            .rebuilt_indexes
            .iter()
            .any(|index| index.id == index_id)
        {
            Some(defra_core::ActionStatus::IN_PROGRESS)
        } else {
            Some(defra_core::ActionStatus::ERRORED)
        }
    }

    /// Whether `other` has the same indexes taking writes and built: what a
    /// writer checks its cached definition against. An owed reindex does not
    /// count, since it changes only which indexes answer queries.
    pub(crate) fn same_index_statuses(&self, other: &Self) -> bool {
        let normalize = |indexes: &[IndexDescription]| {
            indexes
                .iter()
                .cloned()
                .map(IndexDescription::normalized)
                .collect::<Vec<_>>()
        };
        normalize(&self.write_indexes) == normalize(&other.write_indexes)
            && normalize(&self.built_indexes) == normalize(&other.built_indexes)
    }

    /// Get the collection name.
    pub fn name(&self) -> &str {
        &self.def.name
    }

    /// Get the collection ID.
    pub fn collection_id(&self) -> &str {
        &self.def.collection_id
    }

    /// Get the collection version ID (content hash of this schema version).
    ///
    /// Go uses `VersionID()` for the `collectionVersionID` field in CRDT delta blocks.
    pub fn version_id(&self) -> &str {
        &self.def.version_id
    }

    /// Get the collection schema.
    pub fn schema(&self) -> &CollectionVersion {
        &self.def
    }

    /// The collection definition, shared without copying.
    pub fn schema_arc(&self) -> Arc<CollectionVersion> {
        self.def.clone()
    }

    pub(crate) fn definition_wire(&self) -> Option<&[u8]> {
        self.definition_wire.as_deref()
    }

    /// Get the storage prefix ID used for indexes, heads, and view cache keys.
    pub fn resolved_root_id(&self) -> u32 {
        self.def.resolved_root_id()
    }

    /// Get all indexes defined on this collection.
    pub fn get_indexes(&self) -> &[IndexDescription] {
        &self.def.indexes
    }

    pub(crate) fn write_indexes(&self) -> &[IndexDescription] {
        &self.write_indexes
    }

    /// The indexes a rebuild fills: those writers maintain, and the unique
    /// index the owed reindex's last rebuild could not fill, which it tries
    /// again.
    pub(crate) fn rebuilt_indexes(&self) -> &[IndexDescription] {
        &self.rebuilt_indexes
    }

    /// The indexes that answer queries: the built ones, none while a reindex is owed.
    pub(crate) fn queryable_indexes(&self) -> &[IndexDescription] {
        queryable(&self.built_indexes, self.reindex_owed)
    }

    /// BM25 has no scan fallback. Refuse incomplete indexes, but leave a
    /// field without a full-text declaration to the usual missing-index path.
    pub(crate) fn fulltext_index_for_query(
        &self,
        field_name: &str,
    ) -> query::error::Result<Option<storage::index::FullTextIndex>> {
        let not_ready = || query::error::QueryError::FullTextIndexNotReady {
            field: field_name.to_owned(),
            collection: self.name().to_owned(),
        };
        // Match IndexManager::from_indexes: SDL postings win a name collision
        // in a stored definition. The index creation API refuses duplicates.
        let (description, fulltext) = if let Some(ft) = self
            .def
            .fulltext_indexes
            .iter()
            .find(|ft| ft.field_name == field_name)
        {
            if self.reindex_owed {
                return Err(not_ready());
            }
            (crate::index::fulltext_index_description(ft), ft)
        } else if let Some((index, ft)) = self.get_indexes().iter().find_map(|index| {
            let ft = index.fulltext()?;
            (ft.field_name == field_name).then_some((index, ft))
        }) {
            if !self
                .queryable_indexes()
                .iter()
                .any(|built| built.id == index.id)
            {
                return Err(not_ready());
            }
            (index.clone(), ft)
        } else {
            return Ok(None);
        };
        Ok(Some(storage::index::FullTextIndex::new(
            self.resolved_root_id(),
            description,
            fulltext.clone(),
        )))
    }

    pub(crate) fn schema_for_queries(&self) -> Arc<CollectionVersion> {
        Arc::clone(&self.query_schema)
    }

    /// The collection schema, shared: what a job computing on another worker
    /// is handed.
    #[cfg(feature = "native")]
    pub(crate) fn shared_schema(&self) -> Arc<CollectionVersion> {
        Arc::clone(&self.def)
    }

    /// Check if an index exists on this collection.
    pub fn has_index(&self, name: &str) -> bool {
        self.def.indexes.iter().any(|idx| idx.name == name)
    }

    /// Get an index by name.
    pub fn get_index(&self, name: &str) -> Option<&IndexDescription> {
        self.def.indexes.iter().find(|idx| idx.name == name)
    }

    /// Record the definition and active-name mapping in the writer's read set,
    /// and return the active version ID that mapping names. Historical merge
    /// inputs may name an older version, but still validate both that
    /// definition and the current mapping against concurrent DDL.
    pub(crate) async fn validate_write_definition(
        &self,
        datastore: &NamespaceView,
        require_current: bool,
    ) -> Result<String> {
        self.validate_write_definition_read(datastore, require_current)
            .await
            .map(|(active, _)| active)
    }

    /// [`Self::validate_write_definition`], also returning the stored
    /// definition of this collection's version that the validated read
    /// returned, so a decision on it reads it once.
    pub(crate) async fn validate_write_definition_read(
        &self,
        datastore: &NamespaceView,
        require_current: bool,
    ) -> Result<(String, bytes::Bytes)> {
        use storage::corekv::Key;
        use storage::keys::systemstore::{CollectionKey, CollectionNameKey};
        let system = datastore.sibling(storage::namespace::Namespace::Systemstore);
        let active = system
            .get(&CollectionNameKey::new(self.name()).bytes())
            .await
            .map_err(Error::from)?;
        let Some(active) = active else {
            return Err(Error::CollectionNotFound(self.name().to_string()));
        };
        if require_current && active.as_ref() != self.version_id().as_bytes() {
            return Err(Error::Storage(storage::Error::TxnConflict));
        }
        let Some(definition) = system
            .get(&CollectionKey::new(self.version_id()).bytes())
            .await
            .map_err(Error::from)?
        else {
            return Err(Error::CollectionNotFound(self.name().to_string()));
        };
        let active = String::from_utf8(active.into())
            .map_err(|_| Error::CollectionNotFound(self.name().to_string()))?;
        Ok((active, definition))
    }

    /// Generate the storage key for a document blob.
    ///
    /// Keyed by the node-local doc short ID: iteration order over a
    /// collection is allocation (insertion) order, matching Go v1.0.0's
    /// short-ID-keyed datastore (#4838). Delegates to the shared key helper
    /// so the write, merge, and index layers agree on the layout (#1111).
    pub fn doc_key(&self, doc_short_id: u64) -> Vec<u8> {
        storage::keys::doc_key(&self.def.collection_id, doc_short_id)
    }

    /// Generate the storage key for a document's deletion marker.
    pub(crate) fn deleted_key(&self, doc_short_id: u64) -> Vec<u8> {
        storage::keys::deleted_doc_key(&self.def.collection_id, doc_short_id)
    }

    /// Generate the storage key for a document's schema version.
    ///
    /// The version is stored separately from the document data to enable
    /// efficient version checks without deserializing the full document.
    ///
    /// Key format: `/v/<collection_id>/<doc_short_id>` — a prefix distinct
    /// from doc blobs so blob scans never have to filter version keys.
    pub(crate) fn version_key(&self, doc_short_id: u64) -> Vec<u8> {
        let mut key = Vec::new();
        key.extend_from_slice(VERSION_KEY_PREFIX);
        key.extend_from_slice(self.def.collection_id.as_bytes());
        key.push(b'/');
        key.extend_from_slice(&encode_doc_short_id(doc_short_id));
        key
    }

    /// Key prefix of this collection's deletion markers.
    pub(crate) fn deleted_key_prefix(&self) -> Vec<u8> {
        storage::keys::deleted_doc_prefix(&self.def.collection_id)
    }

    /// Generate the key prefix for iterating collection documents.
    pub(crate) fn collection_key_prefix(&self) -> Vec<u8> {
        document_prefix(&self.def.collection_id)
    }

    /// Resolve a public DocID to this collection's doc short ID.
    ///
    /// Returns `None` for unknown documents or documents belonging to a
    /// different collection.
    pub async fn resolve_doc_short_id(
        &self,
        systemstore: &NamespaceView,
        doc_id: &DocID,
    ) -> Result<Option<u64>> {
        crate::docid::map::get_doc_short_id(
            systemstore,
            self.resolved_root_id(),
            &doc_id.to_string(),
        )
        .await
    }

    /// Resolve an input DocID or alias to its local short ID and canonical
    /// genesis-derived DocID.
    pub(crate) async fn resolve_doc_identity(
        &self,
        systemstore: &NamespaceView,
        doc_id: &DocID,
    ) -> Result<Option<(u64, DocID)>> {
        let Some(doc_short_id) = self.resolve_doc_short_id(systemstore, doc_id).await? else {
            return Ok(None);
        };
        let canonical = crate::docid::map::get_doc_id(systemstore, doc_short_id)
            .await?
            .ok_or_else(|| {
                Error::InvalidDocument(format!(
                    "document short ID {doc_short_id} has no canonical DocID"
                ))
            })?
            .parse::<DocID>()?;
        Ok(Some((doc_short_id, canonical)))
    }

    /// Resolve an input DocID or alias, returning the canonical identity.
    pub(crate) async fn require_doc_identity(
        &self,
        systemstore: &NamespaceView,
        doc_id: &DocID,
    ) -> Result<(u64, DocID)> {
        self.resolve_doc_identity(systemstore, doc_id)
            .await?
            .ok_or_else(|| Error::DocumentNotFound(doc_id.to_string()))
    }

    /// Store the schema version for a document.
    pub(crate) async fn store_version(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
    ) -> Result<()> {
        self.store_document_version(datastore, doc_short_id, &self.def.version_id)
            .await
    }

    /// Validate the version even when its value does not need rewriting.
    /// A concurrent schema transition must invalidate an old-schema writer.
    pub(crate) async fn store_document_version(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        version: &str,
    ) -> Result<()> {
        let key = self.version_key(doc_short_id);
        if datastore.get(&key).await.map_err(Error::from)?.as_deref() == Some(version.as_bytes()) {
            return Ok(());
        }
        datastore
            .set(&key, version.as_bytes())
            .await
            .map_err(Error::from)
    }

    /// Load the schema version for a document.
    pub(crate) async fn load_version(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
    ) -> Result<Option<String>> {
        let key = self.version_key(doc_short_id);

        match datastore.get(&key).await.map_err(Error::from)? {
            Some(bytes) => {
                let version = String::from_utf8(bytes.into())
                    .map_err(|e| Error::text_decode("invalid version encoding", e))?;
                Ok(Some(version))
            }
            None => Ok(None),
        }
    }

    /// Delete the schema version for a document.
    pub(crate) async fn delete_version(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
    ) -> Result<()> {
        let key = self.version_key(doc_short_id);
        datastore.delete(&key).await.map_err(Error::from)
    }
}

#[cfg(test)]
mod tests {
    use super::{Collection, CollectionMap, IndexStatuses};
    use defra_core::ActionStatus;
    use rapidhash::{HashMapExt, RapidHashMap};
    use schema::{CollectionVersion, IndexDescription};
    use std::sync::Arc;

    #[test]
    fn a_dynamic_fulltext_backfill_is_not_queryable_even_without_reindex_debt() {
        let mut schema = CollectionVersion::new("notes", "version", "collection", vec![]);
        let ft = schema::FullTextIndexDescription::new("body");
        let mut index = crate::index::fulltext_index_description(&ft);
        index.id = 1;
        schema.indexes.push(index);
        let mut actions = RapidHashMap::new();
        actions.insert(1, ActionStatus::IN_PROGRESS);
        let snapshot = Collection::with_index_actions(
            schema,
            &IndexStatuses::from_actions(actions),
            crdt::Crdts::default(),
        );

        assert!(!snapshot.reindex_owed);
        assert!(matches!(
            snapshot.fulltext_index_for_query("body"),
            Err(query::error::QueryError::FullTextIndexNotReady { field, collection })
                if field == "body" && collection == "notes"
        ));
    }

    #[test]
    fn duplicate_fulltext_declarations_read_the_sdl_postings_that_writers_maintain() {
        use storage::index::CollectionIndex;

        let mut schema = CollectionVersion::new("notes", "version", "collection", vec![]);
        let ft = schema::FullTextIndexDescription::new("body");
        let mut index = crate::index::fulltext_index_description(&ft);
        index.id = 1;
        schema.indexes.push(index);
        schema.fulltext_indexes.push(ft);
        let mut actions = RapidHashMap::new();
        actions.insert(1, ActionStatus::IN_PROGRESS);
        let snapshot = Collection::with_index_actions(
            schema,
            &IndexStatuses::from_actions(actions),
            crdt::Crdts::default(),
        );
        let manager = crate::index::IndexManager::from_indexes(
            snapshot.resolved_root_id(),
            snapshot.schema(),
            snapshot.get_indexes(),
            snapshot.crdts(),
        )
        .unwrap();
        let writer = manager
            .get_index(&crate::index::fulltext_index_name("body"))
            .unwrap();
        let reader = snapshot.fulltext_index_for_query("body").unwrap().unwrap();
        assert_eq!(reader.description().id, writer.description().id);
    }

    #[test]
    fn reused_schema_arc_gets_fresh_snapshot_index_statuses() {
        let mut schema = CollectionVersion::new("users", "version", "collection", vec![]);
        let mut index = IndexDescription::new("by_name");
        index.id = 1;
        schema.indexes.push(index);
        let expected = Collection::new(schema, crdt::Crdts::default());

        let mut actions = RapidHashMap::new();
        actions.insert(1, ActionStatus::IN_PROGRESS);
        let snapshot = Collection::with_index_actions_reusing_schema(
            &expected,
            &IndexStatuses::from_actions(actions),
        );

        assert!(Arc::ptr_eq(&expected.def, &snapshot.def));
        assert_eq!(snapshot.write_indexes().len(), 1);
        assert!(snapshot.queryable_indexes().is_empty());
    }

    #[test]
    fn an_owed_reindex_hides_every_index_from_queries_but_not_from_writes() {
        let mut schema = CollectionVersion::new("users", "version", "collection", vec![]);
        let mut index = IndexDescription::new("by_name");
        index.id = 1;
        schema.indexes.push(index);
        let settled = Collection::new(schema, crdt::Crdts::default());

        let owed = settled.with_reindex_owed(true, None);
        assert!(owed.queryable_indexes().is_empty());
        assert!(owed.schema_for_queries().indexes.is_empty());
        assert_eq!(owed.write_indexes().len(), 1);
        assert!(
            owed.same_index_statuses(&settled),
            "a writer's check is not about which indexes answer queries"
        );

        let again = owed.with_reindex_owed(false, None);
        assert_eq!(again.queryable_indexes().len(), 1);
        assert_eq!(again.schema_for_queries().indexes.len(), 1);
    }

    fn flagged(lensed: Option<bool>) -> Collection {
        let mut schema = CollectionVersion::new("users", "version", "collection", vec![]);
        let mut index = IndexDescription::new("by_embedding").with_field("embedding", false);
        index.id = 1;
        schema
            .indexes
            .push(index.as_vector(schema::VectorIndexDescription {
                algorithm: schema::VectorAlgorithm::DiskAnn,
                metric: schema::DistanceMetric::Cosine,
                dimensions: 8,
                hnsw: None,
                ivfpq: None,
                ivfflat: None,
                ssg: None,
                diskann: Some(schema::DiskAnnParams {
                    codes_only: true,
                    ..Default::default()
                }),
                maintenance: Default::default(),
                deferred: None,
            }));
        Collection::new(schema, crdt::Crdts::default()).with_lens_in_history(lensed)
    }

    /// A collection with no `CodesOnly` index is asked nothing about its
    /// history: a "no lens" it was published with is dropped, a lens is kept.
    #[test]
    fn a_collection_without_a_codes_only_index_keeps_only_a_lens() {
        let plain = |lensed| {
            let schema = CollectionVersion::new("users", "version", "collection", vec![]);
            Collection::new(schema, crdt::Crdts::default()).with_lens_in_history(lensed)
        };
        let cleared = plain(None).with_current_index_actions(Some(&plain(Some(false))), &[]);
        assert!(!cleared.stored_values_are_indexed());
        assert!(!cleared.lens_reading_may_be_stale());
        let lensed = plain(None).with_current_index_actions(Some(&plain(Some(true))), &[]);
        assert!(!lensed.stored_values_are_indexed());
        assert_eq!(lensed.lens_in_history, Some(true));
    }

    #[test]
    fn a_publication_from_an_earlier_snapshot_keeps_the_lens_the_cache_knows() {
        let cached = flagged(Some(true));
        let earlier = flagged(Some(false));
        let published = earlier.with_current_index_actions(Some(&cached), &[]);
        assert!(
            !published.stored_values_are_indexed(),
            "a lens in the cache's history is in the published collection's"
        );

        // Nothing cached: the publication's own reading stands.
        let first = earlier.with_current_index_actions(None, &[]);
        assert!(first.stored_values_are_indexed());
        // A side that was not read says nothing: the other side's reading stands.
        let unread = earlier.with_current_index_actions(Some(&flagged(None)), &[]);
        assert!(unread.stored_values_are_indexed());
        let unread = flagged(None).with_current_index_actions(Some(&cached), &[]);
        assert!(!unread.stored_values_are_indexed());
        assert!(!flagged(None)
            .with_current_index_actions(None, &[])
            .stored_values_are_indexed());
    }

    #[test]
    fn a_lens_noted_on_a_cached_collection_stops_its_writers_dropping_vectors() {
        let mut map = CollectionMap::default();
        map.put(flagged(Some(false)));
        assert!(map.by_id("collection").unwrap().stored_values_are_indexed());
        map.note_lens("collection");
        assert!(!map.by_id("collection").unwrap().stored_values_are_indexed());
        map.note_lens("another collection");
    }

    #[test]
    fn a_failed_rebuild_takes_no_writes_and_is_rebuilt() {
        let mut schema = CollectionVersion::new("users", "version", "collection", vec![]);
        for (id, name) in [(1, "by_name"), (2, "by_age")] {
            let mut index = IndexDescription::new(name);
            index.id = id;
            schema.indexes.push(index);
        }
        let settled = Collection::new(schema, crdt::Crdts::default());

        let failed = settled.with_reindex_owed(true, Some(2));
        let ids = |indexes: &[IndexDescription]| indexes.iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids(failed.write_indexes()), [1]);
        assert_eq!(ids(failed.rebuilt_indexes()), [1, 2]);
        assert!(
            !failed.same_index_statuses(&settled.with_reindex_owed(true, None)),
            "a writer's check sees the index it stopped maintaining"
        );

        let published = failed.with_current_index_actions(Some(&failed), &[(1, None)]);
        assert!(published.queryable_indexes().is_empty());
        assert_eq!(ids(published.write_indexes()), [1]);
        assert_eq!(ids(published.rebuilt_indexes()), [1, 2]);

        let retried = published.with_reindex_owed(true, None);
        assert_eq!(ids(retried.write_indexes()), [1, 2]);
    }

    #[test]
    fn reused_schema_shares_query_schema_arc_when_queryable_indexes_match() {
        let mut schema = CollectionVersion::new("users", "version", "collection", vec![]);
        let mut index = IndexDescription::new("by_name");
        index.id = 1;
        schema.indexes.push(index);
        let expected =
            Collection::new(schema, crdt::Crdts::default()).with_reindex_owed(true, None);

        let matching = Collection::with_index_actions_reusing_schema(
            &expected,
            &IndexStatuses::from_parts(RapidHashMap::new(), true, None),
        );
        assert!(Arc::ptr_eq(
            &expected.schema_for_queries(),
            &matching.schema_for_queries()
        ));

        let settled = Collection::with_index_actions_reusing_schema(
            &expected,
            &IndexStatuses::from_parts(RapidHashMap::new(), false, None),
        );
        assert!(!Arc::ptr_eq(
            &expected.schema_for_queries(),
            &settled.schema_for_queries()
        ));
        assert_eq!(settled.schema_for_queries().indexes.len(), 1);
    }
}

pub(crate) mod parts;

pub(crate) mod value;
