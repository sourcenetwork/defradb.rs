//! Zero-copy bounded streaming raw `DFV\x01` & index scan streams for `db` fetchers.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use datastore::NamespaceView;
use document::NormalValue;
use lens::TransformStore;
use query::error::{QueryError, Result};
use query::fetcher::{RawDocEntry, RawDocStream};
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use rapidhash::{HashSetExt, RapidHashSet};
use storage::corekv::{IterOptions, Iterator as KvIterator, KvPair};
use storage::index::{ExactMatchIterator, IndexEntry, IndexIterator, RangeIterator};
use storage::keys::doc_id_index::decode_doc_short_id;
use tracing::warn;

use crate::collection::loader::get_collection_with_lazy_load_query;
use crate::collection::Collection;
use crate::database::DB;
use crate::index::IndexManager;
use crate::read::deleted_cursor::DeletedCursor;
use crate::txn::{DbTxn, LentTxn};

/// Hard ceiling on distinct document short IDs tracked during multi-key index scans
/// (`InScan`, composite indexes, array indexes). Prevents unbounded dedup growth.
pub const MAX_INDEX_DEDUP_IDS: usize = 131_072;

async fn resolve_doc_ids_with_store(
    systemstore: &NamespaceView,
    short_ids: &[u64],
) -> Result<Vec<Option<String>>> {
    let mut out = Vec::with_capacity(short_ids.len());
    for &sid in short_ids {
        let id = crate::docid::map::get_doc_id(systemstore, sid)
            .await
            .map_err(|e| QueryError::execution(format!("doc_id lookup error: {e}")))?;
        out.push(id);
    }
    Ok(out)
}

async fn next_doc_entry_meta(
    collection: &Collection,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    short_id: u64,
    show_deleted: bool,
    need_doc_id: bool,
    no_markers: bool,
) -> Result<Option<(bool, Option<String>)>> {
    let deleted = !no_markers
        && collection
            .is_deleted(datastore, short_id)
            .await
            .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;
    if deleted && !show_deleted {
        return Ok(None);
    }
    let doc_id = if need_doc_id {
        let Some(id) = crate::docid::map::get_doc_id(systemstore, short_id)
            .await
            .map_err(|e| QueryError::execution(format!("doc_id lookup error: {e}")))?
        else {
            return Ok(None);
        };
        Some(id)
    } else {
        None
    };
    Ok(Some((deleted, doc_id)))
}

fn push_within(
    page: &mut Vec<RawDocEntry>,
    page_bytes: &mut usize,
    byte_cap: usize,
    entry: RawDocEntry,
    held: &mut Option<RawDocEntry>,
) -> bool {
    let bytes = entry.raw_bytes.len();
    if !page.is_empty() && page_bytes.saturating_add(bytes) > byte_cap {
        *held = Some(entry);
        return false;
    }
    *page_bytes = page_bytes.saturating_add(bytes);
    page.push(entry);
    true
}

fn start_page(
    page: &mut Vec<RawDocEntry>,
    page_bytes: &mut usize,
    held: &mut Option<RawDocEntry>,
    remaining: &mut Option<usize>,
) {
    if let Some(entry) = held.take() {
        *page_bytes = entry.raw_bytes.len();
        page.push(entry);
        if let Some(rem) = remaining {
            *rem = rem.saturating_sub(1);
        }
    }
}

/// Pull-based bounded page stream over raw `DFV\x01`/CBOR collection blobs.
pub(crate) struct RawCollectionStream {
    collection: Collection,
    datastore: NamespaceView,
    systemstore: NamespaceView,
    acpstore: NamespaceView,
    read_only: bool,
    iter: Option<Box<dyn KvIterator>>,
    prefix_len: usize,
    show_deleted: bool,
    need_doc_id: bool,
    remaining: Option<usize>,
    exhausted: bool,
    deleted: Option<DeletedCursor>,
    buffer: Vec<KvPair>,
    buffer_pos: usize,
    source_done: bool,
    held: Option<RawDocEntry>,
}

