//! Document fetcher abstraction for query execution.
//!
//! This module provides the `DocFetcher` trait which abstracts storage access
//! for query execution, along with result types for handling partial fetches.

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use document::{CommitRow, Document, NormalValue};
use identity::Did;
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use serde_json::Value as JsonValue;
use storage::corekv::{MaybeSend, MaybeSendSync};

use crate::doc_stream::DocStream;
use crate::error::{QueryError, Result};
use crate::planner::index_selection::IndexScanParams;

/// Where a Blob value's bytes live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobSource {
    /// A clear value cut into pieces under this root.
    Clear(defra_core::ListRoot),
    /// A sealed value under this root and key.
    Sealed(defra_core::SealRef),
}

impl BlobSource {
    /// The source `source` names: a list root, or a seal reference when `sealed`.
    pub fn parse(source: &str, sealed: bool) -> Result<Self> {
        if sealed {
            let seal = source
                .parse::<defra_core::SealRef>()
                .map_err(|error| storage::Error::Other(error.to_string()))?;
            return Ok(BlobSource::Sealed(seal));
        }
        let cid: cid::Cid = source.parse().map_err(storage::Error::from)?;
        let list = defra_core::ListRoot::from_cid(&cid)
            .map_err(|_| storage::stores::piece_store::PieceStore::not_list_error(&cid))?;
        Ok(BlobSource::Clear(list))
    }

    /// The text [`Self::parse`] reads back, and whether the value is sealed.
    pub fn name(&self) -> (String, bool) {
        match self {
            Self::Clear(root) => (root.to_cid().to_string(), false),
            Self::Sealed(seal) => (seal.to_string(), true),
        }
    }

    /// The list root whose pieces hold the value.
    pub fn root(&self) -> defra_core::ListRoot {
        match self {
            BlobSource::Clear(root) => *root,
            BlobSource::Sealed(seal) => seal.root,
        }
    }

    /// The stored bytes read for `len` plain bytes from `offset`, of a value of
    /// `stored` stored bytes.
    pub fn stored_ranges(&self, offset: u64, len: u64, stored: u64) -> Vec<std::ops::Range<u64>> {
        match self {
            BlobSource::Clear(_) => {
                if len == 0 || offset >= stored {
                    return Vec::new();
                }
                std::iter::once(offset..offset.saturating_add(len).min(stored)).collect()
            }
            BlobSource::Sealed(_) => {
                storage::stores::sealed_range::sealed_range(offset, len, stored)
                    .into_iter()
                    .collect()
            }
        }
    }
}

/// Bytes of a Blob value one document holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRequest {
    pub doc_id: String,
    pub source: BlobSource,
    pub offset: u64,
    pub len: u64,
}

/// What a document lacks of a value on this node.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BlobMissing {
    /// The piece list, so the pieces are not known either.
    List,
    /// Places in the piece list, each piece once.
    Pieces(Vec<usize>),
}

/// Asks for what a read found missing, between two attempts of its request.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BlobFetch {
    pub doc_id: String,
    /// `Collection.field`, as errors name it.
    pub field: String,
    /// The list root, or the seal reference when `sealed`.
    pub source: String,
    pub sealed: bool,
    pub offset: u64,
    pub len: u64,
    pub missing: BlobMissing,
}

impl BlobFetch {
    pub fn request(&self) -> crate::prepared::PreparedInputRequest {
        crate::prepared::PreparedInputRequest::new(
            crate::prepared::PreparedInputKind::BlobPieces,
            serde_json::to_vec(self).expect("a Blob fetch is serializable"),
        )
    }

    pub fn from_request(request: &crate::prepared::PreparedInputRequest) -> Result<Self> {
        serde_json::from_slice(request.exact_request()).map_err(|error| {
            crate::error::QueryError::execution(format!("invalid Blob fetch request: {error}"))
        })
    }
}

/// Asks which of `holders`, documents that hold one Blob value, the writer may read.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BlobHolders {
    /// Whom the write acts as, and whether node access control lets it bypass
    /// the policies.
    pub identity: Option<String>,
    pub dac_bypass: bool,
    pub holders: Vec<BlobHolder>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BlobHolder {
    pub collection_id: String,
    pub doc_id: String,
}

impl BlobHolders {
    pub fn request(&self) -> crate::prepared::PreparedInputRequest {
        crate::prepared::PreparedInputRequest::new(
            crate::prepared::PreparedInputKind::BlobReadable,
            serde_json::to_vec(self).expect("Blob holders are serializable"),
        )
    }

    pub fn from_request(request: &crate::prepared::PreparedInputRequest) -> Result<Self> {
        serde_json::from_slice(request.exact_request()).map_err(|error| {
            crate::error::QueryError::execution(format!("invalid Blob holders request: {error}"))
        })
    }

    /// The answer: the place of the first holder the writer may read.
    pub fn answer(readable: Option<usize>) -> Result<Arc<[u8]>> {
        serde_json::to_vec(&readable)
            .map(Arc::from)
            .map_err(|error| crate::error::QueryError::execution(error.to_string()))
    }

    pub fn readable(answer: &[u8]) -> Result<Option<usize>> {
        serde_json::from_slice(answer)
            .map_err(|error| crate::error::QueryError::execution(error.to_string()))
    }
}

/// How a [`BlobFetch`] ended.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BlobFetched {
    /// The missing pieces are stored for the document.
    Here,
    /// No reachable peer had them. `version` is the commit that names the value.
    Unavailable { version: Option<String> },
    /// The bytes came but could not be stored, or the request was unreadable.
    Failed(String),
}

/// What a read of a Blob value found on this node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobHeld<T> {
    Here(T),
    /// The document has no such pieces of its own on this node.
    NotHere(BlobMissing),
}

