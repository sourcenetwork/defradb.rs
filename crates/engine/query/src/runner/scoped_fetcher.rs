//! A request-scoped backstop under the access walk: any read of a collection
//! the walk did not decide is refused, in the walk's own words.
//!
//! The walk predicts, from the request, every collection it will read. A
//! prediction can be wrong in one direction only that matters: it can miss a
//! collection the planner then reads. This wrapper makes that mistake a
//! refusal instead of a leak: it forwards every read, and a read of a
//! collection outside the decided set answers the same
//! `not authorized to perform operation. Permission: get-collection` the walk
//! answers.
//!
//! The set is the collections the walk decided, by name, which is how every
//! checked read names its collection. It is empty when the walk did not run
//! (node access control off, a request that names no collection), and the
//! wrapper is installed only when there is a set to enforce.
//!
//! Exempt by design, and not because they are safe to mispredict:
//!
//! - `_commits` (`get_commits`): node-wide until commits are collection-scoped,
//!   as `acp.md` records. The journal reads (`get_document_arrivals`,
//!   `get_document_updates`, `get_json_conflicts`) are not: the walk decides
//!   them per collection, so each is checked against its own `collection`.
//! - `is_collection_cid`: it names a block, and the head decides which
//!   collection may read it.
//! - The remembered-query answer (`remembered.rs`): lowering refuses a relation,
//!   a filter or order through one and BM25, so a remembered query names one
//!   collection and reads no other (`acp.md`).
//! - Introspection, validation and the internal reads (a lens migration, the
//!   document ACP) do not go through this fetcher: they are built on the
//!   provider, not on a turn's fetcher.
//!
//! A document read by CID or anchor (`get_document_at_cid`,
//! `get_documents_at_cid`, `get_document_at_anchor`) names its collection, so
//! it is checked like every other read. A view cache read
//! (`open_view_cache_stream`) names no collection: a request that decided a view
//! gets no wrapper at all, so under the wrapper it is refused.
//!
//! Installed only when node access control is on and the caller holds no
//! node-wide `get-collection`, so a node-grant caller pays nothing and no
//! request that the node arm already allows can be refused here.

use std::ops::Deref;
use std::sync::Arc;

use rapidhash::RapidHashSet;

use document::{CommitRow, Document, NormalValue};
use identity::Did;
use storage::corekv::MaybeSendSync;

use crate::doc_stream::DocStream;
use crate::error::{QueryError, Result};
use crate::fetcher::{
    AnchoredDocument, BlobSource, CommitsQueryOptions, DocFetcher, DocumentArrivalOptions,
    DocumentArrivalPage, DocumentReader, DocumentUpdateOptions, DocumentUpdatePage,
    FetchByIdsResult, HistoricalAnchor, IndexEntryValues, IndexScanEntry, IndexScanResult,
    JsonConflict, JsonConflictOptions, RawDocStream, VectorCandidates,
};
use crate::planner::index_selection::IndexScanParams;

/// The collections one request's walk decided, by name: every read the
/// backstop checks names its collection that way.
#[derive(Clone, Debug)]
pub(crate) struct DecidedCollections {
    names: RapidHashSet<String>,
    /// Whether the walk decided a collection whose own reads reach collections
    /// it does not decide: a view, whose source query is read unchecked by
    /// design, or a `@chunk` collection, whose chunks are read through the
    /// parent's chunk gate.
    deferred: bool,
}

impl DecidedCollections {
    pub(crate) fn new() -> Self {
        Self {
            names: RapidHashSet::default(),
            deferred: false,
        }
    }

    /// Record that the walk decided `name`.
    pub(crate) fn insert(&mut self, name: &str) {
        self.names.insert(name.to_owned());
    }

    /// Record that the walk decided every one of `names` beside it.
    pub(crate) fn insert_all(&mut self, names: impl IntoIterator<Item = String>) {
        self.names.extend(names);
    }

    /// Record that a decided collection reads collections the walk does not
    /// decide, so nothing can be enforced here.
    pub(crate) fn defer(&mut self) {
        self.deferred = true;
    }

    pub(crate) fn is_deferred(&self) -> bool {
        self.deferred
    }

