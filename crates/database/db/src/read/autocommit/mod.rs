//! Auto-committing document fetcher for non-transactional queries.
//!
//! This fetcher wraps a database and automatically creates and commits
//! a read-only transaction for each query operation. This enables queries
//! without explicit transaction management while still providing proper
//! transactional semantics.

use async_trait::async_trait;
use bytes::Bytes;
use document::Document;
use query::doc_stream::DocStream;
use query::runner::{DocFetcher, FetchByIdsResult};
use std::sync::Arc;
use storage::corekv::IterOptions;
use tracing::warn;

use crate::collection::stream::CollectionDocStream;
use crate::collection::Collection;
use crate::database::DB;
use crate::read::versioned::VersionedFetcher;
use crate::txn::DbTxn;

/// Document fetcher that auto-commits transactions for each operation.
///
/// This is useful for queries that don't need explicit transaction control.
/// Each operation creates a new read-only transaction, performs the query,
/// and commits (or discards on error).
pub struct AutoCommitFetcher {
    db: Arc<DB>,
}

impl AutoCommitFetcher {
    /// Create a new auto-committing fetcher wrapping the given database.
    pub fn new(db: Arc<DB>) -> Self {
        Self { db }
    }

    /// The short ids naming documents of `collection` among `doc_ids`,
    /// resolved on `txn` so the stream reads the same snapshot.
    async fn resolve_short_ids(
        &self,
        collection: &Collection,
        txn: &DbTxn,
        doc_ids: &[String],
    ) -> query::error::Result<Vec<u64>> {
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;
        crate::read::doc::DbDocFetcher::resolve_short_ids(collection, &systemstore, doc_ids).await
    }

