//! FetcherWrapper for converting references to owned DocFetcher.

use async_trait::async_trait;
use bytes::Bytes;
use document::Document;
use rapidhash::RapidHashMap;
use std::marker::PhantomData;

use crate::doc_stream::DocStream;
use crate::error::{QueryError, Result};
use crate::fetcher::{CommitsQueryOptions, DocFetcher, FetchByIdsResult, RawDocStream};
use crate::planner::index_selection::IndexScanParams;

/// Wrapper to convert a `&dyn DocFetcher` reference into an owned `DocFetcher`.
///
/// This allows passing a fetcher reference to the Planner, which requires
/// `Arc<dyn DocFetcher>`. The wrapper is only valid for the duration of the
/// query execution.
///
/// # Safety Invariants
///
/// 1. **Lifetime**: The original `&dyn DocFetcher` reference MUST outlive all uses
///    of this wrapper. The caller is responsible for ensuring this - currently
///    enforced by only creating and using the wrapper within `execute_nested_select_with_planner`.
///
/// 2. **Thread Safety**: The `Send + Sync` implementations are safe because
///    `DocFetcher: Send + Sync` (see fetcher.rs:65), meaning the underlying data
///    can be safely accessed from any thread. The wrapper merely holds a pointer
///    to data that is already thread-safe.
///
/// 3. **Fat Pointer Layout**: The transmute relies on the standard fat pointer layout
///    `(data_ptr, vtable)` for trait objects, which is stable in practice but not
///    formally guaranteed. Consider using `std::ptr::metadata` when it stabilizes
///    for a safer alternative.
pub(crate) struct FetcherWrapper {
    // Store data pointer and vtable separately to avoid lifetime issues with fat pointers
    data_ptr: *const (),
    vtable: *const (),
    // PhantomData to express the logical lifetime relationship, even though
    // we can't enforce it at compile time due to the pointer erasure
    _phantom: PhantomData<*const dyn DocFetcher>,
    /// Whether the wrapped fetcher's indexes are offered to the planner.
    indexes: bool,
}

impl FetcherWrapper {
    /// A wrapper that offers no indexes, so a select planned through it scans
    /// its collections. Same safety contract as [`Self::new`].
    pub(crate) fn without_indexes(fetcher: &dyn DocFetcher) -> Self {
        Self {
            indexes: false,
            ..Self::new(fetcher)
        }
    }

    /// Create a new FetcherWrapper from a borrowed DocFetcher reference.
    ///
    /// # Safety contract (enforced by caller, not compiler)
    ///
    /// The original `&dyn DocFetcher` MUST outlive this wrapper. Currently
    /// this is guaranteed because the wrapper is only created and consumed
    /// within a single `execute_nested_select_with_planner` call scope.
    pub(crate) fn new(fetcher: &dyn DocFetcher) -> Self {
        let ptr = fetcher as *const dyn DocFetcher;
        // SAFETY: Decompose the fat pointer (data_ptr, vtable_ptr) for storage.
        // This relies on the standard two-word fat pointer layout for trait objects,
        // which is stable in practice across all Rust targets but not yet formally
        // guaranteed by the language spec. When `std::ptr::metadata` stabilizes,
        // this should be replaced with the safe equivalent.
        let (data_ptr, vtable) =
            unsafe { std::mem::transmute::<*const dyn DocFetcher, (*const (), *const ())>(ptr) };
        Self {
            data_ptr,
            vtable,
            _phantom: PhantomData,
            indexes: true,
        }
    }

    fn get_fetcher(&self) -> &dyn DocFetcher {
        // SAFETY: Reconstruct the fat pointer from stored components.
        // Valid only while the original reference is alive (see safety contract on `new`).
        let ptr = unsafe {
            std::mem::transmute::<(*const (), *const ()), *const dyn DocFetcher>((
                self.data_ptr,
                self.vtable,
            ))
        };
        unsafe { &*ptr }
    }
}

// SAFETY: These implementations are safe because:
// 1. DocFetcher: Send + Sync (the underlying data is thread-safe)
// 2. The wrapper only holds a pointer to already-thread-safe data
// 3. The lifetime invariant (original ref outlives wrapper) is maintained by the caller
unsafe impl Send for FetcherWrapper {}
unsafe impl Sync for FetcherWrapper {}

