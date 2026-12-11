//! Lensed auto-committing document fetcher.
//!
//! This fetcher combines auto-commit transaction management with lens migrations.
//! Registered lenses transform returned values; reads never persist those transformations.

mod fetch;
pub mod migration;
mod migration_cache;
mod probe;
mod scan;
pub mod stream;
mod vector;

use bytes::Bytes;
use std::sync::Arc;

use async_trait::async_trait;
use document::Document;
use query::fetcher::CommitsQueryOptions;
use query::function_fields::FunctionFields;
use query::planner::index_selection::IndexScanParams;
use query::runner::{DocFetcher, FetchByIdsResult};
use rapidhash::RapidHashSet;
use storage::corekv::Store;

use crate::database::DB;

use migration_cache::{MigrationCache, MigrationsPresent};

/// Document fetcher that auto-commits and applies lens migrations.
///
/// Combines the auto-commit behavior of AutoCommitFetcher with lens
/// migration support from LensedDocFetcher.
pub struct LensedAutoCommitFetcher<S>
where
    S: Store,
{
    db: Arc<DB<S>>,
    /// Migration contexts keyed by `"{collection_id}:{version_id}"`, as one
    /// snapshot per committed migration-graph generation.
    migration_cache: Arc<MigrationCache>,
    /// Whether a collection has any lens migration, keyed by
    /// `"{collection_id}:{version_id}"`, as one snapshot per committed schema
    /// version: the check a raw stream makes on its own snapshot.
    migrations_present: Arc<MigrationsPresent>,
    index_dedup_limit: usize,
    /// The function fields the documents it returns carry: those of the
    /// request it reads for, none for a fetcher no request scoped.
    function_fields: FunctionFields,
}