impl RawCollectionStream {
    #[allow(clippy::too_many_arguments)]
    async fn open(
        collection: Collection,
        datastore: NamespaceView,
        systemstore: NamespaceView,
        acpstore: NamespaceView,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
        read_only: bool,
    ) -> Result<Self> {
        let prefix = collection.collection_key_prefix();
        let prefix_len = prefix.len();
        let iter = datastore
            .iterator(IterOptions::new().with_prefix(prefix))
            .await
            .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;
        Ok(Self {
            collection,
            datastore,
            systemstore,
            acpstore,
            read_only,
            iter: Some(iter),
            prefix_len,
            show_deleted,
            need_doc_id,
            remaining: limit_hint,
            exhausted: false,
            // A writable transaction must point-read each visited document's deletion marker so a
            // concurrent delete conflicts at commit; only read-only snapshots may use the
            // keys-only `DeletedCursor` iterator.
            deleted: read_only.then(DeletedCursor::new),
            buffer: Vec::new(),
            buffer_pos: 0,
            source_done: false,
            held: None,
        })
    }

    async fn close_iters(&mut self) -> Result<()> {
        self.buffer.clear();
        self.buffer_pos = 0;
        if let Some(cursor) = self.deleted.as_mut() {
            cursor.close().await?;
        }
        if let Some(mut iter) = self.iter.take() {
            iter.close()
                .await
                .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;
        }
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl RawDocStream for RawCollectionStream {
    async fn next_page(&mut self, max_docs: usize, max_bytes: usize) -> Result<Vec<RawDocEntry>> {
        if self.exhausted || self.remaining == Some(0) {
            self.exhausted = true;
            return Ok(Vec::new());
        }
        if self.iter.is_none() {
            self.exhausted = true;
            return Ok(Vec::new());
        }

        let doc_cap = max_docs.max(1);
        let byte_cap = max_bytes.max(1);
        let mut page = Vec::with_capacity(doc_cap.min(self.remaining.unwrap_or(doc_cap)));
        let mut page_bytes = 0usize;
        start_page(
            &mut page,
            &mut page_bytes,
            &mut self.held,
            &mut self.remaining,
        );

        let mut inspected = 0usize;
        while page.len() < doc_cap && (page.is_empty() || page_bytes < byte_cap) {
            if self.remaining == Some(0) {
                self.exhausted = true;
                break;
            }
            if inspected >= doc_cap {
                inspected = 0;
                workers::yield_now().await;
            }
            if self.buffer_pos == self.buffer.len() {
                self.buffer.clear();
                self.buffer_pos = 0;
                if self.source_done {
                    self.exhausted = true;
                    break;
                }
                let want = (doc_cap - page.len()).min(self.remaining.unwrap_or(usize::MAX));
                let Some(iter) = self.iter.as_mut() else {
                    self.exhausted = true;
                    break;
                };
                let more = iter
                    .next_page(want, byte_cap, &mut self.buffer)
                    .await
                    .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;
                self.source_done = !more;
                continue;
            }
            inspected += 1;
            let pair = &mut self.buffer[self.buffer_pos];
            self.buffer_pos += 1;
            let Ok(short_id) = decode_doc_short_id(&pair.key[self.prefix_len..]) else {
                continue;
            };
            let deleted = match self.deleted.as_mut() {
                Some(cursor) => {
                    cursor
                        .is_deleted(&self.collection, &self.datastore, short_id)
                        .await?
                }
                None => self
                    .collection
                    .is_deleted(&self.datastore, short_id)
                    .await
                    .map_err(|e| QueryError::execution(format!("storage error: {e}")))?,
            };
            if deleted && !self.show_deleted {
                continue;
            }
            let doc_id = if self.need_doc_id {
                let Some(id) = crate::docid::map::get_doc_id(&self.systemstore, short_id)
                    .await
                    .map_err(|e| QueryError::execution(format!("doc_id lookup error: {e}")))?
                else {
                    continue;
                };
                Some(id)
            } else {
                None
            };
            let raw_bytes = std::mem::take(&mut pair.value);
            let entry = RawDocEntry {
                short_id,
                raw_bytes,
                deleted,
                doc_id,
            };
            if !push_within(&mut page, &mut page_bytes, byte_cap, entry, &mut self.held) {
                break;
            }
            if let Some(ref mut rem) = self.remaining {
                *rem = rem.saturating_sub(1);
            }
        }
        if self.exhausted {
            self.close_iters().await?;
        }
        Ok(page)
    }

    async fn resolve_doc_ids(&mut self, short_ids: &[u64]) -> Result<Vec<Option<String>>> {
        resolve_doc_ids_with_store(&self.systemstore, short_ids).await
    }

    fn open_access_session(
        &self,
        acp: &Arc<dyn acp::DocumentACP>,
        scope: &acp::ReadAccessScope,
    ) -> Option<Box<dyn acp::ReadAccessSession>> {
        let mut bound_scope = scope.clone();
        bound_scope.read_only = self.read_only;
        Some(acp::open_read_session(
            acp.clone(),
            bound_scope,
            Some(self.acpstore.clone()),
        ))
    }

    async fn close(&mut self) -> Result<()> {
        self.exhausted = true;
        self.held = None;
        self.close_iters().await
    }
}

enum ActiveIndexIter {
    Exact(ExactMatchIterator),
    Range(RangeIterator),
}

impl ActiveIndexIter {
    async fn next(&mut self) -> Result<Option<IndexEntry>> {
        match self {
            Self::Exact(it) => it
                .next()
                .await
                .map_err(|e| QueryError::execution(format!("index iteration error: {e}"))),
            Self::Range(it) => it
                .next()
                .await
                .map_err(|e| QueryError::execution(format!("index iteration error: {e}"))),
        }
    }

    async fn close(&mut self) -> Result<()> {
        match self {
            Self::Exact(it) => it
                .close()
                .await
                .map_err(|e| QueryError::execution(format!("index iteration error: {e}"))),
            Self::Range(it) => it
                .close()
                .await
                .map_err(|e| QueryError::execution(format!("index iteration error: {e}"))),
        }
    }
}

struct InScanState {
    index_manager: IndexManager,
    lens_store: Option<Arc<dyn TransformStore>>,
    pending: VecDeque<NormalValue>,
    suffix_values: Vec<NormalValue>,
    is_composite: bool,
    has_full_key: bool,
}

/// Pull-based bounded page stream over an index joined with raw collection blobs.
pub(crate) struct RawIndexStream {
    collection: Collection,
    datastore: NamespaceView,
    systemstore: NamespaceView,
    acpstore: NamespaceView,
    read_only: bool,
    params: IndexScanParams,
    active_iter: Option<ActiveIndexIter>,
    in_pending: Option<InScanState>,
    seen: Option<RapidHashSet<u64>>,
    show_deleted: bool,
    need_doc_id: bool,
    remaining: Option<usize>,
    exhausted: bool,
    deleted: DeletedCursor,
    no_markers: Option<bool>,
    dedup_limit: usize,
    held: Option<RawDocEntry>,
}

/// Configuration options for opening a [`RawIndexStream`].
pub(crate) struct RawIndexStreamOpts<'a> {
    pub(crate) show_deleted: bool,
    pub(crate) need_doc_id: bool,
    pub(crate) limit_hint: Option<usize>,
    pub(crate) lens_store: Option<&'a Arc<dyn TransformStore>>,
    pub(crate) check_owed: bool,
    pub(crate) dedup_limit: usize,
}

impl RawIndexStream {
    async fn open(
        collection: Collection,
        datastore: NamespaceView,
        systemstore: NamespaceView,
        acpstore: NamespaceView,
        params: &IndexScanParams,
        opts: RawIndexStreamOpts<'_>,
        read_only: bool,
    ) -> Result<Option<Self>> {
        let RawIndexStreamOpts {
            show_deleted,
            need_doc_id,
            limit_hint,
            lens_store,
            check_owed: _,
            dedup_limit,
        } = opts;
        let short_id = collection.resolved_root_id();
        // A plan is lowered against the cached collection and the stream opens
        // at its own snapshot. An index dropped in between is gone from this
        // snapshot while the version still matches, so the plan is stale: the
        // read declines and the caller replans instead of failing a request
        // the ordinary path answers.
        let Some(at) = collection
            .write_indexes()
            .iter()
            .position(|desc| desc.name == params.index_name)
        else {
            return Ok(None);
        };
        let index_manager = IndexManager::from_indexes(
            short_id,
            collection.schema(),
            &collection.write_indexes()[at..=at],
            collection.crdts(),
        )
        .map_err(|e| QueryError::execution(format!("failed to create index manager: {e}")))?;

        let index = index_manager
            .read_index(
                &datastore,
                &systemstore,
                lens_store,
                &collection,
                &params.index_name,
            )
            .await
            .map_err(|e| QueryError::execution(e.to_string()))?
            .ok_or_else(|| {
                QueryError::execution(format!(
                    "index '{}' not found on collection '{}'",
                    params.index_name,
                    collection.name()
                ))
            })?;

        let is_composite = index.description().fields.len() > 1;
        let is_array = index.description().fields.iter().any(|f| {
            collection
                .schema()
                .field_by_name(&f.name)
                .is_some_and(|desc| desc.kind.is_array())
        });
        let is_in_scan = matches!(params.scan_type, IndexScanType::InScan { .. });
        let seen = if is_composite || is_array || is_in_scan {
            Some(RapidHashSet::new())
        } else {
            None
        };

        let mut active_iter = None;
        let mut in_pending = None;

        match &params.scan_type {
            IndexScanType::ExactMatch { values } => {
                let iter = index
                    .get(&datastore, values)
                    .await
                    .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                active_iter = Some(ActiveIndexIter::Exact(iter));
            }
            IndexScanType::PrefixScan {
                prefix_values,
                reverse,
            } => {
                let iter = index
                    .scan_prefix(&datastore, prefix_values, *reverse)
                    .await
                    .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                active_iter = Some(ActiveIndexIter::Range(iter));
            }
            IndexScanType::RangeScan {
                prefix_values,
                lower,
                upper,
                reverse,
            } => {
                let iter = index
                    .scan_range(
                        &datastore,
                        prefix_values,
                        lower.clone(),
                        upper.clone(),
                        *reverse,
                    )
                    .await
                    .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                active_iter = Some(ActiveIndexIter::Range(iter));
            }
            IndexScanType::InScan {
                values,
                suffix_values,
            } => {
                let mut pending = VecDeque::with_capacity(values.len());
                for val in values {
                    if !pending.contains(val) {
                        pending.push_back(val.clone());
                    }
                }
                let has_full_key = !suffix_values.is_empty()
                    && suffix_values.len() == index.description().fields.len() - 1;
                let lens_cloned = lens_store.cloned();
                drop(index);
                in_pending = Some(InScanState {
                    index_manager,
                    lens_store: lens_cloned,
                    pending,
                    suffix_values: suffix_values.clone(),
                    is_composite,
                    has_full_key,
                });
            }
            IndexScanType::OrScan { .. } | _ => {
                return Ok(None);
            }
        }

        let remaining = limit_hint.or_else(|| {
            params
                .limit
                .map(|l| (l as usize).saturating_add(params.offset as usize))
        });

        Ok(Some(Self {
            collection,
            datastore,
            systemstore,
            acpstore,
            read_only,
            params: params.clone(),
            active_iter,
            in_pending,
            seen,
            show_deleted,
            need_doc_id,
            remaining,
            exhausted: false,
            deleted: DeletedCursor::new(),
            // A writable transaction must point-read each matched document's deletion marker so a
            // concurrent delete conflicts at commit; only read-only snapshots may elide it via a
            // prefix probe.
            no_markers: (!read_only).then_some(false),
            dedup_limit,
            held: None,
        }))
    }

