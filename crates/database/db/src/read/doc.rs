//! Document fetcher for transaction-scoped queries.

use async_trait::async_trait;
use bytes::Bytes;
use document::Document;
use query::fetcher::CommitsQueryOptions;
use query::planner::index_selection::IndexScanParams;
use query::runner::{DocFetcher, FetchByIdsResult};
use std::sync::Arc;
use tracing::warn;

use crate::collection::loader::{
    get_collection_with_index_manager_query, get_collection_with_lazy_load_query,
};
use crate::error::{index_read_query_error, storage_query_error};
use crate::read::commits::{CommitsFetcher, CommitsQueryOptions as DbCommitsOptions};
use crate::read::versioned::VersionedFetcher;
use crate::txn::held::Held;
use crate::txn::{DbTxn, LentTxn};

mod index_scan;

pub(crate) const INDEX_SCAN_BUDGET: u32 = 64;

/// Document fetcher that uses a database transaction.
///
/// This fetcher holds a reference to an active transaction and uses the
/// transaction's collection cache with lazy loading.
///
/// # Ownership Model
///
/// The fetcher holds a transaction lent to it ([`LentTxn`]): it and the other
/// handles of one request (a mutator, a collection provider) share the
/// transaction through `&self`, with no lock. [`take_txn`](Self::take_txn)
/// gives it back once they are gone.
///
/// # Collection Access
///
/// Collections are loaded lazily from the SystemStore on first access within
/// the transaction. Once loaded, the collection metadata is cached for the
/// duration of the transaction. Note: This provides transaction-level caching,
/// not true snapshot isolation - if collections are accessed at different times,
/// they reflect the store state at the time of first access.
pub struct DbDocFetcher {
    txn: Held,
}

impl DbDocFetcher {
    /// Create a new transaction-scoped document fetcher.
    ///
    /// Collections will be loaded lazily from the transaction's cache.
    pub fn new(txn: DbTxn) -> Self {
        Self {
            txn: Held::new(Arc::new(txn)),
        }
    }

    /// A fetcher over a transaction lent to it: whoever lent it keeps it.
    pub fn lent(txn: &LentTxn) -> Self {
        Self {
            txn: Held::borrowed(txn),
        }
    }

    /// Take the transaction out of the fetcher (for commit/discard). `None`
    /// once it was taken, or while another handle still holds it.
    pub async fn take_txn(&self) -> Option<DbTxn> {
        self.txn.take()
    }

    /// Check if the transaction has been consumed (via `take_txn()`).
    pub async fn is_consumed(&self) -> bool {
        self.txn.is_taken()
    }

    /// The transaction, for an operation or another handle to share.
    pub(crate) fn shared_txn(&self) -> query::error::Result<LentTxn> {
        self.txn
            .get()
            .ok_or_else(|| query::error::QueryError::execution("transaction already consumed"))
    }