/// `len` bytes of the Blob value `source` names, from `offset`.
pub async fn read_blob_bytes(
    piece_store: &storage::stores::piece_store::PieceStore,
    source: BlobSource,
    offset: u64,
    len: u64,
) -> Result<Vec<u8>> {
    let bytes = match source {
        BlobSource::Clear(root) => {
            let list = piece_store.require_list(root).await?;
            storage::stores::piece_range::ValueRange::new(piece_store.clone(), list)
                .read(offset, len)
                .await?
        }
        BlobSource::Sealed(seal) => {
            storage::stores::sealed_range::read_sealed(piece_store, seal, offset, len).await?
        }
    };
    Ok(bytes)
}

/// The field names a scan needs materialized from each stored document.
pub type FieldProjection = Arc<RapidHashSet<String>>;

/// Maximum documents returned per bounded raw page in [`RawDocStream::next_page`].
pub const RAW_PAGE_MAX_DOCS: usize = 256;

/// Maximum encoded payload bytes returned per bounded raw page in [`RawDocStream::next_page`].
pub const RAW_PAGE_MAX_BYTES: usize = 512 * 1024;

/// Maximum materialized-view cache items returned per bounded page.
pub const VIEW_CACHE_PAGE_MAX_ITEMS: usize = 64;

/// Maximum encoded bytes returned per bounded materialized-view cache page.
pub const VIEW_CACHE_PAGE_MAX_BYTES: usize = 256 * 1024;

/// Raw storage entry returned by zero-copy `DFV\x01` collection/short-ID scans.
#[derive(Debug, Clone)]
pub struct RawDocEntry {
    /// Node-local document short ID.
    pub short_id: u64,
    /// Shared raw value slice (`DFV\x01` or legacy CBOR) directly from storage.
    pub raw_bytes: Bytes,
    /// Explicit deletion state loaded from collection metadata (never inferred from `doc_id`).
    pub deleted: bool,
    /// Public `_docID`, resolved only when requested by the query.
    pub doc_id: Option<String>,
}

/// One materialized-view cache row and its zero-based position in the cache.
#[derive(Debug, Clone)]
pub struct ViewCacheItem {
    pub position: u64,
    pub row: ViewCacheRow,
}

/// A stored view's row, as its storage holds it.
#[derive(Debug, Clone)]
pub enum ViewCacheRow {
    /// The bytes of a JSON object, as a plain row is stored.
    Bytes(Bytes),
    /// A JSON object, read from a view block.
    Json(JsonValue),
}

impl ViewCacheRow {
    /// The row's JSON.
    pub fn into_json(self) -> Result<JsonValue> {
        match self {
            Self::Bytes(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
                QueryError::internal(format!("failed to deserialize view cache item: {error}"))
            }),
            Self::Json(json) => Ok(json),
        }
    }
}

/// One bounded materialized-view cache page and whether the stream ended.
#[derive(Debug, Clone, Default)]
pub struct ViewCachePage {
    pub items: Vec<ViewCacheItem>,
    pub exhausted: bool,
}

/// Pull-based bounded page stream of a materialized view's cached rows.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait ViewCacheStream: MaybeSend {
    /// Fetch the next bounded page.
    async fn next_page(&mut self, max_items: usize, max_bytes: usize) -> Result<ViewCachePage>;

    /// Release any iterator or read transaction held by the stream.
    async fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Pull-based bounded page stream of raw `DFV\x01` storage entries.
///
/// Keeps a single read transaction snapshot alive for the duration of the scan
/// (including late `_docID` resolution) and releases it on [`RawDocStream::close`]
/// or drop.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait RawDocStream: MaybeSend {
    /// Fetch the next bounded page of raw documents, returning at most
    /// `max_docs` entries or `max_bytes` of raw document payload (`Vec::new()` when exhausted).
    async fn next_page(&mut self, max_docs: usize, max_bytes: usize) -> Result<Vec<RawDocEntry>>;

    /// Batch-resolve node-local `u64` short IDs into public `_docID` strings on the
    /// same snapshot held by this stream.
    async fn resolve_doc_ids(&mut self, short_ids: &[u64]) -> Result<Vec<Option<String>>>;

    /// Close the stream and release any held read transaction immediately.
    async fn close(&mut self) -> Result<()>;
}

/// The document version whose application bounds a historical relation read.
#[derive(Clone, Copy)]
pub struct HistoricalAnchor<'query> {
    pub cid: &'query str,
    pub doc_id: &'query str,
}

/// What a historical relation read found at a parent version's cutoff.
#[derive(Debug, Clone)]
pub enum AnchoredDocument {
    /// The related document as the cutoff saw it.
    At(Box<Document>),
    /// The related document was not written yet, or deleted, at the cutoff.
    Absent,
    /// The parent version has no recorded cutoff (a version written before
    /// cutoffs were recorded, or one this fetcher cannot place), so the read
    /// takes the current related document instead.
    Unrecorded,
}

/// Result of fetching documents by ID, including information about missing documents.
#[derive(Debug, Clone)]
pub struct FetchByIdsResult {
    docs: Vec<Document>,
    missing_ids: Vec<String>,
}

impl FetchByIdsResult {
    /// Create a new result with no missing IDs.
    pub fn all_found(docs: Vec<Document>) -> Self {
        Self {
            docs,
            missing_ids: Vec::new(),
        }
    }

    /// Create a new result with some missing IDs.
    pub fn partial(docs: Vec<Document>, missing_ids: Vec<String>) -> Self {
        Self { docs, missing_ids }
    }

    /// Check if all requested documents were found.
    pub fn is_complete(&self) -> bool {
        self.missing_ids.is_empty()
    }

    /// Get the number of documents found.
    pub fn found_count(&self) -> usize {
        self.docs.len()
    }

    /// Get the number of missing documents.
    pub fn missing_count(&self) -> usize {
        self.missing_ids.len()
    }

    /// Get the found documents.
    pub fn docs(&self) -> &[Document] {
        &self.docs
    }