    async fn next_matching_short_id(&mut self) -> Result<Option<u64>> {
        loop {
            if let Some(ref mut iter) = self.active_iter {
                match iter.next().await? {
                    Some(entry) => {
                        if let Some(ref filter) = self.params.value_filter {
                            if let Some(first_value) = entry.values.first() {
                                if !filter.matches_value(first_value) {
                                    continue;
                                }
                            }
                        }
                        if let Some(ref mut seen) = self.seen {
                            if seen.contains(&entry.doc_short_id) {
                                continue;
                            }
                            if seen.len() >= self.dedup_limit {
                                return Err(QueryError::IndexScanOutgrown);
                            }
                            seen.insert(entry.doc_short_id);
                        }
                        return Ok(Some(entry.doc_short_id));
                    }
                    None => {
                        let _ = iter.close().await;
                        self.active_iter = None;
                    }
                }
            } else if let Some(ref mut in_state) = self.in_pending {
                let Some(value) = in_state.pending.pop_front() else {
                    self.in_pending = None;
                    self.exhausted = true;
                    return Ok(None);
                };
                let index = in_state
                    .index_manager
                    .read_index(
                        &self.datastore,
                        &self.systemstore,
                        in_state.lens_store.as_ref(),
                        &self.collection,
                        &self.params.index_name,
                    )
                    .await
                    .map_err(|e| QueryError::execution(e.to_string()))?
                    .ok_or_else(|| {
                        QueryError::execution(format!(
                            "index '{}' not found on collection '{}'",
                            self.params.index_name,
                            self.collection.name()
                        ))
                    })?;
                if in_state.has_full_key {
                    let mut key_values = Vec::with_capacity(1 + in_state.suffix_values.len());
                    key_values.push(value);
                    key_values.extend(in_state.suffix_values.iter().cloned());
                    let iter = index
                        .get(&self.datastore, &key_values)
                        .await
                        .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                    self.active_iter = Some(ActiveIndexIter::Exact(iter));
                } else if in_state.is_composite {
                    let iter = index
                        .scan_prefix(&self.datastore, &[value], false)
                        .await
                        .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                    self.active_iter = Some(ActiveIndexIter::Range(iter));
                } else {
                    let iter = index
                        .get(&self.datastore, &[value])
                        .await
                        .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                    self.active_iter = Some(ActiveIndexIter::Exact(iter));
                }
            } else {
                self.exhausted = true;
                return Ok(None);
            }
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl RawDocStream for RawIndexStream {
    async fn next_page(&mut self, max_docs: usize, max_bytes: usize) -> Result<Vec<RawDocEntry>> {
        if self.exhausted || self.remaining == Some(0) {
            self.exhausted = true;
            return Ok(Vec::new());
        }

        let doc_cap = max_docs.max(1);
        let byte_cap = max_bytes.max(1);
        let mut page = Vec::new();
        let mut page_bytes = 0usize;
        start_page(
            &mut page,
            &mut page_bytes,
            &mut self.held,
            &mut self.remaining,
        );

        let mut inspected = 0usize;
        while page.len() < doc_cap && (page.is_empty() || page_bytes < byte_cap) {
            if self.remaining == Some(0) {
                self.exhausted = true;
                break;
            }
            if inspected >= doc_cap {
                inspected = 0;
                workers::yield_now().await;
            }
            let Some(short_id) = self.next_matching_short_id().await? else {
                break;
            };
            inspected += 1;
            let no_markers = match self.no_markers {
                Some(known) => known,
                None => {
                    let known = self
                        .deleted
                        .has_no_markers(&self.collection, &self.datastore)
                        .await?;
                    self.no_markers = Some(known);
                    known
                }
            };
            let Some((deleted, doc_id)) = next_doc_entry_meta(
                &self.collection,
                &self.datastore,
                &self.systemstore,
                short_id,
                self.show_deleted,
                self.need_doc_id,
                no_markers,
            )
            .await?
            else {
                continue;
            };
            let Some(raw_bytes) = self
                .datastore
                .get(&self.collection.doc_key(short_id))
                .await
                .map_err(|e| QueryError::execution(format!("storage error: {e}")))?
            else {
                continue;
            };
            let entry = RawDocEntry {
                short_id,
                raw_bytes,
                deleted,
                doc_id,
            };
            if !push_within(&mut page, &mut page_bytes, byte_cap, entry, &mut self.held) {
                break;
            }
            if let Some(ref mut rem) = self.remaining {
                *rem = rem.saturating_sub(1);
            }
        }
        Ok(page)
    }

    async fn resolve_doc_ids(&mut self, short_ids: &[u64]) -> Result<Vec<Option<String>>> {
        resolve_doc_ids_with_store(&self.systemstore, short_ids).await
    }

    fn open_access_session(
        &self,
        acp: &Arc<dyn acp::DocumentACP>,
        scope: &acp::ReadAccessScope,
    ) -> Option<Box<dyn acp::ReadAccessSession>> {
        let mut bound_scope = scope.clone();
        bound_scope.read_only = self.read_only;
        Some(acp::open_read_session(
            acp.clone(),
            bound_scope,
            Some(self.acpstore.clone()),
        ))
    }

    async fn close(&mut self) -> Result<()> {
        self.exhausted = true;
        self.held = None;
        self.in_pending = None;
        self.deleted.close().await?;
        if let Some(mut iter) = self.active_iter.take() {
            iter.close().await?;
        }
        Ok(())
    }
}

/// Wrapper keeping one read-only [`DbTxn`] alive across streamed pages and late
/// `_docID` resolution for auto-commit fetchers, releasing `inner` before `txn.discard()`.
pub(crate) struct AutoCommitRawStream {
    inner: Option<Box<dyn RawDocStream>>,
    txn: Option<DbTxn>,
}

impl AutoCommitRawStream {
    fn new(inner: Box<dyn RawDocStream>, txn: DbTxn) -> Self {
        Self {
            inner: Some(inner),
            txn: Some(txn),
        }
    }

    fn release_read_txn(&mut self) {
        self.inner = None;
        if let Some(txn) = self.txn.take() {
            if let Err(e) = txn.discard() {
                warn!(error = %e, "failed to discard auto-commit raw stream transaction");
            }
        }
    }
}

impl Drop for AutoCommitRawStream {
    fn drop(&mut self) {
        self.release_read_txn();
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl RawDocStream for AutoCommitRawStream {
    async fn next_page(&mut self, max_docs: usize, max_bytes: usize) -> Result<Vec<RawDocEntry>> {
        match self.inner.as_mut() {
            Some(inner) => inner.next_page(max_docs, max_bytes).await,
            None => Ok(Vec::new()),
        }
    }

    async fn resolve_doc_ids(&mut self, short_ids: &[u64]) -> Result<Vec<Option<String>>> {
        match self.inner.as_mut() {
            Some(inner) => inner.resolve_doc_ids(short_ids).await,
            None => Ok(vec![None; short_ids.len()]),
        }
    }

    fn open_access_session(
        &self,
        acp: &Arc<dyn acp::DocumentACP>,
        scope: &acp::ReadAccessScope,
    ) -> Option<Box<dyn acp::ReadAccessSession>> {
        self.inner
            .as_ref()
            .and_then(|inner| inner.open_access_session(acp, scope))
    }

    async fn close(&mut self) -> Result<()> {
        let closed = match self.inner.take() {
            Some(mut inner) => inner.close().await,
            None => Ok(()),
        };
        self.release_read_txn();
        closed
    }
}

/// Verify on the snapshot-loaded `collection` that its version matches what
/// the query was lowered against and that it has no ACP policy, bound policy
/// CID, view query, chunk parent, or embedded-only flag.
pub(crate) fn raw_stream_matches(collection: &Collection, expected_version_id: &str) -> bool {
    let schema = collection.schema();
    schema.version_id == expected_version_id
        && query::sagax_bridge::is_sagax_eligible_collection(schema)
}

/// A read-only transaction with a collection loaded in it: the collection a caller checks is the
/// one its stream reads, at the stream's own snapshot.
pub(crate) struct AutocommitScope {
    txn: DbTxn,
    collection: Collection,
    datastore: NamespaceView,
    systemstore: NamespaceView,
    acpstore: NamespaceView,
}

impl AutocommitScope {
    pub(crate) async fn begin(
        db: &Arc<DB>,
        collection_name: &str,
        expected_version_id: &str,
    ) -> Result<Option<Self>> {
        let txn = db
            .new_txn(true)
            .await
            .map_err(|e| QueryError::execution(format!("failed to create txn: {e}")))?;
        let acpstore = match txn.acpstore() {
            Ok(store) => store,
            Err(e) => {
                let _ = txn.discard();
                return Err(QueryError::execution(format!(
                    "failed to open acpstore: {e}"
                )));
            }
        };
        match get_collection_with_lazy_load_query(&txn, collection_name).await {
            Ok((collection, datastore, systemstore)) => {
                if !raw_stream_matches(&collection, expected_version_id) {
                    drop(datastore);
                    drop(systemstore);
                    drop(acpstore);
                    let _ = txn.discard();
                    return Ok(None);
                }
                Ok(Some(Self {
                    txn,
                    collection,
                    datastore,
                    systemstore,
                    acpstore,
                }))
            }
            Err(e) => {
                drop(acpstore);
                let _ = txn.discard();
                Err(e)
            }
        }
    }

    pub(crate) fn collection(&self) -> &Collection {
        &self.collection
    }

    pub(crate) fn systemstore(&self) -> &NamespaceView {
        &self.systemstore
    }

    /// The committed schema version this scope's snapshot answers, `None` when
    /// no committed version names its view (its own catalog writes, which a
    /// read-only scope makes none of).
    pub(crate) async fn schema_version(&self) -> Result<Option<u64>> {
        self.txn
            .schema_version()
            .await
            .map_err(|e| QueryError::execution(format!("failed to read schema version: {e}")))
    }

    pub(crate) fn discard(self) {
        drop(self.datastore);
        drop(self.systemstore);
        drop(self.acpstore);
        let _ = self.txn.discard();
    }

    pub(crate) async fn collection_stream(
        self,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        let Self {
            txn,
            collection,
            datastore,
            systemstore,
            acpstore,
        } = self;
        match RawCollectionStream::open(
            collection,
            datastore,
            systemstore,
            acpstore,
            show_deleted,
            need_doc_id,
            limit_hint,
            true,
        )
        .await
        {
            Ok(stream) => Ok(Some(Box::new(AutoCommitRawStream::new(
                Box::new(stream),
                txn,
            )))),
            Err(e) => {
                let _ = txn.discard();
                Err(e)
            }
        }
    }

    pub(crate) async fn index_stream(
        self,
        params: &IndexScanParams,
        opts: RawIndexStreamOpts<'_>,
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        let Self {
            txn,
            collection,
            datastore,
            systemstore,
            acpstore,
        } = self;
        let stream_res = async {
            if opts.check_owed {
                let owed = crate::definition::migration::reindex_owed(
                    &systemstore,
                    &collection.schema().collection_id,
                )
                .await
                .map_err(|e| QueryError::execution(format!("owed reindex read: {e}")))?;
                if owed {
                    return Ok(None);
                }
            }
            let maybe_stream = RawIndexStream::open(
                collection,
                datastore,
                systemstore,
                acpstore,
                params,
                opts,
                true,
            )
            .await?;
            Ok(maybe_stream.map(|s| Box::new(s) as Box<dyn RawDocStream>))
        }
        .await;
        match stream_res {
            Ok(Some(inner)) => Ok(Some(Box::new(AutoCommitRawStream::new(inner, txn)))),
            Ok(None) => {
                let _ = txn.discard();
                Ok(None)
            }
            Err(e) => {
                let _ = txn.discard();
                Err(e)
            }
        }
    }
}

pub(crate) async fn open_autocommit_raw_collection_stream(
    db: &Arc<DB>,
    collection_name: &str,
    expected_version_id: &str,
    show_deleted: bool,
    need_doc_id: bool,
    limit_hint: Option<usize>,
) -> Result<Option<Box<dyn RawDocStream>>> {
    let Some(scope) = AutocommitScope::begin(db, collection_name, expected_version_id).await?
    else {
        return Ok(None);
    };
    scope
        .collection_stream(show_deleted, need_doc_id, limit_hint)
        .await
}

pub(crate) async fn open_autocommit_raw_index_stream(
    db: &Arc<DB>,
    collection_name: &str,
    expected_version_id: &str,
    params: &IndexScanParams,
    opts: RawIndexStreamOpts<'_>,
) -> Result<Option<Box<dyn RawDocStream>>> {
    let Some(scope) = AutocommitScope::begin(db, collection_name, expected_version_id).await?
    else {
        return Ok(None);
    };
    scope.index_stream(params, opts).await
}

pub(crate) async fn open_txn_raw_collection_stream(
    txn: &LentTxn,
    collection_name: &str,
    expected_version_id: &str,
    show_deleted: bool,
    need_doc_id: bool,
    limit_hint: Option<usize>,
) -> Result<Option<Box<dyn RawDocStream>>> {
    let (collection, datastore, systemstore) =
        get_collection_with_lazy_load_query(txn, collection_name).await?;
    if !raw_stream_matches(&collection, expected_version_id) {
        return Ok(None);
    }
    let read_only = txn.is_readonly().unwrap_or(false);
    let acpstore = txn
        .acpstore()
        .map_err(|e| QueryError::execution(format!("failed to open acpstore: {e}")))?;
    let stream = RawCollectionStream::open(
        collection,
        datastore,
        systemstore,
        acpstore,
        show_deleted,
        need_doc_id,
        limit_hint,
        read_only,
    )
    .await?;
    Ok(Some(Box::new(stream)))
}

pub(crate) async fn open_txn_raw_index_stream(
    txn: &LentTxn,
    collection_name: &str,
    expected_version_id: &str,
    params: &IndexScanParams,
    opts: RawIndexStreamOpts<'_>,
) -> Result<Option<Box<dyn RawDocStream>>> {
    let (collection, datastore, systemstore) =
        get_collection_with_lazy_load_query(txn, collection_name).await?;
    if !raw_stream_matches(&collection, expected_version_id) {
        return Ok(None);
    }
    if opts.check_owed {
        let owed = crate::definition::migration::reindex_owed(
            &systemstore,
            &collection.schema().collection_id,
        )
        .await
        .map_err(|e| QueryError::execution(format!("owed reindex read: {e}")))?;
        if owed {
            return Ok(None);
        }
    }
    let read_only = txn.is_readonly().unwrap_or(false);
    let acpstore = txn
        .acpstore()
        .map_err(|e| QueryError::execution(format!("failed to open acpstore: {e}")))?;
    let maybe_stream = RawIndexStream::open(
        collection,
        datastore,
        systemstore,
        acpstore,
        params,
        opts,
        read_only,
    )
    .await?;
    Ok(maybe_stream.map(|s| Box::new(s) as Box<dyn RawDocStream>))
}