/// A read failure as the planner's fetcher reports it, with the backstop's
/// refusal left as it is: its class and words are the request's answer, and a
/// caller that reads it must see the refusal rather than a generic failure.
fn planner_read_error(context: String, error: QueryError) -> QueryError {
    match error {
        error @ QueryError::AccessRefused(_) => error,
        error => QueryError::execution(format!("{context}: {error}")),
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for FetcherWrapper {
    /// The wrapped fetcher computing `fields`. A wrapper that hides indexes
    /// is made from a fetcher already scoped, so it scopes nothing again.
    fn computing<'a>(
        &'a self,
        fields: &crate::function_fields::FunctionFields,
    ) -> Option<Box<dyn DocFetcher + 'a>> {
        if !self.indexes {
            return None;
        }
        self.get_fetcher().computing(fields)
    }

    async fn compute_function_fields(
        &self,
        collection_name: &str,
        document: Document,
    ) -> Result<Document> {
        self.get_fetcher()
            .compute_function_fields(collection_name, document)
            .await
    }

    async fn get_all(&self, collection_name: &str) -> Result<Vec<Document>> {
        self.get_fetcher()
            .get_all(collection_name)
            .await
            .map_err(|e| {
                planner_read_error(
                    format!(
                        "fetcher error during planner execution for collection '{collection_name}'"
                    ),
                    e,
                )
            })
    }

    async fn vector_search(
        &self,
        collection_name: &str,
        index_id: u32,
        query_vector: &[f64],
        k: usize,
        effort: Option<usize>,
    ) -> Result<crate::fetcher::VectorCandidates> {
        self.get_fetcher()
            .vector_search(collection_name, index_id, query_vector, k, effort)
            .await
    }

    fn supports_vector_search(&self) -> bool {
        self.get_fetcher().supports_vector_search()
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.get_fetcher()
            .stream_by_doc_short_ids(collection_name, doc_short_ids, show_deleted)
            .await
            .map_err(|e| {
                planner_read_error(
                    format!(
                        "fetcher error during planner execution for collection '{collection_name}' \
                         (get_by_doc_short_ids)"
                    ),
                    e,
                )
            })
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Vec<(Document, bool)>> {
        self.get_fetcher()
            .get_all_with_deleted(collection_name, show_deleted)
            .await
            .map_err(|e| {
                planner_read_error(
                    format!(
                        "fetcher error during planner execution for collection '{collection_name}' \
                         (get_all_with_deleted)"
                    ),
                    e,
                )
            })
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        // Forwards to the wrapped fetcher's own streaming override, so a
        // bounded downstream consumer still short-circuits the underlying
        // scan through this wrapper instead of paying for the whole
        // collection.
        self.get_fetcher()
            .stream_all_with_deleted(collection_name, show_deleted)
            .await
            .map_err(|e| {
                planner_read_error(
                    format!(
                        "fetcher error during planner execution for collection '{collection_name}' \
                         (stream_all_with_deleted)"
                    ),
                    e,
                )
            })
    }

    fn set_scans_validated(&self, validated: bool) {
        self.get_fetcher().set_scans_validated(validated);
    }

    fn scans_validated(&self) -> bool {
        self.get_fetcher().scans_validated()
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> Result<FetchByIdsResult> {
        self.get_fetcher()
            .get_by_ids(collection_name, doc_ids)
            .await
            .map_err(|e| {
                planner_read_error(
                    format!(
                        "fetcher error during planner execution for collection '{collection_name}' \
                         (fetching {} doc IDs)",
                        doc_ids.len()
                    ),
                    e,
                )
            })
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> Result<Vec<Document>> {
        self.get_fetcher()
            .get_by_field_value(collection_name, field_name, value)
            .await
            .map_err(|e| {
                planner_read_error(
                    format!(
                        "fetcher error during planner execution for collection '{collection_name}' \
                         (field lookup {field_name}='{value}')"
                    ),
                    e,
                )
            })
    }

    async fn stream_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        show_deleted: bool,
    ) -> Result<Option<Box<dyn DocStream>>> {
        self.get_fetcher()
            .stream_index_scan(collection_name, params, show_deleted)
            .await
    }

    async fn get_by_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> Result<crate::fetcher::IndexScanResult> {
        self.get_fetcher()
            .get_by_index_scan(collection_name, params)
            .await
            .map_err(|e| match e {
                QueryError::IndexOwed(_) => e,
                e => planner_read_error(
                    format!(
                        "fetcher error during planner execution for collection '{collection_name}' \
                         (index scan on '{}')",
                        params.index_name
                    ),
                    e,
                ),
            })
    }

    async fn get_by_index_prefix_with_values(
        &self,
        collection_name: &str,
        index_name: &str,
        prefix_values: &[document::NormalValue],
    ) -> Result<Option<Vec<crate::fetcher::IndexScanEntry>>> {
        self.get_fetcher()
            .get_by_index_prefix_with_values(collection_name, index_name, prefix_values)
            .await
    }

    fn supports_index_queries(&self) -> bool {
        self.indexes && self.get_fetcher().supports_index_queries()
    }

    async fn index_candidate_short_ids(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> Result<Option<Vec<u64>>> {
        if !self.indexes {
            return Ok(None);
        }
        self.get_fetcher()
            .index_candidate_short_ids(collection_name, params)
            .await
    }

    async fn estimate_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        cap: u64,
    ) -> Result<Option<u64>> {
        self.get_fetcher()
            .estimate_index_scan(collection_name, params, cap)
            .await
    }

    async fn estimate_document_scan(
        &self,
        collection_name: &str,
        show_deleted: bool,
        cap: u64,
    ) -> Result<Option<u64>> {
        self.get_fetcher()
            .estimate_document_scan(collection_name, show_deleted, cap)
            .await
    }

    async fn is_collection_cid(&self, cid: &str) -> Result<Option<bool>> {
        self.get_fetcher().is_collection_cid(cid).await
    }

    async fn index_prefix_entries(
        &self,
        collection_name: &str,
        index_name: &str,
        prefixes: &[Vec<document::NormalValue>],
    ) -> Result<Option<Vec<Vec<crate::fetcher::IndexEntryValues>>>> {
        self.get_fetcher()
            .index_prefix_entries(collection_name, index_name, prefixes)
            .await
    }

    async fn index_entries_outside(
        &self,
        collection_name: &str,
        index_name: &str,
        known: &rapidhash::RapidHashSet<u64>,
        limit: usize,
    ) -> Result<Option<Vec<crate::fetcher::IndexEntryValues>>> {
        self.get_fetcher()
            .index_entries_outside(collection_name, index_name, known, limit)
            .await
    }

    async fn get_document_arrivals(
        &self,
        options: &crate::fetcher::DocumentArrivalOptions,
        reader: &crate::fetcher::DocumentReader<'_>,
    ) -> Result<crate::fetcher::DocumentArrivalPage> {
        self.get_fetcher()
            .get_document_arrivals(options, reader)
            .await
    }

    async fn get_document_updates(
        &self,
        options: &crate::fetcher::DocumentUpdateOptions,
        reader: &crate::fetcher::DocumentReader<'_>,
    ) -> Result<crate::fetcher::DocumentUpdatePage> {
        self.get_fetcher()
            .get_document_updates(options, reader)
            .await
    }

    async fn get_json_conflicts(
        &self,
        options: &crate::fetcher::JsonConflictOptions,
    ) -> Result<Vec<crate::fetcher::JsonConflict>> {
        self.get_fetcher().get_json_conflicts(options).await
    }

    async fn get_commits(&self, options: &CommitsQueryOptions) -> Result<Vec<document::CommitRow>> {
        self.get_fetcher().get_commits(options).await
    }

    async fn get_document_at_cid(
        &self,
        cid: &str,
        expected_doc_id: Option<&str>,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        caller_identity: Option<&identity::Did>,
    ) -> Result<Document> {
        self.get_fetcher()
            .get_document_at_cid(cid, expected_doc_id, collection, caller_identity)
            .await
    }

    async fn get_document_at_anchor(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        doc_id: &str,
        anchor: crate::fetcher::HistoricalAnchor<'_>,
        reader: Option<&identity::Did>,
    ) -> Result<crate::fetcher::AnchoredDocument> {
        self.get_fetcher()
            .get_document_at_anchor(collection, doc_id, anchor, reader)
            .await
    }

    async fn get_documents_at_cid(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        cid: &str,
        expected_doc_id: Option<&str>,
        caller_identity: Option<&identity::Did>,
    ) -> Result<Vec<Document>> {
        self.get_fetcher()
            .get_documents_at_cid(collection, cid, expected_doc_id, caller_identity)
            .await
    }

    async fn search_fulltext_scored_within(
        &self,
        collection_name: &str,
        field_name: &str,
        query: &str,
        candidates: Option<&[u64]>,
    ) -> Result<RapidHashMap<String, f64>> {
        self.get_fetcher()
            .search_fulltext_scored_within(collection_name, field_name, query, candidates)
            .await
            .map_err(|error| match error {
                QueryError::FullTextIndexNotReady { .. } => error,
                other => planner_read_error(
                    format!(
                        "fetcher error during fulltext search for collection '{collection_name}' \
                         field '{field_name}'"
                    ),
                    other,
                ),
            })
    }

    async fn get_view_cache_items(&self, collection_id: u32) -> Result<Vec<Bytes>> {
        self.get_fetcher()
            .get_view_cache_items(collection_id)
            .await
            .map_err(|e| {
                planner_read_error(
                    format!(
                        "fetcher error during view cache retrieval for collection {collection_id}"
                    ),
                    e,
                )
            })
    }

    async fn open_view_cache_stream(
        &self,
        collection_id: u32,
    ) -> Result<Option<Box<dyn crate::fetcher::ViewCacheStream>>> {
        self.get_fetcher()
            .open_view_cache_stream(collection_id)
            .await
            .map_err(|error| {
                planner_read_error(
                    format!(
                        "fetcher error during view cache retrieval for collection {collection_id}"
                    ),
                    error,
                )
            })
    }

    async fn open_raw_collection_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        self.get_fetcher()
            .open_raw_collection_stream(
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
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        if !self.indexes {
            return Ok(None);
        }
        self.get_fetcher()
            .open_raw_index_stream(
                collection_name,
                expected_version_id,
                params,
                show_deleted,
                need_doc_id,
                limit_hint,
            )
            .await
    }
}