    /// Take ownership of the found documents.
    pub fn into_docs(self) -> Vec<Document> {
        self.docs
    }

    /// Get the IDs that were not found.
    pub fn missing_ids(&self) -> &[String] {
        &self.missing_ids
    }
}

/// One index entry: the document it points to and the values it indexes, in field order.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexEntryValues {
    pub doc_short_id: u64,
    pub values: Vec<document::NormalValue>,
}

/// Result of an index scan, including raw fetch count and deduplicated document IDs.
///
/// For array-indexed fields, the same document can appear multiple times in the index
/// (once per array element). This struct tracks both:
/// - `raw_fetches`: Total index entries scanned (for explain metrics)
/// - `doc_ids`: Deduplicated document IDs (for actual document fetching)
#[derive(Debug, Clone)]
pub struct IndexScanResult {
    /// Deduplicated document IDs matching the index scan
    doc_ids: Vec<String>,
    /// Raw number of index entries fetched (before deduplication)
    raw_fetches: u64,
    doc_short_ids: Option<Vec<u64>>,
}

/// One document named by an index entry, with the indexed values that named it.
#[derive(Debug, Clone)]
pub struct IndexScanEntry {
    pub doc_id: String,
    pub values: Vec<NormalValue>,
}

impl IndexScanResult {
    /// Create a new index scan result with raw count equal to doc_ids length.
    pub fn new(doc_ids: Vec<String>) -> Self {
        let raw_fetches = doc_ids.len() as u64;
        Self {
            doc_ids,
            raw_fetches,
            doc_short_ids: None,
        }
    }

    /// Create a new index scan result with explicit raw fetch count.
    ///
    /// Use this when deduplication was applied and raw_fetches != doc_ids.len()
    pub fn with_raw_count(doc_ids: Vec<String>, raw_fetches: u64) -> Self {
        Self {
            doc_ids,
            raw_fetches,
            doc_short_ids: None,
        }
    }

    pub fn with_doc_short_ids(mut self, ids: Vec<u64>) -> Result<Self> {
        if ids.len() != self.doc_ids.len() {
            return Err(QueryError::execution(
                "index physical IDs do not match public IDs",
            ));
        }
        self.doc_short_ids = Some(ids);
        Ok(self)
    }

    pub fn doc_short_ids(&self) -> Option<&[u64]> {
        self.doc_short_ids.as_deref()
    }

    /// Get the deduplicated document IDs.
    pub fn doc_ids(&self) -> &[String] {
        &self.doc_ids
    }

    /// Take ownership of the document IDs.
    pub fn into_doc_ids(self) -> Vec<String> {
        self.doc_ids
    }

    /// Take ownership of the document IDs and, when the fetcher has them,
    /// their storage-local short IDs in the same order.
    pub fn into_parts(self) -> (Vec<String>, Option<Vec<u64>>) {
        (self.doc_ids, self.doc_short_ids)
    }

    /// Get the raw number of index entries fetched (before deduplication).
    ///
    /// This is used for explain metrics (indexFetches count).
    pub fn raw_fetches(&self) -> u64 {
        self.raw_fetches
    }
}

/// What a vector index search answered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VectorCandidates {
    /// The nearest documents' short ids, nearest first.
    pub short_ids: Vec<u64>,
    /// Index entries the search read from storage, which an execute explain
    /// reports as `indexFetches`.
    pub index_reads: u64,
}