    /// The short ids naming documents of `collection` among `doc_ids`,
    /// ascending and without duplicates.
    pub(crate) async fn resolve_short_ids(
        collection: &crate::collection::Collection,
        systemstore: &datastore::NamespaceView,
        doc_ids: &[String],
    ) -> query::error::Result<Vec<u64>> {
        let mut short_ids = collection
            .resolve_input_doc_short_ids(systemstore, doc_ids)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)))?;
        short_ids.sort_unstable();
        short_ids.dedup();
        Ok(short_ids)
    }

    /// The short-id stream over an existing snapshot.
    pub(crate) fn short_id_stream(
        collection: crate::collection::Collection,
        datastore: datastore::NamespaceView,
        systemstore: datastore::NamespaceView,
        doc_short_ids: Vec<u64>,
        show_deleted: bool,
    ) -> Box<dyn query::doc_stream::DocStream> {
        Box::new(crate::collection::stream::ShortIdDocStream::new(
            collection,
            datastore,
            systemstore,
            doc_short_ids,
            show_deleted,
        ))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for DbDocFetcher {
    async fn get_all(&self, collection_name: &str) -> query::error::Result<Vec<Document>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        collection
            .get_all_with_datastore(&datastore, &systemstore)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)))
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> query::error::Result<Vec<(Document, bool)>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        collection
            .get_all_with_datastore_include_deleted(&datastore, &systemstore, show_deleted)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)))
    }

    async fn estimate_document_scan(
        &self,
        collection_name: &str,
        show_deleted: bool,
        cap: u64,
    ) -> query::error::Result<Option<u64>> {
        let (collection, datastore, _) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        collection
            .count_documents_with_datastore(&datastore, show_deleted, cap)
            .await
            .map(Some)
            .map_err(|e| storage_query_error(e, "storage error"))
    }

    async fn is_collection_cid(&self, cid: &str) -> query::error::Result<Option<bool>> {
        VersionedFetcher::new(self.shared_txn()?)
            .is_collection_cid(cid)
            .await
            .map(Some)
            .map_err(|e| query::error::QueryError::execution(e.to_string()))
    }

    async fn vector_search(
        &self,
        collection_name: &str,
        index_id: u32,
        query_vector: &[f64],
        k: usize,
        effort: Option<usize>,
    ) -> query::error::Result<query::fetcher::VectorCandidates> {
        let (collection, datastore, _) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        let codes = self.shared_txn()?.vector_codes().clone();

        crate::read::vector::search_vector_index(
            &collection,
            &datastore,
            &codes,
            index_id,
            query_vector,
            k,
            effort,
        )
        .await
    }

    fn supports_vector_search(&self) -> bool {
        true
    }

    fn set_scans_validated(&self, validated: bool) {
        if let Some(datastore) = self.shared_txn().ok().and_then(|txn| txn.datastore().ok()) {
            datastore.set_scans_validated(validated);
        }
    }

    fn scans_validated(&self) -> bool {
        self.shared_txn()
            .ok()
            .and_then(|txn| txn.datastore().ok())
            .is_some_and(|datastore| datastore.scans_validated())
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn query::doc_stream::DocStream>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        Ok(Self::short_id_stream(
            collection,
            datastore,
            systemstore,
            doc_short_ids.to_vec(),
            show_deleted,
        ))
    }

    async fn stream_by_doc_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<Option<Box<dyn query::doc_stream::DocStream>>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        let short_ids = Self::resolve_short_ids(&collection, &systemstore, doc_ids).await?;

        Ok(Some(Self::short_id_stream(
            collection,
            datastore,
            systemstore,
            short_ids,
            false,
        )))
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn query::doc_stream::DocStream>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        let prefix = collection.collection_key_prefix();
        let prefix_len = prefix.len();
        let opts = storage::corekv::IterOptions::new().with_prefix(prefix);
        let iter = datastore
            .iterator(opts)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)))?;

        Ok(Box::new(
            crate::collection::stream::CollectionDocStream::new(
                collection,
                datastore,
                systemstore,
                iter,
                prefix_len,
                show_deleted,
            ),
        ))
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<FetchByIdsResult> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        let mut docs = Vec::new();
        let mut missing_ids = Vec::new();

        for id_str in doc_ids {
            // Go DefraDB treats invalid doc IDs as "not found" rather than errors.
            // This matches behavior where querying for a non-existent ID returns empty results.
            let doc_id = match document::DocID::from_string(id_str) {
                Ok(id) => id,
                Err(_) => {
                    // Invalid doc ID format - treat as not found
                    missing_ids.push(id_str.clone());
                    continue;
                }
            };

            match collection
                .get_by_doc_id(&datastore, &systemstore, &doc_id)
                .await
                .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)))?
            {
                Some(doc) => docs.push(doc),
                None => {
                    missing_ids.push(id_str.clone());
                }
            }
        }

        if !missing_ids.is_empty() {
            warn!(
                collection = %collection_name,
                requested_count = doc_ids.len(),
                found_count = docs.len(),
                missing_count = missing_ids.len(),
                missing_ids = ?missing_ids,
                "Some explicitly requested documents were not found"
            );
        }

        Ok(FetchByIdsResult::partial(docs, missing_ids))
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> query::error::Result<Vec<Document>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        // Get all documents and filter by field value.
        // This is a fallback implementation - index-based lookup can be added later.
        let all_docs = collection
            .get_all_with_datastore(&datastore, &systemstore)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)))?;

        let matching_docs: Vec<Document> = all_docs
            .into_iter()
            .filter(|doc| {
                doc.get(field_name)
                    .and_then(|v| v.as_str())
                    .map(|v| v == value)
                    .unwrap_or(false)
            })
            .collect();

        Ok(matching_docs)
    }

    async fn get_document_arrivals(
        &self,
        options: &query::fetcher::DocumentArrivalOptions,
        reader: &query::fetcher::DocumentReader<'_>,
    ) -> query::error::Result<query::fetcher::DocumentArrivalPage> {
        crate::event::arrivals::read(None, &*self.shared_txn()?, options, reader)
            .await
            .map_err(crate::event::updates::query_error)
    }

    async fn get_document_updates(
        &self,
        options: &query::fetcher::DocumentUpdateOptions,
        reader: &query::fetcher::DocumentReader<'_>,
    ) -> query::error::Result<query::fetcher::DocumentUpdatePage> {
        crate::event::updates::read(None, &*self.shared_txn()?, options, reader)
            .await
            .map_err(crate::event::updates::query_error)
    }

    async fn get_json_conflicts(
        &self,
        options: &query::fetcher::JsonConflictOptions,
    ) -> query::error::Result<Vec<query::fetcher::JsonConflict>> {
        crate::read::json_conflicts::read(&*self.shared_txn()?, options)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))
    }

    async fn get_commits(
        &self,
        options: &CommitsQueryOptions,
    ) -> query::error::Result<Vec<document::CommitRow>> {
        // Convert query options to db options
        let db_options = DbCommitsOptions {
            doc_id: options.doc_id.clone(),
            cid: options.cid.clone(),
            depth: options.depth,
            height_start: options.height_start,
            height_end: options.height_end,
            field_name: options.field_name.clone(),
        };

        let commits_fetcher = CommitsFetcher::new(self.shared_txn()?);
        commits_fetcher
            .fetch_commits(&db_options)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("commits fetch error: {}", e)))
    }

    async fn get_by_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> query::error::Result<query::fetcher::IndexScanResult> {
        let mut budget = workers::Budget::new(INDEX_SCAN_BUDGET);
        self.get_by_index_scan_with_budget(collection_name, params, &mut budget)
            .await
    }

    async fn index_prefix_entries(
        &self,
        collection_name: &str,
        index_name: &str,
        prefixes: &[Vec<document::NormalValue>],
    ) -> query::error::Result<Option<Vec<Vec<query::fetcher::IndexEntryValues>>>> {
        let (collection, datastore, systemstore, index_manager) =
            get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name).await?;
        crate::read::index_entries::prefix_entries(
            &index_manager,
            &datastore,
            &systemstore,
            None,
            &collection,
            index_name,
            prefixes,
        )
        .await
    }

    async fn index_candidate_short_ids(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> query::error::Result<Option<Vec<u64>>> {
        let (collection, datastore, systemstore, index_manager) =
            get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name).await?;
        crate::read::index_entries::scan_candidate_short_ids(
            &index_manager,
            &datastore,
            &systemstore,
            None,
            &collection,
            &params.index_name,
            &params.scan_type,
        )
        .await
    }

    async fn index_entries_outside(
        &self,
        collection_name: &str,
        index_name: &str,
        known: &rapidhash::RapidHashSet<u64>,
        limit: usize,
    ) -> query::error::Result<Option<Vec<query::fetcher::IndexEntryValues>>> {
        let (collection, datastore, systemstore, index_manager) =
            get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name).await?;
        crate::read::index_entries::entries_outside(
            &index_manager,
            &datastore,
            &systemstore,
            None,
            &collection,
            index_name,
            known,
            limit,
        )
        .await
    }

    fn supports_index_queries(&self) -> bool {
        true
    }

    async fn estimate_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        cap: u64,
    ) -> query::error::Result<Option<u64>> {
        let (collection, datastore, systemstore, index_manager) =
            get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name).await?;
        let Some(index) = index_manager
            .read_index(
                &datastore,
                &systemstore,
                None,
                &collection,
                &params.index_name,
            )
            .await
            .map_err(|e| index_read_query_error(e, None))?
        else {
            return Ok(None);
        };
        let count = crate::read::index_count::count_index_scan(
            &index,
            &datastore,
            &params.scan_type,
            usize::try_from(cap).unwrap_or(usize::MAX),
        )
        .await
        .map_err(|e| index_read_query_error(e, Some("index count error")))?;
        Ok(Some(count as u64))
    }

    async fn get_document_at_cid(
        &self,
        cid: &str,
        expected_doc_id: Option<&str>,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        _caller_identity: Option<&identity::Did>,
    ) -> query::error::Result<Document> {
        let versioned_fetcher = VersionedFetcher::new(self.shared_txn()?);
        versioned_fetcher
            .get_document_at_cid(cid, expected_doc_id, collection.clone())
            .await
            .map_err(|e| match e {
                crate::error::Error::HistoryPruned { doc_id, cid } => {
                    query::error::QueryError::HistoryPruned { doc_id, cid }
                }
                other => query::error::QueryError::execution(other.to_string()),
            })
    }

    async fn get_document_at_anchor(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        doc_id: &str,
        anchor: query::fetcher::HistoricalAnchor<'_>,
        _reader: Option<&identity::Did>,
    ) -> query::error::Result<query::fetcher::AnchoredDocument> {
        VersionedFetcher::new(self.shared_txn()?)
            .get_document_at_anchor(collection, doc_id, anchor)
            .await
            .map_err(crate::event::updates::query_error)
    }

    async fn get_documents_at_cid(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        cid: &str,
        expected_doc_id: Option<&str>,
        _caller_identity: Option<&identity::Did>,
    ) -> query::error::Result<Vec<Document>> {
        let versioned_fetcher = VersionedFetcher::new(self.shared_txn()?);
        versioned_fetcher
            .get_documents_at_cid(
                cid,
                expected_doc_id,
                Some(collection.resolved_root_id()),
                collection.clone(),
            )
            .await
            .map_err(|e| match e {
                crate::error::Error::HistoryPruned { doc_id, cid } => {
                    query::error::QueryError::HistoryPruned { doc_id, cid }
                }
                other => query::error::QueryError::execution(other.to_string()),
            })
    }

    async fn search_fulltext_scored_within(
        &self,
        collection_name: &str,
        field_name: &str,
        query: &str,
        candidates: Option<&[u64]>,
    ) -> query::error::Result<rapidhash::RapidHashMap<String, f64>> {
        crate::read::fulltext::search(
            &*self.shared_txn()?,
            collection_name,
            field_name,
            query,
            candidates,
        )
        .await
    }

    async fn get_view_cache_items(&self, collection_id: u32) -> query::error::Result<Vec<Bytes>> {
        use storage::corekv::IterOptions;
        use storage::keys::datastore::ViewCacheKey;

        let datastore = self.shared_txn()?.datastore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get datastore: {}", e))
        })?;

        let prefix = ViewCacheKey::collection_prefix(collection_id);
        let opts = IterOptions::new().with_prefix(prefix);
        let mut iter = datastore.iterator(opts).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to iterate view cache: {}", e))
        })?;

        let mut items = Vec::new();
        while let Some(pair) = iter.next().await.map_err(|e| {
            query::error::QueryError::execution(format!("view cache iteration error: {}", e))
        })? {
            items.push(pair.value);
        }

        iter.close().await.map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to close view cache iterator: {}",
                e
            ))
        })?;

        Ok(items)
    }

    async fn open_view_cache_stream(
        &self,
        collection_id: u32,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::ViewCacheStream>>> {
        let txn = self.shared_txn()?;
        let stream =
            crate::read::view_cache::DbViewCacheStream::open_lent(txn, collection_id).await?;
        Ok(Some(Box::new(stream)))
    }

    async fn open_raw_collection_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::RawDocStream>>> {
        let txn = self.shared_txn()?;
        crate::read::sagax_raw::open_txn_raw_collection_stream(
            &txn,
            collection_name,
            expected_version_id,
            show_deleted,
            need_doc_id,
            limit_hint,
        )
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
        let txn = self.shared_txn()?;
        crate::read::sagax_raw::open_txn_raw_index_stream(
            &txn,
            collection_name,
            expected_version_id,
            params,
            crate::read::sagax_raw::RawIndexStreamOpts {
                show_deleted,
                need_doc_id,
                limit_hint,
                lens_store: None,
                check_owed: false,
                dedup_limit: crate::read::sagax_raw::MAX_INDEX_DEDUP_IDS,
            },
        )
        .await
    }
}