    /// Open the short-id stream on `txn` and hand the transaction over to it:
    /// the read transaction must outlive the stream.
    fn short_id_stream(
        &self,
        collection_name: &str,
        collection: Collection,
        txn: DbTxn,
        doc_short_ids: Vec<u64>,
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn DocStream>> {
        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to get datastore for collection '{}': {}",
                collection_name, e
            ))
        })?;
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;
        Ok(Box::new(AutoCommitDocStream::new(
            Box::new(crate::collection::stream::ShortIdDocStream::new(
                collection,
                datastore,
                systemstore,
                doc_short_ids,
                show_deleted,
            )),
            txn,
        )))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for AutoCommitFetcher {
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

    async fn get_all(&self, collection_name: &str) -> query::error::Result<Vec<Document>> {
        // Get collection from DB cache
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        // Create a read-only transaction
        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;

        // Get the datastore
        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to get datastore for collection '{}': {}",
                collection_name, e
            ))
        })?;
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;

        // Execute the query
        let result = collection
            .get_all_with_datastore(&datastore, &systemstore)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)));

        // Discard the read-only transaction (no changes to commit)
        if let Err(e) = txn.discard() {
            warn!(
                collection = %collection_name,
                error = %e,
                "Failed to discard read-only transaction after get_all"
            );
        }

        result
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> query::error::Result<Vec<(Document, bool)>> {
        // Get collection from DB cache
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        // Create a read-only transaction
        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;

        // Get the datastore
        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to get datastore for collection '{}': {}",
                collection_name, e
            ))
        })?;
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;

        // Execute the query with deletion status
        let result = collection
            .get_all_with_datastore_include_deleted(&datastore, &systemstore, show_deleted)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)));

        // Discard the read-only transaction (no changes to commit)
        if let Err(e) = txn.discard() {
            warn!(
                collection = %collection_name,
                error = %e,
                "Failed to discard read-only transaction after get_all_with_deleted"
            );
        }

        result
    }

    async fn estimate_document_scan(
        &self,
        collection_name: &str,
        show_deleted: bool,
        cap: u64,
    ) -> query::error::Result<Option<u64>> {
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;
        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;
        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to get datastore for collection '{}': {}",
                collection_name, e
            ))
        })?;
        let result = collection
            .count_documents_with_datastore(&datastore, show_deleted, cap)
            .await
            .map(Some)
            .map_err(|e| crate::error::storage_query_error(e, "storage error"));
        if let Err(e) = txn.discard() {
            warn!(
                collection = %collection_name,
                error = %e,
                "Failed to discard read-only transaction after estimate_document_scan"
            );
        }
        result
    }

    async fn is_collection_cid(&self, cid: &str) -> query::error::Result<Option<bool>> {
        self.db
            .read_lent(|txn| async move { VersionedFetcher::new(txn).is_collection_cid(cid).await })
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!("failed to create txn: {}", e))
            })?
            .map(Some)
            .map_err(|e| query::error::QueryError::execution(e.to_string()))
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn DocStream>> {
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;
        self.short_id_stream(
            collection_name,
            collection,
            txn,
            doc_short_ids.to_vec(),
            show_deleted,
        )
    }

    async fn stream_by_doc_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<Option<Box<dyn DocStream>>> {
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;
        let short_ids = match self.resolve_short_ids(&collection, &txn, doc_ids).await {
            Ok(short_ids) => short_ids,
            Err(e) => {
                if let Err(discard) = txn.discard() {
                    warn!(
                        collection = %collection_name,
                        error = %discard,
                        "Failed to discard read-only transaction after stream_by_doc_ids"
                    );
                }
                return Err(e);
            }
        };
        self.short_id_stream(collection_name, collection, txn, short_ids, false)
            .map(Some)
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn DocStream>> {
        // Get collection from DB cache
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        // Create a read-only transaction. Unlike the other methods here, this
        // one must stay open for the stream's lifetime, so it is handed to
        // AutoCommitDocStream instead of being discarded before returning.
        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;

        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to get datastore for collection '{}': {}",
                collection_name, e
            ))
        })?;
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;

        let prefix = collection.collection_key_prefix();
        let prefix_len = prefix.len();
        let opts = IterOptions::new().with_prefix(prefix);
        let iter = datastore
            .iterator(opts)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)))?;

        let inner = CollectionDocStream::new(
            collection,
            datastore,
            systemstore,
            iter,
            prefix_len,
            show_deleted,
        );

        Ok(Box::new(AutoCommitDocStream::new(Box::new(inner), txn)))
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<FetchByIdsResult> {
        // Get collection from DB cache
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        // Create a read-only transaction
        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;

        // Get the datastore
        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to get datastore for collection '{}': {}",
                collection_name, e
            ))
        })?;
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;

        // Fetch documents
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
                .get_by_doc_id_read_only(&datastore, &systemstore, &doc_id)
                .await
                .map_err(|e| query::error::QueryError::execution(format!("storage error: {}", e)))?
            {
                Some(doc) => docs.push(doc),
                None => missing_ids.push(id_str.clone()),
            }
        }

        // Discard the read-only transaction
        if let Err(e) = txn.discard() {
            warn!(
                collection = %collection_name,
                error = %e,
                "Failed to discard read-only transaction after get_by_ids"
            );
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
        // Get collection from DB cache
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        // Create a read-only transaction
        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;

        // Get the datastore
        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to get datastore for collection '{}': {}",
                collection_name, e
            ))
        })?;
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;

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

        // Discard the read-only transaction
        if let Err(e) = txn.discard() {
            warn!(
                collection = %collection_name,
                error = %e,
                "Failed to discard read-only transaction after get_by_field_value"
            );
        }

        Ok(matching_docs)
    }

    async fn get_document_at_cid(
        &self,
        cid: &str,
        expected_doc_id: Option<&str>,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        caller_identity: Option<&identity::Did>,
    ) -> query::error::Result<Document> {
        let kms = self.db.kms();
        self.db
            .read_lent(|txn| async move {
                VersionedFetcher::with_kms(Some(txn), kms, caller_identity.cloned())
                    .get_document_at_cid(cid, expected_doc_id, collection.clone())
                    .await
            })
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!("failed to create txn: {}", e))
            })?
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
        reader: Option<&identity::Did>,
    ) -> query::error::Result<query::fetcher::AnchoredDocument> {
        let kms = self.db.kms();
        self.db
            .read_lent(|txn| async move {
                crate::read::versioned::VersionedFetcher::with_kms(Some(txn), kms, reader.cloned())
                    .get_document_at_anchor(collection, doc_id, anchor)
                    .await
            })
            .await
            .map_err(crate::event::updates::query_error)?
            .map_err(crate::event::updates::query_error)
    }

    async fn get_documents_at_cid(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        cid: &str,
        expected_doc_id: Option<&str>,
        caller_identity: Option<&identity::Did>,
    ) -> query::error::Result<Vec<Document>> {
        let kms = self.db.kms();
        self.db
            .read_lent(|txn| async move {
                VersionedFetcher::with_kms(Some(txn), kms, caller_identity.cloned())
                    .get_documents_at_cid(
                        cid,
                        expected_doc_id,
                        Some(collection.resolved_root_id()),
                        collection.clone(),
                    )
                    .await
            })
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!("failed to create txn: {}", e))
            })?
            .map_err(|e| match e {
                crate::error::Error::HistoryPruned { doc_id, cid } => {
                    query::error::QueryError::HistoryPruned { doc_id, cid }
                }
                other => query::error::QueryError::execution(other.to_string()),
            })
    }

    async fn get_view_cache_items(&self, collection_id: u32) -> query::error::Result<Vec<Bytes>> {
        use storage::corekv::IterOptions;
        use storage::keys::datastore::ViewCacheKey;

        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;

        let datastore = txn.datastore().map_err(|e| {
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

        // Clean up transaction
        let _ = txn.discard();

        Ok(items)
    }

    async fn open_view_cache_stream(
        &self,
        collection_id: u32,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::ViewCacheStream>>> {
        let txn = self.db.new_txn(true).await.map_err(|error| {
            query::error::QueryError::execution(format!("failed to create txn: {error}"))
        })?;
        let stream =
            crate::read::view_cache::DbViewCacheStream::open_owned(txn, collection_id).await?;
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
        crate::read::sagax_raw::open_autocommit_raw_collection_stream(
            &self.db,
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
        params: &query::planner::index_selection::IndexScanParams,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::RawDocStream>>> {
        crate::read::sagax_raw::open_autocommit_raw_index_stream(
            &self.db,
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

/// Pulls documents from storage, owning the read-only transaction opened for
/// it (auto-commit fetchers open one per operation instead of reusing a
/// caller-managed one).
///
/// `release_read_txn` drops the inner stream first so its `NamespaceView`s
/// give up their `Arc<SharedTxn>` clones, then discards the transaction -
/// `BasicTxn::discard` requires sole ownership of that Arc.
pub struct AutoCommitDocStream {
    inner: Option<Box<dyn DocStream>>,
    index_fetches: u64,
    txn: Option<DbTxn>,
}

impl AutoCommitDocStream {
    /// Wrap an inner stream that owns `txn` until the stream closes.
    pub fn new(inner: Box<dyn DocStream>, txn: DbTxn) -> Self {
        Self {
            inner: Some(inner),
            index_fetches: 0,
            txn: Some(txn),
        }
    }

    /// Wrap an inner stream that holds no read transaction.
    pub fn without_txn(inner: Box<dyn DocStream>) -> Self {
        Self {
            inner: Some(inner),
            index_fetches: 0,
            txn: None,
        }
    }

    /// True once the read transaction has been released.
    pub fn txn_released(&self) -> bool {
        self.txn.is_none()
    }

    fn release_read_txn(&mut self) {
        if let Some(inner) = self.inner.as_ref() {
            self.index_fetches = inner.index_fetches();
        }
        self.inner = None;
        if let Some(txn) = self.txn.take() {
            if let Err(e) = txn.discard() {
                warn!(error = %e, "failed to discard auto-commit stream transaction");
            }
        }
    }

    /// Close the inner stream, then release the transaction whether or not the
    /// close succeeded. Go propagates iterator-close errors from its
    /// exhaustion path (`fetcher/prefix.go`, `fetcher/multi.go`); the release
    /// is unconditional because a leaked read transaction is worse than a
    /// swallowed cleanup error.
    async fn close_inner_then_release(&mut self) -> query::error::Result<()> {
        let closed = match self.inner.take() {
            Some(mut inner) => {
                self.index_fetches = inner.index_fetches();
                inner.close().await
            }
            None => Ok(()),
        };
        self.release_read_txn();
        closed
    }
}

impl Drop for AutoCommitDocStream {
    fn drop(&mut self) {
        self.release_read_txn();
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocStream for AutoCommitDocStream {
    fn set_projection(&mut self, projection: query::fetcher::FieldProjection) {
        if let Some(inner) = self.inner.as_mut() {
            inner.set_projection(projection);
        }
    }

    fn index_fetches(&self) -> u64 {
        self.inner
            .as_ref()
            .map(|inner| inner.index_fetches())
            .unwrap_or(self.index_fetches)
    }

    async fn next(&mut self) -> query::error::Result<Option<(Document, bool)>> {
        let pulled = match self.inner.as_mut() {
            Some(inner) => inner.next().await?,
            None => None,
        };
        if pulled.is_none() {
            self.close_inner_then_release().await?;
        }
        Ok(pulled)
    }

    async fn next_with_budget(
        &mut self,
        budget: &mut workers::Budget,
    ) -> query::error::Result<Option<(Document, bool)>> {
        let pulled = match self.inner.as_mut() {
            Some(inner) => inner.next_with_budget(budget).await?,
            None => None,
        };
        if pulled.is_none() {
            self.close_inner_then_release().await?;
        }
        Ok(pulled)
    }

    async fn close(&mut self) -> query::error::Result<()> {
        self.close_inner_then_release().await
    }
}