/// Storage abstraction for fetching documents.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait DocFetcher: MaybeSendSync {
    /// Apply native node-administrator authority in this exact transaction.
    #[allow(clippy::too_many_arguments)]
    async fn change_node_admin_relationship(
        &self,
        _provider: std::sync::Arc<dyn acp::DocumentACP>,
        _actor: &identity::Did,
        _target: acp::Subject,
        _policy_id: &str,
        _resource: &str,
        _doc_id: &str,
        _relation: &str,
        _delete: bool,
    ) -> crate::Result<bool> {
        Err(acp::Error::UnsupportedAdministrativeRelationship.into())
    }

    /// An active NAC must decide `permissions`, in order and in one
    /// evaluation, in this fetcher's transaction. None means that an
    /// enforcing provider cannot bind to that transaction.
    async fn check_verified_node_permissions(
        &self,
        _identity: &identity::Did,
        _permissions: &[acp::nac::NodePermission],
    ) -> Result<Option<acp::nac::NodeDecision>> {
        Ok(None)
    }

    /// Decide `permissions` in order, in one evaluation, in this fetcher's
    /// transaction.
    async fn check_node_permissions(
        &self,
        _identity: &identity::Did,
        _permissions: &[acp::nac::NodePermission],
    ) -> Result<Option<acp::nac::NodeDecision>> {
        Ok(None)
    }

    /// Decide `permissions` in order, in one evaluation, only when bound to
    /// this transaction.
    async fn check_bound_node_permissions(
        &self,
        _identity: &identity::Did,
        _permissions: &[acp::nac::NodePermission],
        _require_active: bool,
    ) -> Result<Option<acp::nac::NodeDecision>> {
        Ok(None)
    }

    /// [`Self::check_verified_node_permissions`] evaluated against
    /// `collection:<collection_id>` (node arm first, then collection relations).
    async fn check_verified_collection_permissions(
        &self,
        _collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.check_verified_node_permissions(identity, permissions)
            .await
    }

    /// Whether node access control is currently enabled on the backing node.
    /// Defaults to `true` so fetchers that do not know remain fail-closed.
    fn nac_enabled(&self) -> bool {
        true
    }

    /// [`Self::check_node_permissions`] evaluated against
    /// `collection:<collection_id>` (node arm first, then collection relations).
    async fn check_collection_permissions(
        &self,
        _collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.check_node_permissions(identity, permissions).await
    }

    /// [`Self::check_bound_node_permissions`] evaluated against
    /// `collection:<collection_id>` (node arm first, then collection relations).
    async fn check_bound_collection_permissions(
        &self,
        _collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
        require_active: bool,
    ) -> Result<Option<acp::nac::NodeDecision>> {
        self.check_bound_node_permissions(identity, permissions, require_active)
            .await
    }

    /// Stage a source-scoped node grant in this transaction, when supported.
    async fn change_source_node_permission(
        &self,
        _requestor: &identity::Did,
        _permission: acp::nac::NodePermission,
        _parent_source: Option<&str>,
        _subject_kind: &str,
        _subject: &str,
        _delete: bool,
    ) -> Result<Option<bool>> {
        Ok(None)
    }

    /// Check a host source edge on this transaction, including its read fence.
    async fn source_node_permission_matches(
        &self,
        _permission: acp::nac::NodePermission,
        _parent_source: Option<&str>,
        _subject_kind: &str,
        _subject: &str,
        _delete: bool,
    ) -> Result<Option<bool>> {
        Ok(None)
    }

    /// Reconcile a trusted host source change on the same transaction view,
    /// answering the projector's prepared inputs from `inputs`.
    async fn project_host_source_change(
        &self,
        _actor: &defra_core::RequestContext,
        _inputs: &crate::prepared::PreparedInputMemo,
    ) -> Result<()> {
        Err(QueryError::execution(
            "transaction-bound host projection is unavailable",
        ))
    }

    /// Whether `identity` reads past document access control: node access
    /// control is on and grants it `bypass-dac`, read in this fetcher's
    /// transaction (Go's `canDACBypass`).
    async fn dac_bypass(&self, _identity: &identity::Did) -> Result<bool> {
        Ok(false)
    }

    /// An authorization provider actually bound to this fetcher's transaction.
    /// A capability flag or an unbound provider cannot certify a row snapshot.
    async fn transaction_acp(
        &self,
        _provider: std::sync::Arc<dyn acp::DocumentACP>,
    ) -> Result<Option<std::sync::Arc<dyn acp::DocumentACP>>> {
        Ok(None)
    }

    /// Where this fetcher's transaction stages the relationship changes it
    /// owes `provider`, for a provider that cannot join the transaction but
    /// keeps what is owed to it. The handle is dropped before the statement
    /// ends: a savepoint needs every view of the transaction gone.
    async fn transaction_outbox(
        &self,
        _provider: std::sync::Arc<dyn acp::DocumentACP>,
    ) -> Result<Option<acp::TransactionOutbox>> {
        Ok(None)
    }

    /// The collection provider for an implicit attempt that uses this fetcher.
    /// A database-backed batch plans and authorizes against the same snapshot
    /// as the documents it reads and writes.
    fn transaction_collection_provider(
        &self,
    ) -> Result<Option<std::sync::Arc<dyn CollectionProvider>>> {
        Ok(None)
    }

    /// Read the schema visible to this fetcher's transaction.
    async fn transaction_collection(
        &self,
        _name: &str,
    ) -> Result<Option<std::sync::Arc<schema::CollectionVersion>>> {
        Err(QueryError::execution(
            "transaction-bound schema is unavailable",
        ))
    }

    /// Read a DAC policy through the same transaction as its relationships.
    async fn transaction_dac_policy(&self, _id: &str) -> Result<Option<acp::Policy>> {
        Ok(None)
    }

    /// Use the row snapshot for local authorization; remote providers remain external.
    async fn scoped_acp(
        &self,
        provider: std::sync::Arc<dyn acp::DocumentACP>,
    ) -> crate::error::Result<std::sync::Arc<dyn acp::DocumentACP>> {
        Ok(provider)
    }

    /// Get all documents from a collection (excludes deleted documents).
    async fn get_all(&self, collection_name: &str) -> Result<Vec<Document>>;

    /// Get all documents from a collection for an update whose decision rests
    /// only on `fields` (see [`crate::update_parts`]): a document the
    /// transaction later writes is validated over those parts alone, so a
    /// concurrent write of another field does not conflict with it. A fetcher
    /// that cannot narrow the check reads as [`Self::get_all`].
    async fn get_all_projected(
        &self,
        collection_name: &str,
        _fields: &rapidhash::RapidHashSet<String>,
    ) -> Result<Vec<Document>> {
        self.get_all(collection_name).await
    }

    /// Get all documents from a collection with their deletion status.
    ///
    /// If `show_deleted` is true, returns all documents including deleted ones.
    /// If `show_deleted` is false, returns only non-deleted documents.
    /// Each document is paired with a boolean indicating if it's deleted.
    ///
    /// Default implementation calls `get_all` and returns all docs as non-deleted.
    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        _show_deleted: bool,
    ) -> Result<Vec<(Document, bool)>> {
        let docs = self.get_all(collection_name).await?;
        Ok(docs.into_iter().map(|d| (d, false)).collect())
    }

    /// Stream ordered index candidates when supported. None retains the eager
    /// path for scan types that require global deduplication or tie ordering.
    async fn stream_index_scan(
        &self,
        _collection_name: &str,
        _params: &IndexScanParams,
        _show_deleted: bool,
    ) -> Result<Option<Box<dyn DocStream>>> {
        Ok(None)
    }

    /// Stream named documents by short id, without scanning the collection.
    ///
    /// A stream rather than a `Vec` for the same reason
    /// [`stream_all_with_deleted`](Self::stream_all_with_deleted) is one: the
    /// caller decides how many it pulls, and a consumer that stops early stops
    /// the reads. Nothing here holds more than one document.
    ///
    /// Required, not defaulted. A default is how a delegating wrapper silently
    /// loses the ability: `FetcherWrapper` forwards only what it overrides, so
    /// a default would have left the query runner unable to seek while every
    /// layer beneath it could.
    ///
    /// Absent ids are skipped, since a caller holding an id from an index may
    /// hold one whose document has since gone. Documents arrive in the order
    /// asked for.
    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> Result<Box<dyn crate::doc_stream::DocStream>>;

    /// Stream documents from a collection with their deletion status.
    ///
    /// Unlike [`Self::get_all_with_deleted`], the returned stream yields one
    /// document per call, so a consumer that stops pulling stops the work.
    ///
    /// Required rather than defaulted: an eager default (fetch everything,
    /// wrap it in a [`crate::doc_stream::VecStream`]) is correct, so it passes
    /// every test while silently costing a full collection scan per limited
    /// query. Fetchers with no real streaming source should say so explicitly
    /// with `Ok(Box::new(VecStream::new(self.get_all_with_deleted(..).await?)))`.
    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>>;

    /// Validate every scan this fetcher's transaction opens from now on,
    /// until turned off: for the reads a write decides on, such as the
    /// documents a relation filter picks for an update or delete. A fetcher
    /// with no transaction spanning the decision and the write has nothing
    /// to validate.
    fn set_scans_validated(&self, _validated: bool) {}

    /// Whether scans this fetcher's transaction opens now validate their range.
    fn scans_validated(&self) -> bool {
        false
    }

    /// Get documents by their IDs.
    ///
    /// Returns both the found documents and the IDs that were not found.
    /// This allows callers to handle missing documents appropriately.
    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> Result<FetchByIdsResult>;

    /// Get complete documents by ID while validating only the named fields.
    ///
    /// Implementations that cannot provide an exact projected read return
    /// `None`; callers must then use [`Self::get_by_ids`] and retain full-read
    /// validation. Projection narrows validation, not materialization: callers
    /// still need the complete snapshot value for schema checks and events.
    async fn get_by_ids_projected(
        &self,
        _collection_name: &str,
        _doc_ids: &[String],
        _fields: &rapidhash::RapidHashSet<String>,
    ) -> Result<Option<FetchByIdsResult>> {
        Ok(None)
    }

    /// Get complete documents by ID as candidates the caller has not decided
    /// on, in the order asked for, skipping absent and deleted ones: none of
    /// their fields is validated, as in a collection scan that validates
    /// nothing. The caller decides on the candidates it keeps by reading them
    /// again with [`Self::get_by_ids_projected`] or [`Self::get_by_ids`].
    ///
    /// `None` from a fetcher that has no such read; the caller then reads
    /// every candidate as a decision.
    async fn get_candidates_by_ids(
        &self,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> Result<Option<Vec<Document>>> {
        Ok(None)
    }

    /// Get documents by a field value (for FK lookups).
    ///
    /// This method is optimized for type joins - it looks up documents where
    /// a specific field equals a given value. Implementations may use indexes
    /// for efficient lookups when available.
    ///
    /// # Arguments
    ///
    /// * `collection_name` - The collection to search
    /// * `field_name` - The field to match (e.g., "author_id" for FK lookups)
    /// * `value` - The value to match against
    ///
    /// # Returns
    ///
    /// All documents where the field equals the given value.
    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> Result<Vec<Document>>;

    /// Read committed arrivals in local commit order, as `reader` may see
    /// them, through the same gate as [`DocFetcher::get_document_updates`].
    /// A transaction's own creates acquire cursors only at commit and are
    /// absent from this result.
    async fn get_document_arrivals(
        &self,
        options: &DocumentArrivalOptions,
        reader: &DocumentReader<'_>,
    ) -> Result<DocumentArrivalPage> {
        let _ = (options, reader);
        Err(QueryError::execution(
            "document arrival queries are unsupported",
        ))
    }

    /// Read committed updates in local commit order, as `reader` may see
    /// them. The rows, their documents' deletion state and the access decision
    /// are read in one transaction: this fetcher's own, or one opened for the
    /// page. A provider that cannot read in that transaction decides on live
    /// state, and a document deleted by then is hidden.
    async fn get_document_updates(
        &self,
        options: &DocumentUpdateOptions,
        reader: &DocumentReader<'_>,
    ) -> Result<DocumentUpdatePage> {
        let _ = (options, reader);
        Err(QueryError::execution(
            "document update queries are unsupported",
        ))
    }

    /// The conflicts of a Json field of one document: for each path, the
    /// concurrent edits its winner beat.
    async fn get_json_conflicts(&self, options: &JsonConflictOptions) -> Result<Vec<JsonConflict>> {
        let _ = options;
        Err(QueryError::execution(
            "json conflict queries are unsupported",
        ))
    }

    /// Fetch commits from the _commits system collection.
    ///
    /// This method fetches commit history from the headstore and blockstore.
    /// Default implementation returns an error - implementations that support
    /// commits queries should override this.
    ///
    /// # Arguments
    ///
    /// * `options` - Query options (docID, cid, depth, fieldName filters)
    ///
    /// # Returns
    ///
    /// Commit documents with fields: cid, height, fieldName, docID, delta,
    /// collectionVersionId, links, heads, signature.
    async fn get_commits(&self, options: &CommitsQueryOptions) -> Result<Vec<CommitRow>> {
        let _ = options;
        Err(QueryError::execution(
            "_commits queries are not supported by this fetcher".to_string(),
        ))
    }

    /// Get documents using an index scan.
    ///
    /// This method uses a secondary index to efficiently fetch documents matching
    /// the index scan parameters. It returns deduplicated document IDs and the
    /// raw fetch count (for explain metrics).
    ///
    /// # Arguments
    ///
    /// * `collection_name` - The collection to query
    /// * `params` - Index scan parameters specifying the index and scan type
    ///
    /// # Returns
    ///
    /// An `IndexScanResult` containing:
    /// - Deduplicated document IDs matching the index scan
    /// - Raw fetch count (total index entries scanned, before deduplication)
    ///
    /// The caller can then use `get_by_ids` to fetch the full documents.
    ///
    /// When `params.cursor_seek` is `Some`, the implementation must resolve any
    /// `boundary_doc_id` into its storage-local key suffix, then position the
    /// iterator at `cursor_seek.seek_key`, honoring `inclusive` and `reversed`.
    /// This is used by cursor pagination to seek directly into an index without
    /// offset-scan.
    ///
    /// Default implementation returns an error - implementations that support
    /// index queries should override this.
    async fn get_by_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> Result<IndexScanResult> {
        let _ = (collection_name, params);
        Err(QueryError::execution(
            "Index-based queries are not supported by this fetcher".to_string(),
        ))
    }

    /// For each prefix, the entries of `index_name` whose leading values equal
    /// it, read from the index alone in one call; `None` when this fetcher
    /// can't read entries.
    async fn index_prefix_entries(
        &self,
        collection_name: &str,
        index_name: &str,
        prefixes: &[Vec<document::NormalValue>],
    ) -> Result<Option<Vec<Vec<IndexEntryValues>>>> {
        let _ = (collection_name, index_name, prefixes);
        Ok(None)
    }

    /// The entries of `index_name` for documents outside `known`, stopping
    /// after `limit` of them; `None` when this fetcher can't read entries.
    async fn index_entries_outside(
        &self,
        collection_name: &str,
        index_name: &str,
        known: &RapidHashSet<u64>,
        limit: usize,
    ) -> Result<Option<Vec<IndexEntryValues>>> {
        let _ = (collection_name, index_name, known, limit);
        Ok(None)
    }

    /// Read the documents under an index prefix together with their indexed
    /// values. Callers that need one field from many entries can then avoid a
    /// separate index seek for every document. String keys can be returned
    /// as raw UTF-8 bytes by the storage index.
    async fn get_by_index_prefix_with_values(
        &self,
        _collection_name: &str,
        _index_name: &str,
        _prefix_values: &[NormalValue],
    ) -> Result<Option<Vec<IndexScanEntry>>> {
        Ok(None)
    }

    /// Check if this fetcher supports index-based queries.
    ///
    /// Returns true if `get_by_index_scan` is implemented and functional.
    fn supports_index_queries(&self) -> bool {
        false
    }

    /// The document short IDs `params` names, read from the index alone.
    ///
    /// A caller that has already narrowed a query by an index uses this to
    /// work from those documents instead of the collection. `None` when this
    /// fetcher cannot read index entries, or the index cannot answer at this
    /// snapshot (a reindex is owed), so the caller keeps its own scan.
    async fn index_candidate_short_ids(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> Result<Option<Vec<u64>>> {
        let _ = (collection_name, params);
        Ok(None)
    }

    /// Estimate the index entries `params` would visit, bounded by `cap`.
    ///
    /// Index selection uses this to prefer the most selective usable index.
    /// The estimate ignores limit, offset, cursor, and value filters. Returning
    /// `cap` also covers exhausting the probe budget before completing a count;
    /// it must not make an unfinished scan look cheaper than a completed one.
    /// `None` means this fetcher cannot estimate, so selection uses shape alone.
    async fn estimate_index_scan(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        cap: u64,
    ) -> Result<Option<u64>> {
        let _ = (collection_name, params, cap);
        Ok(None)
    }

    /// Estimate the live document rows a collection scan would visit, bounded
    /// by `cap`.
    ///
    /// Explain prediction uses this to report collection-scan costs without
    /// materializing documents. Returning `cap` can mean the collection has at
    /// least `cap` rows, so prediction marks the estimate bounded.
    async fn estimate_document_scan(
        &self,
        collection_name: &str,
        show_deleted: bool,
        cap: u64,
    ) -> Result<Option<u64>> {
        let _ = (collection_name, show_deleted, cap);
        Ok(None)
    }

    /// Whether `cid` names a state of a branchable collection's own history
    /// rather than a document's version, or `None` when this fetcher cannot
    /// tell.
    ///
    /// Explain prediction uses this to predict a collection CID as a scan and
    /// a document CID as one point read.
    async fn is_collection_cid(&self, cid: &str) -> Result<Option<bool>> {
        let _ = cid;
        Ok(None)
    }

    /// Nearest documents to `query_vector` under a vector index, nearest first.
    ///
    /// Returns document short ids, which is what a scan can be narrowed by,
    /// and how many index entries the search read.
    /// Returns candidates without applying query filters or access checks.
    /// The scan applies those checks, widens the candidate request as needed,
    /// and falls back to a full scan if the index cannot fill the result page.
    ///
    /// Follows the same capability shape as
    /// [`get_by_index_scan`](Self::get_by_index_scan): defaulted to an error
    /// and gated by [`supports_vector_search`](Self::supports_vector_search),
    /// so a fetcher without storage access is never asked.
    async fn vector_search(
        &self,
        collection_name: &str,
        index_id: u32,
        query_vector: &[f64],
        k: usize,
        effort: Option<usize>,
    ) -> Result<VectorCandidates> {
        let _ = (collection_name, index_id, query_vector, k, effort);
        Err(QueryError::execution(
            "Vector search is not supported by this fetcher".to_string(),
        ))
    }

    /// Whether [`vector_search`](Self::vector_search) can be used.
    fn supports_vector_search(&self) -> bool {
        false
    }

    /// Get a document at a specific historical version (CID-based time-travel query).
    ///
    /// This method reconstructs the document as it existed when the commit at `cid`
    /// was created by walking the merkle DAG backwards and replaying CRDT deltas.
    ///
    /// # Arguments
    ///
    /// * `cid` - The CID of the commit to reconstruct state at
    /// * `expected_doc_id` - Optional document ID to validate the CID belongs to
    /// * `caller_identity` - Verified identity requesting the historical data
    ///
    /// # Returns
    ///
    /// The document state at that commit, or an error if:
    /// - The CID is invalid format: `"invalid cid: {parse_error}"`
    /// - The CID doesn't exist or doesn't belong to the document:
    ///   `"cid either does not exist or belong to document"`
    ///
    /// Default implementation returns an error - implementations that support
    /// CID-based queries should override this.
    async fn get_document_at_cid(
        &self,
        cid: &str,
        expected_doc_id: Option<&str>,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        caller_identity: Option<&Did>,
    ) -> Result<Document> {
        let _ = (cid, expected_doc_id, collection, caller_identity);
        Err(QueryError::execution(
            "CID-based time-travel queries are not supported by this fetcher".to_string(),
        ))
    }

    /// Reconstruct documents at the specified CID, scoped to a collection.
    ///
    /// For document-level CIDs, returns a single document.
    /// For collection-level CIDs (branchable collections), returns all
    /// documents visible at that collection state.
    ///
    /// `collection` is the queried collection: documents belonging to
    /// another collection are excluded, so a foreign collection's commit CID
    /// yields an empty result (Go parity).
    ///
    /// Defaulted to an error rather than to a delegation to
    /// [`get_document_at_cid`](Self::get_document_at_cid): that method takes no
    /// scoping, so delegating would return a document the caller then
    /// ACP-checks against the wrong collection. A fetcher supporting CID-based
    /// queries must scope them itself.
    async fn get_documents_at_cid(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        cid: &str,
        expected_doc_id: Option<&str>,
        caller_identity: Option<&Did>,
    ) -> Result<Vec<Document>> {
        let _ = (collection, cid, expected_doc_id, caller_identity);
        Err(QueryError::execution(
            "CID-based time-travel queries are not supported by this fetcher".to_string(),
        ))
    }

    /// Read a related document at the parent version's local history position.
    async fn get_document_at_anchor(
        &self,
        _collection: &std::sync::Arc<schema::CollectionVersion>,
        _doc_id: &str,
        _anchor: HistoricalAnchor<'_>,
        _reader: Option<&Did>,
    ) -> Result<AnchoredDocument> {
        Ok(AnchoredDocument::Unrecorded)
    }

    /// Open a bounded stream over the rows a stored view serves, read a page
    /// at a time from the generation it serves.
    ///
    /// `None` when this fetcher reads no stored view: the view returns no rows.
    async fn open_view_cache_stream(
        &self,
        collection_id: u32,
    ) -> Result<Option<Box<dyn ViewCacheStream>>> {
        let _ = collection_id;
        Ok(None)
    }

    /// Whether queries of the stored view `collection_id` run live now: it was
    /// `OnDemand` before, and no build of it has completed since
    /// (`defra.view.settings.storage.change`).
    async fn view_runs_live(&self, collection_id: u32) -> Result<bool> {
        let _ = collection_id;
        Ok(false)
    }

    /// Compute BM25 scores for documents matching a full-text search query.
    ///
    /// Uses the stored inverted index for the given field to compute scores
    /// without re-tokenizing document text.
    async fn search_fulltext_scored(
        &self,
        collection_name: &str,
        field_name: &str,
        query: &str,
    ) -> Result<RapidHashMap<String, f64>> {
        self.search_fulltext_scored_within(collection_name, field_name, query, None)
            .await
    }

    /// [`Self::search_fulltext_scored`] over `candidates` alone when they are
    /// given: the documents the query's other conditions already selected.
    ///
    /// A filtered BM25 query knows which documents it can return before it
    /// scores anything, so the search reads those documents' postings instead
    /// of the whole collection's. Scores are unchanged: a document's score is
    /// its own postings and the corpus-wide statistics, and neither depends on
    /// the candidate set. The candidates must therefore be a superset of the
    /// query's possible answers.
    ///
    /// `None` scores every matching document, which is the answer when nothing
    /// narrows the query.
    async fn search_fulltext_scored_within(
        &self,
        collection_name: &str,
        field_name: &str,
        query: &str,
        candidates: Option<&[u64]>,
    ) -> Result<RapidHashMap<String, f64>> {
        let _ = (collection_name, field_name, query, candidates);
        Ok(RapidHashMap::new())
    }

    /// Open a pull-based bounded raw collection stream without hydrating `Document` objects.
    ///
    /// Implementations MUST verify on the snapshot-loaded collection that its
    /// `version_id` equals `expected_version_id` and that it is eligible for raw
    /// execution (`is_sagax_eligible_collection`); returning `Ok(None)` otherwise.
    async fn open_raw_collection_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        let _ = (
            collection_name,
            expected_version_id,
            show_deleted,
            need_doc_id,
            limit_hint,
        );
        Ok(None)
    }

    /// The bytes of a Blob value one document holds.
    async fn blob_bytes(&self, _request: &BlobRequest) -> Result<BlobHeld<Vec<u8>>> {
        Err(storage::Error::Other("this fetcher cannot read Blob pieces".to_string()).into())
    }

    /// Whether every piece of `source` is `doc_id`'s on this node.
    async fn blob_local(&self, _doc_id: &str, _source: &BlobSource) -> Result<bool> {
        Err(storage::Error::Other("this fetcher cannot read Blob pieces".to_string()).into())
    }

    /// Open a pull-based bounded raw index stream (matching index entries joined with raw
    /// storage blobs and late `_docID` resolution inside one snapshot).
    ///
    /// Implementations MUST verify on the snapshot-loaded collection that its
    /// `version_id` equals `expected_version_id` and that it is eligible for raw
    /// execution (`is_sagax_eligible_collection`); returning `Ok(None)` otherwise.
    async fn open_raw_index_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        params: &IndexScanParams,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        let _ = (
            collection_name,
            expected_version_id,
            params,
            show_deleted,
            need_doc_id,
            limit_hint,
        );
        Ok(None)
    }
}