    pub(crate) fn allows(&self, collection: &str) -> bool {
        self.names.contains(collection)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// This set without `name`, for a test that must tell the backstop's
    /// refusal from the walk's by dropping one collection the walk decided.
    #[cfg(test)]
    pub(crate) fn without(&self, name: &str) -> Self {
        let mut narrowed = self.clone();
        narrowed.names.remove(name);
        narrowed
    }
}

impl Default for DecidedCollections {
    fn default() -> Self {
        Self::new()
    }
}

/// `inner` under `backstop`, when the request has one: every read of a
/// collection outside it is refused before it reaches storage.
#[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
pub(crate) fn guarded(
    backstop: Option<&Arc<DecidedCollections>>,
    inner: Arc<dyn DocFetcher>,
) -> Arc<dyn DocFetcher> {
    match backstop {
        Some(decided) => Arc::new(ScopedFetcher::new(inner, Arc::clone(decided))),
        None => inner,
    }
}

/// A request's fetcher with the walk's decision enforced: a read of a
/// collection the walk did not decide is refused before it reaches storage.
pub(crate) struct ScopedFetcher<B = Arc<dyn DocFetcher>> {
    inner: B,
    decided: Arc<DecidedCollections>,
}

impl<B> ScopedFetcher<B> {
    pub(crate) fn new(inner: B, decided: Arc<DecidedCollections>) -> Self {
        Self { inner, decided }
    }

    /// The refusal the walk answers, for a collection it did not decide: the
    /// same words, and the same class, so a subscription closes on it and a
    /// client sees the status and flags the walk's own refusal has.
    fn allowed(&self, collection: &str) -> Result<()> {
        if self.decided.allows(collection) {
            return Ok(());
        }
        Err(Self::refused())
    }