impl<S> LensedAutoCommitFetcher<S>
where
    S: Store,
{
    /// Create a new lensed auto-committing fetcher.
    pub fn new(db: Arc<DB<S>>) -> Self {
        Self {
            db,
            migration_cache: Arc::default(),
            migrations_present: Arc::default(),
            index_dedup_limit: crate::read::sagax_raw::MAX_INDEX_DEDUP_IDS,
            function_fields: FunctionFields::None,
        }
    }

    /// Cap the distinct documents a raw index scan tracks before the query
    /// is handed to the general engine.
    pub fn with_index_dedup_limit(mut self, limit: usize) -> Self {
        self.index_dedup_limit = limit;
        self
    }

    /// Build a lightweight fetcher for use by a `DocStream` that outlives a
    /// single `&self` call. `migration_cache` starts fresh rather than
    /// shared: it is pure memoization (`load_migration_context` recomputes on
    /// a miss), so a cold cache costs nothing correctness-wise.
    pub(super) fn clone_for_stream(&self) -> Self {
        Self {
            db: self.db.clone(),
            migration_cache: Arc::default(),
            migrations_present: Arc::default(),
            index_dedup_limit: self.index_dedup_limit,
            function_fields: self.function_fields.clone(),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<S> DocFetcher for LensedAutoCommitFetcher<S>
where
    S: Store + 'static,
{
    fn computing<'a>(&'a self, fields: &FunctionFields) -> Option<Box<dyn DocFetcher + 'a>> {
        Some(Box::new(Self {
            db: self.db.clone(),
            migration_cache: self.migration_cache.clone(),
            migrations_present: self.migrations_present.clone(),
            index_dedup_limit: self.index_dedup_limit,
            function_fields: fields.clone(),
        }))
    }

    async fn compute_function_fields(
        &self,
        collection_name: &str,
        document: Document,
    ) -> query::error::Result<Document> {
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|error| query::error::QueryError::execution(format!("db error: {error}")))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;
        crate::read::lensed::functions::apply_function_fields_authorized(
            document,
            collection.schema(),
            self.db.lens_store(),
            &self.function_fields,
        )
        .await
    }

    async fn get_document_updates(
        &self,
        options: &query::fetcher::DocumentUpdateOptions,
        reader: &query::fetcher::DocumentReader<'_>,
    ) -> query::error::Result<query::fetcher::DocumentUpdatePage> {
        let txn = self
            .db
            .new_txn(true)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        let result = crate::event::updates::read(Some(&self.db), &txn, options, reader)
            .await
            .map_err(crate::event::updates::query_error);
        let _ = txn.discard();
        result
    }

    async fn get_document_arrivals(
        &self,
        options: &query::fetcher::DocumentArrivalOptions,
        reader: &query::fetcher::DocumentReader<'_>,
    ) -> query::error::Result<query::fetcher::DocumentArrivalPage> {
        let txn = self
            .db
            .new_txn(true)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        let result = crate::event::arrivals::read(Some(&self.db), &txn, options, reader)
            .await
            .map_err(crate::event::updates::query_error);
        let _ = txn.discard();
        result
    }

    async fn get_json_conflicts(
        &self,
        options: &query::fetcher::JsonConflictOptions,
    ) -> query::error::Result<Vec<query::fetcher::JsonConflict>> {
        let txn = self
            .db
            .new_txn(true)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        let result = crate::read::json_conflicts::read(&txn, options)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()));
        let _ = txn.discard();
        result
    }

    async fn get_all(&self, collection_name: &str) -> query::error::Result<Vec<Document>> {
        self.get_all_impl(collection_name).await
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> query::error::Result<Vec<(Document, bool)>> {
        self.get_all_with_deleted_impl(collection_name, show_deleted)
            .await
    }

    async fn estimate_document_scan(
        &self,
        collection_name: &str,
        show_deleted: bool,
        cap: u64,
    ) -> query::error::Result<Option<u64>> {
        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;
        let result = async {
            let (collection, datastore, _) =
                crate::collection::loader::get_collection_with_lazy_load_query(
                    &txn,
                    collection_name,
                )
                .await?;
            collection
                .count_documents_with_datastore(&datastore, show_deleted, cap)
                .await
                .map(Some)
                .map_err(|e| crate::error::storage_query_error(e, "storage error"))
        }
        .await;
        let _ = txn.discard();
        result
    }

    async fn is_collection_cid(&self, cid: &str) -> query::error::Result<Option<bool>> {
        self.db
            .read_lent(|txn| async move {
                crate::read::versioned::VersionedFetcher::new(txn)
                    .is_collection_cid(cid)
                    .await
            })
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!("failed to create txn: {}", e))
            })?
            .map(Some)
            .map_err(|e| query::error::QueryError::execution(e.to_string()))
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn query::doc_stream::DocStream>> {
        self.stream_all_with_deleted_impl(collection_name, show_deleted)
            .await
    }

    async fn stream_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        show_deleted: bool,
    ) -> query::error::Result<Option<Box<dyn query::doc_stream::DocStream>>> {
        self.stream_index_scan_impl(collection_name, params, show_deleted)
            .await
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn query::doc_stream::DocStream>> {
        self.stream_by_doc_short_ids_impl(collection_name, doc_short_ids, show_deleted)
            .await
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<FetchByIdsResult> {
        self.get_by_ids_impl(collection_name, doc_ids).await
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> query::error::Result<Vec<Document>> {
        self.get_by_field_value_impl(collection_name, field_name, value)
            .await
    }

    async fn get_commits(
        &self,
        options: &CommitsQueryOptions,
    ) -> query::error::Result<Vec<document::CommitRow>> {
        self.get_commits_impl(options).await
    }

    async fn get_by_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> query::error::Result<query::fetcher::IndexScanResult> {
        self.get_by_index_scan_impl(collection_name, params).await
    }

    async fn get_by_index_prefix_with_values(
        &self,
        collection_name: &str,
        index_name: &str,
        prefix_values: &[document::NormalValue],
    ) -> query::error::Result<Option<Vec<query::fetcher::IndexScanEntry>>> {
        self.get_by_index_prefix_with_values_impl(collection_name, index_name, prefix_values)
            .await
    }

    fn supports_index_queries(&self) -> bool {
        true
    }

    async fn index_prefix_entries(
        &self,
        collection_name: &str,
        index_name: &str,
        prefixes: &[Vec<document::NormalValue>],
    ) -> query::error::Result<Option<Vec<Vec<query::fetcher::IndexEntryValues>>>> {
        self.index_prefix_entries_impl(collection_name, index_name, prefixes)
            .await
    }

    async fn index_entries_outside(
        &self,
        collection_name: &str,
        index_name: &str,
        known: &RapidHashSet<u64>,
        limit: usize,
    ) -> query::error::Result<Option<Vec<query::fetcher::IndexEntryValues>>> {
        self.index_entries_outside_impl(collection_name, index_name, known, limit)
            .await
    }

    async fn estimate_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        cap: u64,
    ) -> query::error::Result<Option<u64>> {
        self.estimate_index_scan_inner(collection_name, params, cap)
            .await
    }

    async fn vector_search(
        &self,
        collection_name: &str,
        index_id: u32,
        query_vector: &[f64],
        k: usize,
        effort: Option<usize>,
    ) -> query::error::Result<query::fetcher::VectorCandidates> {
        self.vector_search_impl(collection_name, index_id, query_vector, k, effort)
            .await
    }

    fn supports_vector_search(&self) -> bool {
        true
    }

    async fn get_document_at_cid(
        &self,
        cid: &str,
        expected_doc_id: Option<&str>,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        caller_identity: Option<&identity::Did>,
    ) -> query::error::Result<Document> {
        self.get_document_at_cid_impl(cid, expected_doc_id, collection, caller_identity)
            .await
    }

    async fn get_document_at_anchor(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        doc_id: &str,
        anchor: query::fetcher::HistoricalAnchor<'_>,
        reader: Option<&identity::Did>,
    ) -> query::error::Result<query::fetcher::AnchoredDocument> {
        let kms = self.db.kms();
        let anchored = self
            .db
            .read_lent(|txn| async move {
                crate::read::versioned::VersionedFetcher::with_kms(Some(txn), kms, reader.cloned())
                    .get_document_at_anchor(collection, doc_id, anchor)
                    .await
            })
            .await
            .map_err(crate::event::updates::query_error)?
            .map_err(crate::event::updates::query_error)?;
        // The document at an anchor is read from history, which stores only
        // stored fields: a request that selects a function field of it needs
        // it computed here, as `get_document_at_cid` does.
        match anchored {
            query::fetcher::AnchoredDocument::At(document) => {
                let document = crate::read::lensed::functions::apply_function_fields_authorized(
                    *document,
                    collection,
                    self.db.lens_store(),
                    &self.function_fields,
                )
                .await?;
                Ok(query::fetcher::AnchoredDocument::At(Box::new(document)))
            }
            other => Ok(other),
        }
    }

    async fn get_documents_at_cid(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        cid: &str,
        expected_doc_id: Option<&str>,
        caller_identity: Option<&identity::Did>,
    ) -> query::error::Result<Vec<Document>> {
        self.get_documents_at_cid_impl(collection, cid, expected_doc_id, caller_identity)
            .await
    }

    async fn search_fulltext_scored(
        &self,
        collection_name: &str,
        field_name: &str,
        query: &str,
    ) -> query::error::Result<rapidhash::RapidHashMap<String, f64>> {
        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;
        let (collection, datastore, _) =
            crate::collection::loader::get_collection_with_lazy_load_query(&txn, collection_name)
                .await?;

        let short_id = collection.resolved_root_id();
        let index_manager = crate::index::IndexManager::from_indexes(
            short_id,
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|e| {
            query::error::QueryError::execution(format!("failed to create index manager: {}", e))
        })?;

        let idx_name = collection.fulltext_index_for_query(field_name)?;
        let ft_index = index_manager
            .get_index(&idx_name)
            .and_then(|idx| idx.as_fulltext())
            .ok_or_else(|| {
                query::error::QueryError::execution(format!(
                    "fulltext index for field '{}' not found on collection '{}'",
                    field_name, collection_name
                ))
            })?;

        let result = match ft_index.search_scored(&datastore, query).await {
            Ok(scores) => match txn.systemstore() {
                Ok(systemstore) => crate::docid::map::resolve_doc_id_scores(&systemstore, scores)
                    .await
                    .map_err(|e| {
                        query::error::QueryError::execution(format!(
                            "doc ID resolution error: {}",
                            e
                        ))
                    }),
                Err(e) => Err(query::error::QueryError::execution(format!(
                    "failed to get systemstore: {}",
                    e
                ))),
            },
            Err(e) => Err(query::error::QueryError::execution(format!(
                "fulltext search error: {}",
                e
            ))),
        };

        let _ = txn.discard();
        result
    }

    async fn get_view_cache_items(&self, collection_id: u32) -> query::error::Result<Vec<Bytes>> {
        self.get_view_cache_items_impl(collection_id).await
    }

    /// Read at node access control's own snapshot, for a write's preparation
    /// only: each attempt of the write decides the bypass again in its own
    /// transaction and checks every document it touches there.
    async fn dac_bypass(&self, identity: &identity::Did) -> query::error::Result<bool> {
        // With NAC off every permission reads as held, and Go does not let
        // that bypass DAC.
        let Some(nac) = self.db.nac_manager() else {
            return Ok(false);
        };
        if !nac.is_enabled().await {
            return Ok(false);
        }
        nac.check_permission(identity, acp::nac::NodePermission::DacBypass)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn open_raw_collection_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::RawDocStream>>> {
        let Some(scope) = crate::read::sagax_raw::AutocommitScope::begin(
            &self.db,
            collection_name,
            expected_version_id,
        )
        .await?
        else {
            return Ok(None);
        };
        if crate::read::lensed::functions::declares_function_field(scope.collection().schema()) {
            scope.discard();
            return Ok(None);
        }
        let schema_version = match scope.schema_version().await {
            Ok(version) => version,
            Err(err) => {
                scope.discard();
                return Err(err);
            }
        };
        match self
            .has_migrations_in_systemstore(scope.systemstore(), scope.collection(), schema_version)
            .await
        {
            Ok(false) => {}
            Ok(true) => {
                scope.discard();
                return Ok(None);
            }
            Err(err) => {
                scope.discard();
                return Err(err);
            }
        }
        scope
            .collection_stream(show_deleted, need_doc_id, limit_hint)
            .await
    }

    async fn open_raw_index_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        params: &IndexScanParams,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::RawDocStream>>> {
        let Some(scope) = crate::read::sagax_raw::AutocommitScope::begin(
            &self.db,
            collection_name,
            expected_version_id,
        )
        .await?
        else {
            return Ok(None);
        };
        if crate::read::lensed::functions::declares_function_field(scope.collection().schema()) {
            scope.discard();
            return Ok(None);
        }
        let schema_version = match scope.schema_version().await {
            Ok(version) => version,
            Err(err) => {
                scope.discard();
                return Err(err);
            }
        };
        match self
            .has_migrations_in_systemstore(scope.systemstore(), scope.collection(), schema_version)
            .await
        {
            Ok(false) => {}
            Ok(true) => {
                scope.discard();
                return Ok(None);
            }
            Err(err) => {
                scope.discard();
                return Err(err);
            }
        }
        scope
            .index_stream(
                params,
                crate::read::sagax_raw::RawIndexStreamOpts {
                    show_deleted,
                    need_doc_id,
                    limit_hint,
                    lens_store: Some(self.db.lens_store()),
                    check_owed: true,
                    dedup_limit: self.index_dedup_limit,
                },
            )
            .await
    }
}