/// Options for _commits queries
#[derive(Debug, Clone, Default)]
pub struct CommitsQueryOptions {
    /// Filter by document ID
    pub doc_id: Option<String>,
    /// Filter by specific CID
    pub cid: Option<String>,
    /// Maximum depth to traverse (None = unlimited)
    pub depth: Option<u64>,
    /// Inclusive minimum commit height for indexed range scans
    pub height_start: Option<u64>,
    /// Exclusive maximum commit height for indexed range scans
    pub height_end: Option<u64>,
    /// Filter by field name
    pub field_name: Option<String>,
}

/// Provides collection schemas on-demand.
///
/// This trait abstracts collection resolution, allowing the QueryRunner to
pub use crate::collection_provider::{
    CollectionProvider, SchemaEpoch, StaticCollectionProvider, ViewStamp,
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Overrides only the single-document CID method, as an out-of-tree fetcher
    /// reasonably might.
    struct SingleDocOnlyFetcher;

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl DocFetcher for SingleDocOnlyFetcher {
        async fn get_all(&self, _collection_name: &str) -> Result<Vec<Document>> {
            unreachable!()
        }

        async fn stream_by_doc_short_ids(
            &self,
            _collection_name: &str,
            _doc_short_ids: &[u64],
            _show_deleted: bool,
        ) -> Result<Box<dyn DocStream>> {
            unreachable!()
        }

        async fn stream_all_with_deleted(
            &self,
            _collection_name: &str,
            _show_deleted: bool,
        ) -> Result<Box<dyn DocStream>> {
            unreachable!()
        }

        async fn get_by_ids(
            &self,
            _collection_name: &str,
            _doc_ids: &[String],
        ) -> Result<FetchByIdsResult> {
            unreachable!()
        }

        async fn get_by_field_value(
            &self,
            _collection_name: &str,
            _field_name: &str,
            _value: &str,
        ) -> Result<Vec<Document>> {
            unreachable!()
        }

        async fn get_document_at_cid(
            &self,
            _cid: &str,
            _expected_doc_id: Option<&str>,
            _collection: &std::sync::Arc<schema::CollectionVersion>,
            _caller_identity: Option<&Did>,
        ) -> Result<Document> {
            Ok(crate::test_utils::test_doc(&[]))
        }
    }

    /// The defaulted collection-scoped fetch cannot honour `collection_short_id`,
    /// so it must refuse rather than hand back a document the query runner would
    /// then ACP-check against the wrong collection.
    #[test]
    fn defaulted_documents_at_cid_does_not_return_unscoped_documents() {
        workers::block_on(async {
            let result = SingleDocOnlyFetcher
                .get_documents_at_cid(
                    &std::sync::Arc::new(crate::test_utils::test_collection(&[])),
                    "bafy",
                    None,
                    None,
                )
                .await;

            assert!(result.is_err(), "expected refusal, got {result:?}");
        })
        .unwrap()
    }
}