    /// [`allowed`](Self::allowed)'s refusal, for a read that names no
    /// collection the walk could have decided.
    fn refused() -> QueryError {
        QueryError::access_refused(ACCESS_REFUSED)
    }
}

/// The walk's refusal for a collection it did not decide, in its own words.
pub(crate) const ACCESS_REFUSED: &str =
    "not authorized to perform operation. Permission: get-collection";

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl<B> DocFetcher for ScopedFetcher<B>
where
    B: Deref + MaybeSendSync,
    B::Target: DocFetcher,
{
    fn computing<'a>(
        &'a self,
        fields: &crate::function_fields::FunctionFields,
    ) -> Option<Box<dyn DocFetcher + 'a>> {
        let inner = self.inner.computing(fields)?;
        Some(Box::new(ScopedFetcher::new(
            inner,
            Arc::clone(&self.decided),
        )))
    }

    async fn compute_function_fields(
        &self,
        collection_name: &str,
        document: Document,
    ) -> Result<Document> {
        self.allowed(collection_name)?;
        self.inner
            .compute_function_fields(collection_name, document)
            .await
    }

    async fn blob_bytes(&self, source: BlobSource, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.inner.blob_bytes(source, offset, len).await
    }

    async fn change_node_admin_relationship(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
        actor: &identity::Did,
        target: acp::Subject,
        policy_id: &str,
        resource: &str,
        doc_id: &str,
        relation: &str,
        delete: bool,
    ) -> crate::Result<bool> {
        self.inner
            .change_node_admin_relationship(
                provider, actor, target, policy_id, resource, doc_id, relation, delete,
            )
            .await
    }

    async fn check_verified_node_permissions(
        &self,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.inner
            .check_verified_node_permissions(identity, permissions)
            .await
    }

    async fn check_node_permissions(
        &self,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.inner
            .check_node_permissions(identity, permissions)
            .await
    }

    async fn check_bound_node_permissions(
        &self,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
        require_active: bool,
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.inner
            .check_bound_node_permissions(identity, permissions, require_active)
            .await
    }

    async fn check_verified_collection_permissions(
        &self,
        collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.inner
            .check_verified_collection_permissions(collection_id, identity, permissions)
            .await
    }

    fn nac_enabled(&self) -> bool {
        self.inner.nac_enabled()
    }

    async fn check_collection_permissions(
        &self,
        collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.inner
            .check_collection_permissions(collection_id, identity, permissions)
            .await
    }

    async fn check_bound_collection_permissions(
        &self,
        collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
        require_active: bool,
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.inner
            .check_bound_collection_permissions(
                collection_id,
                identity,
                permissions,
                require_active,
            )
            .await
    }

    async fn change_source_node_permission(
        &self,
        requestor: &identity::Did,
        permission: acp::nac::NodePermission,
        parent_source: Option<&str>,
        subject_kind: &str,
        subject: &str,
        delete: bool,
    ) -> Result<Option<bool>> {
        self.inner
            .change_source_node_permission(
                requestor,
                permission,
                parent_source,
                subject_kind,
                subject,
                delete,
            )
            .await
    }

    async fn source_node_permission_matches(
        &self,
        permission: acp::nac::NodePermission,
        parent_source: Option<&str>,
        subject_kind: &str,
        subject: &str,
        delete: bool,
    ) -> Result<Option<bool>> {
        self.inner
            .source_node_permission_matches(
                permission,
                parent_source,
                subject_kind,
                subject,
                delete,
            )
            .await
    }

    async fn project_host_source_change(
        &self,
        actor: &defra_core::RequestContext,
        inputs: &crate::prepared::PreparedInputMemo,
    ) -> Result<()> {
        self.inner.project_host_source_change(actor, inputs).await
    }

    async fn dac_bypass(&self, identity: &identity::Did) -> Result<bool> {
        self.inner.dac_bypass(identity).await
    }

    async fn transaction_acp(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
    ) -> Result<Option<Arc<dyn acp::DocumentACP>>> {
        self.inner.transaction_acp(provider).await
    }

    async fn transaction_outbox(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
    ) -> Result<Option<acp::TransactionOutbox>> {
        self.inner.transaction_outbox(provider).await
    }

    fn transaction_collection_provider(
        &self,
    ) -> Result<Option<Arc<dyn crate::CollectionProvider>>> {
        self.inner.transaction_collection_provider()
    }

    async fn transaction_collection(
        &self,
        name: &str,
    ) -> Result<Option<Arc<schema::CollectionVersion>>> {
        self.inner.transaction_collection(name).await
    }

    async fn transaction_dac_policy(&self, id: &str) -> Result<Option<acp::Policy>> {
        self.inner.transaction_dac_policy(id).await
    }

    async fn scoped_acp(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
    ) -> crate::error::Result<Arc<dyn acp::DocumentACP>> {
        self.inner.scoped_acp(provider).await
    }

    async fn get_all(&self, collection_name: &str) -> Result<Vec<Document>> {
        self.allowed(collection_name)?;
        self.inner.get_all(collection_name).await
    }

    async fn get_all_projected(
        &self,
        collection_name: &str,
        fields: &RapidHashSet<String>,
    ) -> Result<Vec<Document>> {
        self.allowed(collection_name)?;
        self.inner.get_all_projected(collection_name, fields).await
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Vec<(Document, bool)>> {
        self.allowed(collection_name)?;
        self.inner
            .get_all_with_deleted(collection_name, show_deleted)
            .await
    }

    async fn stream_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        show_deleted: bool,
    ) -> Result<Option<Box<dyn DocStream>>> {
        self.allowed(collection_name)?;
        self.inner
            .stream_index_scan(collection_name, params, show_deleted)
            .await
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.allowed(collection_name)?;
        self.inner
            .stream_by_doc_short_ids(collection_name, doc_short_ids, show_deleted)
            .await
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.allowed(collection_name)?;
        self.inner
            .stream_all_with_deleted(collection_name, show_deleted)
            .await
    }

    fn set_scans_validated(&self, validated: bool) {
        self.inner.set_scans_validated(validated);
    }

    fn scans_validated(&self) -> bool {
        self.inner.scans_validated()
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> Result<FetchByIdsResult> {
        self.allowed(collection_name)?;
        self.inner.get_by_ids(collection_name, doc_ids).await
    }

    async fn get_by_ids_projected(
        &self,
        collection_name: &str,
        doc_ids: &[String],
        fields: &RapidHashSet<String>,
    ) -> Result<Option<FetchByIdsResult>> {
        self.allowed(collection_name)?;
        self.inner
            .get_by_ids_projected(collection_name, doc_ids, fields)
            .await
    }

    async fn get_candidates_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> Result<Option<Vec<Document>>> {
        self.allowed(collection_name)?;
        self.inner
            .get_candidates_by_ids(collection_name, doc_ids)
            .await
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> Result<Vec<Document>> {
        self.allowed(collection_name)?;
        self.inner
            .get_by_field_value(collection_name, field_name, value)
            .await
    }

    async fn get_document_arrivals(
        &self,
        options: &DocumentArrivalOptions,
        reader: &DocumentReader<'_>,
    ) -> Result<DocumentArrivalPage> {
        self.allowed(&options.collection)?;
        self.inner.get_document_arrivals(options, reader).await
    }

    async fn get_document_updates(
        &self,
        options: &DocumentUpdateOptions,
        reader: &DocumentReader<'_>,
    ) -> Result<DocumentUpdatePage> {
        self.allowed(&options.collection)?;
        self.inner.get_document_updates(options, reader).await
    }

    async fn get_json_conflicts(&self, options: &JsonConflictOptions) -> Result<Vec<JsonConflict>> {
        self.allowed(&options.collection)?;
        self.inner.get_json_conflicts(options).await
    }

    async fn get_commits(&self, options: &CommitsQueryOptions) -> Result<Vec<CommitRow>> {
        self.inner.get_commits(options).await
    }

    async fn get_by_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> Result<IndexScanResult> {
        self.allowed(collection_name)?;
        self.inner.get_by_index_scan(collection_name, params).await
    }

    async fn index_prefix_entries(
        &self,
        collection_name: &str,
        index_name: &str,
        prefixes: &[Vec<NormalValue>],
    ) -> Result<Option<Vec<Vec<IndexEntryValues>>>> {
        self.allowed(collection_name)?;
        self.inner
            .index_prefix_entries(collection_name, index_name, prefixes)
            .await
    }

    async fn index_entries_outside(
        &self,
        collection_name: &str,
        index_name: &str,
        known: &RapidHashSet<u64>,
        limit: usize,
    ) -> Result<Option<Vec<IndexEntryValues>>> {
        self.allowed(collection_name)?;
        self.inner
            .index_entries_outside(collection_name, index_name, known, limit)
            .await
    }

    async fn get_by_index_prefix_with_values(
        &self,
        collection_name: &str,
        index_name: &str,
        prefix_values: &[NormalValue],
    ) -> Result<Option<Vec<IndexScanEntry>>> {
        self.allowed(collection_name)?;
        self.inner
            .get_by_index_prefix_with_values(collection_name, index_name, prefix_values)
            .await
    }

    fn supports_index_queries(&self) -> bool {
        self.inner.supports_index_queries()
    }

    async fn estimate_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        cap: u64,
    ) -> Result<Option<u64>> {
        self.allowed(collection_name)?;
        self.inner
            .estimate_index_scan(collection_name, params, cap)
            .await
    }

    async fn estimate_document_scan(
        &self,
        collection_name: &str,
        show_deleted: bool,
        cap: u64,
    ) -> Result<Option<u64>> {
        self.allowed(collection_name)?;
        self.inner
            .estimate_document_scan(collection_name, show_deleted, cap)
            .await
    }

    async fn is_collection_cid(&self, cid: &str) -> Result<Option<bool>> {
        self.inner.is_collection_cid(cid).await
    }

    async fn vector_search(
        &self,
        collection_name: &str,
        index_id: u32,
        query_vector: &[f64],
        k: usize,
        effort: Option<usize>,
    ) -> Result<VectorCandidates> {
        self.allowed(collection_name)?;
        self.inner
            .vector_search(collection_name, index_id, query_vector, k, effort)
            .await
    }

    fn supports_vector_search(&self) -> bool {
        self.inner.supports_vector_search()
    }

    async fn get_document_at_cid(
        &self,
        cid: &str,
        expected_doc_id: Option<&str>,
        collection: &Arc<schema::CollectionVersion>,
        caller_identity: Option<&Did>,
    ) -> Result<Document> {
        self.allowed(&collection.name)?;
        self.inner
            .get_document_at_cid(cid, expected_doc_id, collection, caller_identity)
            .await
    }

    async fn get_documents_at_cid(
        &self,
        collection: &Arc<schema::CollectionVersion>,
        cid: &str,
        expected_doc_id: Option<&str>,
        caller_identity: Option<&Did>,
    ) -> Result<Vec<Document>> {
        self.allowed(&collection.name)?;
        self.inner
            .get_documents_at_cid(collection, cid, expected_doc_id, caller_identity)
            .await
    }

    async fn get_document_at_anchor(
        &self,
        collection: &Arc<schema::CollectionVersion>,
        doc_id: &str,
        anchor: HistoricalAnchor<'_>,
        reader: Option<&Did>,
    ) -> Result<AnchoredDocument> {
        self.allowed(&collection.name)?;
        self.inner
            .get_document_at_anchor(collection, doc_id, anchor, reader)
            .await
    }

    /// A view cache read names no collection, and a request that decided a
    /// view or a `@chunk` collection gets no wrapper at all: under the wrapper
    /// there is no view this request was decided for, so the read is refused.
    async fn open_view_cache_stream(
        &self,
        _collection_id: u32,
    ) -> Result<Option<Box<dyn crate::fetcher::ViewCacheStream>>> {
        Err(Self::refused())
    }

    /// Refused as [`Self::open_view_cache_stream`] is.
    async fn view_runs_live(&self, _collection_id: u32) -> Result<bool> {
        Err(Self::refused())
    }

    async fn index_candidate_short_ids(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> Result<Option<Vec<u64>>> {
        self.allowed(collection_name)?;
        self.inner
            .index_candidate_short_ids(collection_name, params)
            .await
    }

    async fn search_fulltext_scored_within(
        &self,
        collection_name: &str,
        field_name: &str,
        query: &str,
        candidates: Option<&[u64]>,
    ) -> Result<rapidhash::RapidHashMap<String, f64>> {
        self.allowed(collection_name)?;
        self.inner
            .search_fulltext_scored_within(collection_name, field_name, query, candidates)
            .await
    }

    async fn open_raw_collection_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        self.allowed(collection_name)?;
        self.inner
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
        self.allowed(collection_name)?;
        self.inner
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

#[cfg(test)]
#[path = "scoped_fetcher_tests.rs"]
mod tests;