/// Which Json field of which document `_jsonConflicts` reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonConflictOptions {
    pub collection: String,
    pub doc_id: String,
    pub field: String,
}

/// One edit that lost a race at a path of a Json field.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonConflict {
    /// The path, as its keys; empty for the field itself.
    pub path: Vec<String>,
    /// The block that made the edit, when this node can name it.
    pub cid: Option<String>,
    /// The block's priority, as `_commits` reports it.
    pub height: u64,
    /// What the edit wrote: a value, `{}` for a map, nothing for a delete.
    pub value: Option<serde_json::Value>,
    pub deleted: bool,
}

/// Node-local first materialization order, never a cross-replica creation clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentArrivalOptions {
    /// Collection name; cursors belong to this collection on this receiving node.
    pub collection: String,
    /// Exclusive lower bound. Zero begins history retained since installation.
    pub after: u64,
    /// Maximum raw entries examined before document authorization filtering.
    pub limit: u64,
    /// Direct lookups, ordered by cursor, for request admission within a transaction.
    pub doc_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentArrivalPage {
    /// High-water mark in the same transaction snapshot as the entries, including own writes.
    pub head: u64,
    /// Last examined position, including entries omitted by authorization.
    /// An empty filtered page reaches `head`; it does not imply missing history.
    pub next: u64,
    pub entries: Vec<DocumentArrival>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentArrival {
    pub cursor: u64,
    pub doc_id: String,
}

/// A node-local update cursor, scoped to one collection. Updates made before
/// the journal was installed are not reconstructed from historical blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentUpdateOptions {
    /// Collection whose local update journal is read.
    pub collection: String,
    /// Exclusive checkpoint in the local journal.
    pub after: u64,
    /// Maximum raw rows examined before authorization filtering.
    pub limit: u64,
}

/// Who reads a page of the update journal, and what decides for them.
pub struct DocumentReader<'request> {
    /// The request the page serves.
    pub context: &'request defra_core::RequestContext,
    /// The provider that decides document access. The fetcher binds it to
    /// the page's transaction when it can be bound.
    pub acp: &'request dyn acp::DocumentACP,
    /// Registrations the page's transaction still owes the provider.
    pub projection: Option<&'request crate::txn::AcpRegistrationProjection>,
    /// The caller.
    pub identity: &'request acp::Identity,
}

/// A page observed in one transaction snapshot. `next` includes rows hidden
/// by authorization or by a deleted document, and an empty page therefore
/// need not mean an empty log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentUpdatePage {
    /// Highest committed cursor in this snapshot.
    pub head: u64,
    /// Last scanned cursor, including rows not visible to the caller.
    pub next: u64,
    /// Updates the caller is permitted to read.
    pub entries: Vec<DocumentUpdate>,
}

/// Identity of one locally committed document update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentUpdate {
    /// Local commit-order position.
    pub cursor: u64,
    /// The updated document.
    pub doc_id: String,
    /// Composite block identifying this update.
    pub cid: String,
}
