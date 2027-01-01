//! ScanNode for scanning collection documents

mod chunk_scope;

use chunk_scope::open_chunk_scope;

use async_trait::async_trait;
use rapidhash::{HashSetExt, RapidHashSet};
use std::sync::Arc;

use schema::CollectionVersion;

use tracing::debug;

use crate::doc_stream::DocStream;
use crate::document::{document_to_plan_doc_with_status, DocumentMapping};
use crate::error::Result;
use crate::fetcher::{DocFetcher, FieldProjection};
use crate::mapper::Filter;
use crate::planner::vector_routing::VectorRoute;
use crate::planner::{Doc, ExecInfo, PlanNode};

/// The most candidates a routed similarity query asks a vector index for
/// before it falls back to scoring the whole collection.
pub(crate) const MAX_VECTOR_CANDIDATES: usize = 4096;

/// A scan inspects at most this many storage entries before yielding.
///
/// The limit is deliberately below the existing 128-row similarity slice: it
/// covers filtered and deleted entries that never become result rows, while
/// keeping the scheduler handoff amortized over a useful batch.
pub(super) const ROWS_PER_SLICE: u32 = 64;

/// The documents a filter names by a conjunctive `_docID` equality or `_in`
/// list of ids; the first one found, since each bounds the result by itself.
fn doc_ids_in_conditions(
    conditions: &serde_json::Map<String, serde_json::Value>,
) -> Option<Vec<String>> {
    let named = conditions
        .get("_docID")
        .and_then(|value| value.as_object())
        .and_then(|ops| {
            if let Some(id) = ops.get("_eq").and_then(|value| value.as_str()) {
                return Some(vec![id.to_owned()]);
            }
            ops.get("_in")?
                .as_array()?
                .iter()
                .map(|id| id.as_str().map(str::to_owned))
                .collect()
        });
    if named.is_some() {
        return named;
    }
    conditions
        .get("_and")
        .and_then(|value| value.as_array())?
        .iter()
        .find_map(|item| doc_ids_in_conditions(item.as_object()?))
}

/// ScanNode scans documents from a collection.
///
/// This is the primary data source node in query plans.
/// It reads documents from storage and yields them to parent nodes.
///
/// # Data Loading
///
/// ScanNode can obtain documents in two ways:
/// 1. Pre-loaded via `with_docs()` - for testing, or when an earlier stage
///    (a docID lookup, an index scan) already produced the document set
/// 2. Streamed from a `DocFetcher` - `init()` opens a stream and each
///    `next()` pulls a single document from it
///
/// The streaming path is what keeps a `LIMIT` cheap: nothing below reads
/// further once the parent stops pulling, so the cost is proportional to the
/// documents actually consumed rather than to collection size.
pub struct ScanNode {
    /// Collection schema
    collection: CollectionVersion,
    /// Document mapping for field positions
    document_mapping: DocumentMapping,
    /// Optional filter to apply during scan
    filter: Option<Filter>,
    /// Optional document IDs supplied separately from the scan filter
    doc_ids: Option<Vec<String>>,
    /// Document IDs the query filter names when the full filter is evaluated
    /// above this scan (e.g., a complex `_and` combining `_docID` with a
    /// nested JSON or relation conjunct).
    filter_doc_ids: Option<Vec<String>>,
    /// Documents this scan is restricted to, by short id.
    ///
    /// The fetcher seeks each short id.
    /// A query that already knows which documents it wants, such as one
    /// narrowed by a vector index, costs what it asked for rather than the
    /// size of the collection.
    doc_short_ids: Option<Vec<u64>>,
    chunk_source_index: Option<String>,
    chunk_source_ids: Option<Vec<String>>,
    /// Whether the restriction came from a vector index search.
    vector_indexed: bool,
    /// The vector index this scan draws its candidates from, when routed.
    ///
    /// The search runs in `init()` rather than at plan time because it is
    /// async, and it lives here rather than in the caller so that every path
    /// that builds a plan gets it: a similarity query always goes through the
    /// planner, so a narrowing done anywhere else never runs.
    vector_route: Option<VectorRoute>,
    parent_vector_route: Option<VectorRoute>,
    vector_parent: Option<(usize, String)>,
    /// Candidate short ids already streamed, so widening never re-reads one.
    vector_seen: RapidHashSet<u64>,
    /// Set once the index returned fewer candidates than asked for.
    vector_exhausted: bool,
    /// Documents this scan produced, which is what a page of `k` counts.
    emitted: usize,
    /// The `k` the last search asked for.
    vector_k: usize,
    /// Document ids the routed phase already returned, so the fallback scan
    /// does not emit them twice.
    vector_returned: RapidHashSet<String>,
    /// Whether the exhaustive fallback has been opened.
    vector_fell_back: bool,
    /// The rows the read checks above this scan let through, when they can
    /// hide candidates it cannot see. A routed page is full when this reaches
    /// `k`, not when the scan has emitted `k` candidates.
    vector_page: Option<crate::planner::vector_routing::AcceptedRows>,
    /// How many enclosing joins are draining this scan for parent IDs. While
    /// any is, the read checks above it are not deciding a page, so it reads
    /// the collection directly. Drains nest (an inner join's init runs inside
    /// an outer join's drain), so this counts them instead of flagging one.
    parent_drains: usize,
    /// Whether to show deleted documents
    show_deleted: bool,
    /// Current document
    current_doc: Doc,
    /// Iterator state (simulated for now)
    docs: Vec<Doc>,
    /// Current position in docs
    position: usize,
    scan_budget: workers::Budget,
    /// Streaming source, used when no docs were pre-provided.
    stream: Option<Box<dyn DocStream>>,
    /// Whether the node has been initialized
    initialized: bool,
    /// Optional fetcher for loading documents on-demand
    fetcher: Option<Arc<dyn DocFetcher>>,
    /// Whether docs were explicitly provided (even if empty)
    docs_provided: bool,
    /// Execution statistics for explain execute mode
    exec_info: ExecInfo,
    /// Number of fields per document (for fieldFetches calculation)
    #[allow(dead_code)]
    fields_per_doc: usize,
    /// The fields this scan reads from a stored document, for every stream it opens.
    projection: FieldProjection,
}

impl ScanNode {
    /// Create a new scan node for a collection
    pub fn new(collection: CollectionVersion, document_mapping: DocumentMapping) -> Self {
        // Count storable fields from the collection schema (matches Go's field fetch counting).
        // Go counts KV pairs from storage, which corresponds to fields with a non-empty FieldID.
        // This excludes virtual relation objects (no FieldID) and system fields.
        let fields_per_doc = collection
            .fields
            .iter()
            .filter(|f| !f.id.is_empty())
            .count();
        Self {
            collection,
            projection: document_mapping.field_projection(),
            document_mapping,
            filter: None,
            doc_ids: None,
            filter_doc_ids: None,
            doc_short_ids: None,
            chunk_source_index: None,
            chunk_source_ids: None,
            vector_indexed: false,
            vector_route: None,
            parent_vector_route: None,
            vector_parent: None,
            vector_seen: RapidHashSet::new(),
            vector_exhausted: false,
            emitted: 0,
            vector_k: 0,
            vector_returned: RapidHashSet::new(),
            vector_fell_back: false,
            vector_page: None,
            parent_drains: 0,
            show_deleted: false,
            current_doc: Doc::default(),
            docs: Vec::new(),
            position: 0,
            scan_budget: workers::Budget::new(ROWS_PER_SLICE),
            stream: None,
            initialized: false,
            fetcher: None,
            docs_provided: false,
            exec_info: ExecInfo::default(),
            fields_per_doc,
        }
    }

    /// The named documents alone, in the order a collection scan gives them.
    /// `None` when they have to be found by reading the collection.
    async fn open_named(
        collection: &CollectionVersion,
        projection: crate::fetcher::FieldProjection,
        fetcher: &dyn DocFetcher,
        ids: &[String],
    ) -> Result<Option<Box<dyn DocStream>>> {
        if ids.len() == 1 {
            let docs = fetcher.get_by_ids(&collection.name, ids).await?.into_docs();
            return Ok(Some(Box::new(crate::doc_stream::VecStream::new(
                docs.into_iter().map(|doc| (doc, false)).collect(),
            ))));
        }
        // A chunk collection hides stored copies that a short id would reach.
        if collection.chunk_of.is_some() {
            return Ok(None);
        }
        let Some(mut stream) = fetcher.stream_by_doc_ids(&collection.name, ids).await? else {
            return Ok(None);
        };
        stream.set_projection(projection);
        Ok(Some(stream))
    }

    /// `stream`, told which fields this scan reads so it decodes no others.
    fn projected(&self, mut stream: Box<dyn DocStream>) -> Box<dyn DocStream> {
        stream.set_projection(self.projection.clone());
        stream
    }

    /// Set the filter for this scan
    pub fn with_filter(mut self, filter: Filter) -> Self {
        self.filter = Some(filter);
        self
    }

    /// Set document IDs supplied separately from the scan filter.
    /// Restricts this scan to the given documents, read by seeking rather
    /// than by scanning and discarding.
    ///
    /// An empty list means no documents match, which is different from no
    /// restriction: the scan yields nothing rather than everything.
    ///
    /// Applies to the fetcher path only. Pre-loaded documents carry no short
    /// id, so a restriction cannot address them; `ScanSource` yields either
    /// documents or a fetcher, never both, so the two do not meet.
    pub fn with_doc_short_ids(mut self, doc_short_ids: Vec<u64>) -> Self {
        self.doc_short_ids = Some(doc_short_ids);
        self
    }

    /// Marks the restriction as coming from a vector index searched
    /// elsewhere, which explain reports as one index fetch.
    pub fn as_vector_indexed(mut self) -> Self {
        self.vector_indexed = true;
        self
    }

    /// Draw this scan's candidates from a vector index.
    pub fn with_vector_route(mut self, route: VectorRoute) -> Self {
        self.vector_route = Some(route);
        self
    }

    /// Set the read checks above this scan, whose accepted-row count says
    /// whether a routed page is full. Without them a page is `k` emitted
    /// candidates; with them it is `k` rows that cleared the checks.
    pub fn with_vector_page(mut self, page: crate::planner::vector_routing::AcceptedRows) -> Self {
        self.vector_page = Some(page);
        self
    }

    /// Only activate this route when a join supplies its parent scope.
    pub fn with_parent_vector_route(mut self, route: VectorRoute) -> Self {
        self.parent_vector_route = Some(route);
        self
    }

    /// Ask the index for the next, larger batch of candidates and stream the
    /// ones not already seen.
    ///
    /// The scan drops some candidates: a deleted document, one outside a
    /// `docID` argument, and, on a nested child route, one outside the join's
    /// parent scope or one the child select's scalar filter rejects. So the
    /// nearest `k` overall can hold fewer than `k` rows. Asking for a wider `k`
    /// and continuing is what returns a full page instead of whatever survived
    /// the first `k`. Widening stops at a fixed candidate budget or when the
    /// index has nothing new.
    /// A short page then falls back to one exhaustive scan. This bounds graph
    /// search effort and deduplication state independently of collection size.
    async fn open_vector_stream(&mut self) -> Result<bool> {
        let (Some(route), Some(fetcher)) = (self.vector_route.clone(), self.fetcher.clone()) else {
            return Ok(false);
        };
        if self.drain_disables_route() || self.vector_exhausted {
            return Ok(false);
        }

        let next_k = if self.vector_k == 0 {
            route.k
        } else {
            self.vector_k.saturating_mul(2)
        };

        if next_k > MAX_VECTOR_CANDIDATES {
            self.vector_exhausted = true;
            return Ok(false);
        }

        let candidates = fetcher
            .vector_search(
                &self.collection.name,
                route.index_id,
                &route.query_vector,
                next_k,
                None,
            )
            .await?;

        // Every pass's reads count, including one that finds nothing new: the
        // index was read either way.
        self.exec_info.indexes_fetched += candidates.index_reads;
        self.vector_exhausted = candidates.short_ids.len() < next_k;
        self.vector_k = next_k;

        let fresh: Vec<u64> = candidates
            .short_ids
            .into_iter()
            .filter(|id| self.vector_seen.insert(*id))
            .collect();

        debug!(
            collection = %self.collection.name,
            index_id = route.index_id,
            k = next_k,
            fresh = fresh.len(),
            exhausted = self.vector_exhausted,
            "vector index candidates"
        );

        if fresh.is_empty() {
            // Nothing new at this width. Widening again would re-read the same
            // ids, so the index has no more to offer this query.
            self.vector_exhausted = true;
            return Ok(false);
        }

        // A stream flushes deferred per-document work on close, so the exhausted
        // one is closed before it is replaced rather than dropped: for the
        // auto-commit fetcher that flush releases the read transaction and
        // persists lens write-backs.
        if let Some(mut previous) = self.stream.take() {
            previous.close().await?;
        }
        let stream = fetcher
            .stream_by_doc_short_ids(&self.collection.name, &fresh, self.show_deleted)
            .await?;
        self.stream = Some(self.projected(stream));

        // Only once a stream is actually open, so an explain never names an
        // index for a scan that fell through to reading the whole collection.
        self.vector_indexed = true;
        // The read checks above this scan decide what the page's `k` rows are,
        // so they are told what to count now that this scan really streams from
        // the index: rows that cleared them, not rows it emitted.
        if let Some(page) = &self.vector_page {
            page.set_target(route.k);
        }
        Ok(true)
    }

    /// Fall back to reading the collection when the index cannot answer the
    /// page.
    ///
    /// A vector index holds an entry per indexed vector, not per document. A
    /// document whose vector is null or missing is never inserted, and an index
    /// created over an existing collection holds nothing until each document is
    /// written again. Exhausting the index therefore does not mean exhausting
    /// the collection, and stopping there drops rows a caller asked for: with
    /// one indexed vector among three documents, `limit: 3` returned one row.
    ///
    /// So an exhausted index that still owes rows hands the rest of the scan to
    /// a full read, skipping what it already returned. When the index does
    /// satisfy the page this never runs, and when it does not the cost is the
    /// exhaustive scan the query would have paid before routing existed.
    async fn open_vector_fallback_scan(&mut self) -> Result<bool> {
        let (Some(route), Some(fetcher)) = (self.vector_route.clone(), self.fetcher.clone()) else {
            return Ok(false);
        };
        if self.drain_disables_route()
            || self.vector_fell_back
            || !self.vector_exhausted
            || !self.page_is_short(route.k)
        {
            return Ok(false);
        }

        debug!(
            collection = %self.collection.name,
            index_id = route.index_id,
            emitted = self.emitted,
            accepted = self.vector_page.as_ref().map(|page| page.count()),
            wanted = route.k,
            returned = self.vector_returned.len(),
            "vector index exhausted before the page filled, reading the collection"
        );

        if let Some(mut previous) = self.stream.take() {
            previous.close().await?;
        }
        let stream = fetcher
            .stream_all_with_deleted(&self.collection.name, self.show_deleted)
            .await?;
        self.stream = Some(self.projected(stream));
        self.vector_fell_back = true;
        // The page below is now the whole collection's, not the index's, so the
        // filter pulls whatever it needs again: leaving a target here would pin
        // it to one check in flight for the rest of the scan.
        if let Some(page) = &self.vector_page {
            page.clear_target();
        }
        // A fallen-back scan reads the collection; naming the index would
        // describe a search that never served the page.
        self.vector_indexed = false;
        Ok(true)
    }

    /// Whether an enclosing join is draining this scan and the page is counted
    /// in rows a read check above the join accepts. During the drain that check
    /// does not run, so the routed page can never fill: read the collection.
    fn drain_disables_route(&self) -> bool {
        self.parent_drains > 0 && self.vector_page.is_some()
    }

    /// Whether the index has already produced the routed page. Under read
    /// checks the page is the first `k` candidates they let through, and every
    /// later candidate is farther than those rows, so the rest of the batch
    /// need not be read: doing so would hand the consumer rows it discards,
    /// serialize the tail's checks, and leave a trace of documents beyond the
    /// page in an explain. A fallback reads the collection in storage order, so
    /// its page is never decided by a prefix.
    fn routed_page_is_full(&self) -> bool {
        let (Some(route), Some(_)) = (&self.vector_route, &self.vector_page) else {
            return false;
        };
        self.vector_indexed
            && !self.vector_fell_back
            && !self.drain_disables_route()
            && !self.page_is_short(route.k)
    }

    /// The index entries this scan reports having read.
    ///
    /// A protected routed scan reads entries for candidates the reader may not
    /// read, so once it has given up on the index its count says how many such
    /// documents the index holds: it reports none, in its explain and in the
    /// counters a join reads from it. While the index still serves the page the
    /// read check above caps the count at the rows it let through.
    fn reported_index_reads(&self) -> u64 {
        if self.vector_page.is_some() && self.vector_fell_back {
            0
        } else {
            self.exec_info.indexes_fetched
        }
    }

    /// The vector index serving this scan, by name.
    ///
    /// `indexFetches` alone cannot say which index was used, so a scan narrowed
    /// by a vector index names it. Its absence means the index did not serve
    /// the page: the scan was not routed, or it fell back to reading the
    /// collection, which is the difference between "the index answered this"
    /// and "some index was read".
    fn vector_index_name(&self) -> Option<&str> {
        if !self.vector_indexed {
            return None;
        }
        let route = self.vector_route.as_ref()?;
        self.collection
            .indexes
            .iter()
            .find(|index| index.id == route.index_id)
            .map(|index| index.name.as_str())
    }

    /// Whether the routed page still owes rows `k`.
    ///
    /// A page is `k` emitted candidates, or under read checks that can hide
    /// them, `k` rows those checks let through.
    fn page_is_short(&self, k: usize) -> bool {
        match &self.vector_page {
            Some(page) => page.count() < k,
            None => self.emitted < k,
        }
    }

    /// Whether a short page is worth asking the index to widen for.
    ///
    /// Counted at this scan, which is sound only because the planner refuses to
    /// route a query whose rows can be rejected above it: an `OrderNode` blocks
    /// and consumes everything, so widening cannot be driven by the consumer
    /// still pulling. A routed scan under a document policy or an app read
    /// check is the exception: rows it emits can be dropped above it, so a
    /// page is full when those checks accepted `k` rows, not when this scan
    /// emitted `k`. [`AcceptedRows`](crate::planner::vector_routing::AcceptedRows)
    /// carries that count.
    fn wants_more_candidates(&self) -> bool {
        let Some(route) = self.vector_route.as_ref() else {
            return false;
        };
        if self.vector_exhausted {
            return false;
        }
        self.page_is_short(route.k)
    }

    pub fn with_doc_ids(mut self, doc_ids: Vec<String>) -> Self {
        // Only set if non-empty; empty means scan entire collection
        if !doc_ids.is_empty() {
            self.doc_ids = Some(doc_ids);
        }
        self
    }

    /// Set the document IDs the query filter names when the full filter is
    /// evaluated above this scan rather than pushed into `ScanNode`.
    pub(crate) fn with_filter_doc_ids(mut self, doc_ids: Vec<String>) -> Self {
        self.filter_doc_ids = Some(doc_ids);
        self
    }

    /// Set whether to include deleted documents
    pub fn with_show_deleted(mut self, show_deleted: bool) -> Self {
        self.show_deleted = show_deleted;
        self
    }

    /// Set documents directly (for testing or in-memory operations).
    ///
    /// Providing an empty vector is valid and represents an empty collection.
    pub fn with_docs(mut self, docs: Vec<Doc>) -> Self {
        self.docs = docs;
        self.docs_provided = true;
        self
    }

    /// Set a document fetcher for on-demand data loading.
    ///
    /// When set, the node will fetch documents from storage during `init()`
    /// if no documents were pre-loaded via `with_docs()`.
    pub fn with_fetcher(mut self, fetcher: Arc<dyn DocFetcher>) -> Self {
        self.fetcher = Some(fetcher);
        self
    }

    /// The documents this scan can be narrowed to. Naming them is conjunctive
    /// with the remaining filter, which stays on the fetched documents.
    fn named_doc_ids(&self) -> Option<Vec<String>> {
        if self.doc_ids.is_none() && self.filter_doc_ids.is_some() {
            return self.filter_doc_ids.clone();
        }
        Self::doc_ids_named_by(self.doc_ids.as_deref(), self.filter.as_ref())
    }

    /// The document IDs a query names, by its argument or by its filter.
    /// `None` when it names none, so its source is the whole collection.
    pub(crate) fn doc_ids_named_by(
        doc_ids: Option<&[String]>,
        filter: Option<&Filter>,
    ) -> Option<Vec<String>> {
        if let Some(ids) = doc_ids {
            return (!ids.is_empty()).then(|| ids.to_vec());
        }
        doc_ids_in_conditions(filter?.conditions())
    }

    /// Whether a live read of these documents bounds itself to the ones it
    /// names, so no index should turn it back into a wider scan.
    pub(crate) fn reads_only_named(
        collection: &CollectionVersion,
        doc_ids: Option<&[String]>,
        filter: Option<&Filter>,
    ) -> bool {
        Self::doc_ids_named_by(doc_ids, filter)
            .is_some_and(|ids| ids.len() == 1 || collection.chunk_of.is_none())
    }

    pub(crate) fn with_chunk_source_index(mut self, index_name: String) -> Self {
        self.chunk_source_index = Some(index_name);
        self
    }

    /// Get the collection
    pub fn collection(&self) -> &CollectionVersion {
        &self.collection
    }

    /// Get the collection name
    pub fn collection_name(&self) -> &str {
        &self.collection.name
    }

    /// Get the storage prefix for this collection.
    fn collection_prefix(&self) -> u32 {
        self.collection.resolved_root_id()
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for ScanNode {
    fn set_vector_parent(&mut self, field_index: usize, doc_id: &str) -> bool {
        let Some(route) = &self.parent_vector_route else {
            return false;
        };
        self.vector_route = Some(route.clone());
        self.vector_parent = Some((field_index, doc_id.to_string()));
        true
    }

    fn set_parent_drain(&mut self, draining: bool) {
        if draining {
            self.parent_drains += 1;
        } else {
            self.parent_drains = self.parent_drains.saturating_sub(1);
        }
    }

    fn accepts_chunk_source_ids(&self) -> bool {
        self.chunk_source_index.is_some()
    }

    fn set_chunk_source_ids(&mut self, ids: Vec<String>) {
        self.chunk_source_ids = Some(ids);
    }

    async fn init(&mut self) -> Result<()> {
        self.position = 0;
        // Reset execution stats
        self.exec_info = ExecInfo::default();
        // A target left by an earlier run would pin the filter above to one
        // check in flight; the index stream sets a fresh one when it opens.
        if let Some(page) = &self.vector_page {
            page.clear_target();
        }

        // If docs weren't provided and we have a fetcher, open a stream over the
        // collection instead of materializing it - callers that stop pulling
        // (e.g. a satisfied LimitNode) stop the underlying fetch.
        self.vector_seen.clear();
        self.vector_returned.clear();
        self.vector_fell_back = false;
        if self.vector_route.is_some() {
            self.vector_indexed = false;
        }
        self.vector_exhausted = false;
        self.vector_k = 0;
        self.emitted = 0;

        if !self.docs_provided {
            if self.vector_route.is_some()
                && !self.drain_disables_route()
                && self.open_vector_stream().await?
            {
                self.initialized = true;
                return Ok(());
            }
            // The routed stream did not serve the page (a drain, an index that
            // is exhausted or too wide for the budget, a search with nothing
            // new), so whatever this scan reads below is the collection's: a
            // point read, a chunk scope or the full stream. Marking it here
            // covers every one of them.
            self.vector_fell_back = self.vector_route.is_some();
            if let Some(ref fetcher) = self.fetcher {
                // get_by_ids excludes deleted documents; showDeleted retains
                // the existing stream so tombstones keep their deletion status.
                if !self.show_deleted && self.doc_short_ids.is_none() {
                    if let Some(ids) = self.named_doc_ids() {
                        if let Some(stream) = Self::open_named(
                            &self.collection,
                            self.projection.clone(),
                            fetcher.as_ref(),
                            &ids,
                        )
                        .await?
                        {
                            self.stream = Some(stream);
                            self.initialized = true;
                            return Ok(());
                        }
                    }
                }
                if let (Some(index), Some(ids)) =
                    (&self.chunk_source_index, self.chunk_source_ids.take())
                {
                    if let Some(stream) = open_chunk_scope(
                        fetcher.as_ref(),
                        &self.collection.name,
                        index,
                        ids,
                        &mut self.exec_info.indexes_fetched,
                    )
                    .await?
                    {
                        self.stream = Some(self.projected(stream));
                        self.initialized = true;
                        return Ok(());
                    }
                }
                let stream = match self.doc_short_ids.as_deref() {
                    Some(ids) => {
                        fetcher
                            .stream_by_doc_short_ids(&self.collection.name, ids, self.show_deleted)
                            .await?
                    }
                    None => {
                        fetcher
                            .stream_all_with_deleted(&self.collection.name, self.show_deleted)
                            .await?
                    }
                };
                self.stream = Some(self.projected(stream));
            } else {
                // No docs provided and no fetcher - this is a programming error.
                // Either pre-load docs with with_docs() or attach a fetcher with with_fetcher().
                return Err(crate::error::QueryError::internal(format!(
                    "ScanNode for collection '{}' has no documents and no fetcher - \
                     this indicates a bug in query planning or test setup",
                    self.collection.name
                )));
            }
        }

        self.initialized = true;
        debug!(
            collection = %self.collection.name,
            "ScanNode initialized"
        );
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        Ok(())
    }

    async fn next(&mut self) -> Result<bool> {
        if !self.initialized {
            return Err(crate::error::QueryError::execution(
                "ScanNode.next() called before init()",
            ));
        }

        // Track iteration (Go counts each call to next, including final false)
        self.exec_info.iterations += 1;

        // The stream branch already yields an owned `Doc` per pull, so it moves
        // straight into `current_doc` on a match. The Vec branch instead holds a
        // borrow through the skip checks and only clones the document that
        // actually passes them - cloning eagerly here would pay for every
        // examined document instead of only the returned ones.
        if self.stream.is_some() {
            loop {
                if self.routed_page_is_full() {
                    return Ok(false);
                }
                let pulled = match self.stream.as_mut() {
                    Some(stream) => stream.next_with_budget(&mut self.scan_budget).await?,
                    None => None,
                };
                let doc = match pulled {
                    Some((document, is_deleted)) => document_to_plan_doc_with_status(
                        &document,
                        &self.document_mapping,
                        is_deleted,
                    )?,
                    None => {
                        if !self.drain_disables_route() {
                            if self.wants_more_candidates() && self.open_vector_stream().await? {
                                continue;
                            }
                            if self.open_vector_fallback_scan().await? {
                                continue;
                            }
                        }
                        return Ok(false);
                    }
                };

                // Track document fetch
                self.exec_info.docs_fetched += 1;
                // Track field fetches (actual stored fields in this document)
                self.exec_info.fields_fetched += doc.stored_field_count as u64;

                // Skip deleted docs if not showing deleted
                if !self.show_deleted && doc.is_deleted() {
                    continue;
                }

                if let Some(doc_ids) = &self.doc_ids {
                    let Some(doc_id) = doc.doc_id() else {
                        continue;
                    };
                    if !doc_ids.iter().any(|id| id == doc_id) {
                        continue;
                    }
                }

                if let Some((field, parent)) = &self.vector_parent {
                    if doc.get(*field).and_then(|value| value.as_str()) != Some(parent.as_str()) {
                        continue;
                    }
                }

                // Apply filter if present
                if let Some(ref filter) = self.filter {
                    if !filter.matches(doc.fields(), &self.document_mapping)? {
                        continue;
                    }
                }

                if self.vector_route.is_some() {
                    match (doc.doc_id(), self.vector_fell_back) {
                        // Already returned by the routed phase: the fallback
                        // re-read a row the page already had, so its read is
                        // taken back off the counters the explain shows.
                        (Some(doc_id), true) if self.vector_returned.contains(doc_id) => {
                            self.exec_info.docs_fetched -= 1;
                            self.exec_info.fields_fetched -= doc.stored_field_count as u64;
                            continue;
                        }
                        (Some(doc_id), false) => {
                            self.vector_returned.insert(doc_id.to_string());
                        }
                        // Nothing to dedupe on, so the fallback cannot tell this
                        // apart from a row it already returned. Skipping risks
                        // dropping an unaddressable document; emitting risks a
                        // duplicate, which is the worse answer.
                        (None, true) => continue,
                        _ => {}
                    }
                }

                self.emitted += 1;
                self.current_doc = doc;
                return Ok(true);
            }
        }

        loop {
            if self.position >= self.docs.len() {
                return Ok(false);
            }

            self.scan_budget.spend(1).await;
            let doc = &self.docs[self.position];
            self.position += 1;

            // Track document fetch
            self.exec_info.docs_fetched += 1;
            // Track field fetches (actual stored fields in this document)
            self.exec_info.fields_fetched += doc.stored_field_count as u64;

            // Skip deleted docs if not showing deleted
            if !self.show_deleted && doc.is_deleted() {
                continue;
            }

            if let Some(doc_ids) = &self.doc_ids {
                let Some(doc_id) = doc.doc_id() else {
                    continue;
                };
                if !doc_ids.iter().any(|id| id == doc_id) {
                    continue;
                }
            }

            // Apply filter if present
            if let Some(ref filter) = self.filter {
                if !filter.matches(doc.fields(), &self.document_mapping)? {
                    continue;
                }
            }

            self.current_doc = doc.deep_clone();
            return Ok(true);
        }
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    fn take_value(&mut self) -> Doc {
        // `current_doc` is this row alone: a stream pull moves the document in,
        // and the pre-loaded path copies it out of the vector, which it keeps
        // for a re-init (a join re-scans its child per parent).
        std::mem::take(&mut self.current_doc)
    }

    async fn close(&mut self) -> Result<()> {
        self.docs.clear();
        // Close before dropping: a scan stopped early by a satisfied LimitNode
        // gets no other chance to flush work it deferred per document.
        if let Some(mut stream) = self.stream.take() {
            stream.close().await?;
        }
        self.initialized = false;
        Ok(())
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        None // ScanNode is a leaf node
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.document_mapping
    }

    fn kind(&self) -> &'static str {
        "scanNode"
    }

    fn explain_inner(&self) -> serde_json::Value {
        let mut obj = serde_json::Map::new();

        // Go DefraDB format: always include filter (null if none or empty)
        // Only strip _docID conditions when doc_ids are provided as a query argument
        // (Go converts those to prefix scans). When _docID is a regular filter condition,
        // keep it in the filter output.
        if let Some(ref filter) = self.filter {
            if self.doc_ids.is_some() {
                // doc_ids provided → strip _docID (it's shown in prefixes)
                obj.insert("filter".to_string(), super::strip_docid_from_filter(filter));
            } else {
                obj.insert("filter".to_string(), filter.to_explain_json());
            }
        } else {
            obj.insert("filter".to_string(), serde_json::Value::Null);
        }

        // Go DefraDB uses "collectionName" and "collectionID"
        // Note: Go's explain uses VersionID (not CollectionID) for the collectionID field
        obj.insert(
            "collectionName".to_string(),
            serde_json::Value::String(self.collection.name.clone()),
        );
        obj.insert(
            "collectionID".to_string(),
            serde_json::Value::String(self.collection.version_id.clone()),
        );

        // Go keeps document IDs on the select node and hides the optimized
        // per-document storage prefixes from the public explain result.
        let prefixes = if self.doc_ids.is_some() {
            Vec::new()
        } else {
            vec![format!("/{}", self.collection_prefix())]
        };
        obj.insert("prefixes".to_string(), serde_json::json!(prefixes));

        if self.show_deleted {
            obj.insert("showDeleted".to_string(), serde_json::Value::Bool(true));
        }

        serde_json::Value::Object(obj)
    }

    fn exec_info(&self) -> ExecInfo {
        ExecInfo {
            indexes_fetched: self.reported_index_reads(),
            ..self.exec_info.clone()
        }
    }

    fn explain_execute_inner(&self) -> serde_json::Value {
        let mut obj = serde_json::Map::new();

        obj.insert(
            "iterations".to_string(),
            serde_json::json!(self.exec_info.iterations),
        );
        obj.insert(
            "docFetches".to_string(),
            serde_json::json!(self.exec_info.docs_fetched),
        );
        obj.insert(
            "fieldFetches".to_string(),
            serde_json::json!(self.exec_info.fields_fetched),
        );
        // A routed search already counted every index entry it read. A scan
        // narrowed by a search run elsewhere did not see those reads, so it
        // reports the search as one fetch.
        let index_fetches = self.reported_index_reads()
            + u64::from(self.vector_indexed && self.vector_route.is_none());
        obj.insert("indexFetches".to_string(), serde_json::json!(index_fetches));
        if let Some(name) = self.vector_index_name() {
            obj.insert("vectorIndex".to_string(), serde_json::json!(name));
        }

        serde_json::Value::Object(obj)
    }
}

#[cfg(test)]
mod tests {
    use schema::{CollectionVersion, FieldDescription, FieldKind};
    use serde_json::json;

    use super::ScanNode;
    use crate::document::DocumentMapping;
    use crate::mapper::Filter;
    use crate::planner::{Doc, PlanNode};

    fn make_collection() -> CollectionVersion {
        CollectionVersion::new(
            "users",
            "v1",
            "users-v1",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            ],
        )
    }

    fn make_mapping() -> DocumentMapping {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping
    }

    #[test]
    fn explain_keeps_docid_filter_without_doc_id_prefix_scan() {
        let filter = Filter::from_conditions(serde_json::Map::from_iter([
            ("_docID".to_string(), json!({"_eq": "doc-1"})),
            ("name".to_string(), json!({"_eq": "Alice"})),
        ]));

        let explain = ScanNode::new(make_collection(), make_mapping())
            .with_filter(filter)
            .explain();

        assert_eq!(
            explain["scanNode"]["filter"],
            json!({
                "_docID": {"_eq": "doc-1"},
                "name": {"_eq": "Alice"},
            })
        );
    }

    #[test]
    fn explain_strips_docid_filter_when_doc_ids_are_supplied_separately() {
        let filter = Filter::from_conditions(serde_json::Map::from_iter([
            ("_docID".to_string(), json!({"_eq": "doc-1"})),
            ("name".to_string(), json!({"_eq": "Alice"})),
        ]));

        let explain = ScanNode::new(make_collection(), make_mapping())
            .with_filter(filter)
            .with_doc_ids(vec!["doc-1".to_string()])
            .explain();

        assert_eq!(
            explain["scanNode"]["filter"],
            json!({"name": {"_eq": "Alice"}})
        );
        assert_eq!(explain["scanNode"]["prefixes"], json!([]));
    }

    #[test]
    fn supplied_doc_ids_filter_preloaded_deleted_documents() {
        workers::block_on(async {
            let mut requested = Doc::new(2);
            requested.set_doc_id("doc-1");
            requested.mark_deleted();
            let mut unrelated = Doc::new(2);
            unrelated.set_doc_id("doc-2");
            unrelated.mark_deleted();

            let mut scan = ScanNode::new(make_collection(), make_mapping())
                .with_docs(vec![unrelated, requested])
                .with_doc_ids(vec!["doc-1".to_string()])
                .with_show_deleted(true);
            scan.init().await.unwrap();

            assert!(scan.next().await.unwrap());
            assert_eq!(scan.value().doc_id(), Some("doc-1"));
            assert!(!scan.next().await.unwrap());
        })
        .unwrap()
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use crate::fetcher::FetchByIdsResult;
    use document::Document;
    use schema::{FieldDescription, FieldKind};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn collection_fixture() -> CollectionVersion {
        CollectionVersion::new(
            "users",
            "v1",
            "users-v1",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            ],
        )
    }

    fn mapping_fixture() -> DocumentMapping {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping
    }

    fn plan_docs_fixture(n: usize) -> Vec<Doc> {
        (0..n)
            .map(|i| {
                let mut doc = Doc::new(2);
                doc.set_doc_id(format!("doc-{i}"));
                doc
            })
            .collect()
    }

    /// A stream that records how many documents were pulled from it.
    struct CountingStream {
        pairs: std::vec::IntoIter<(Document, bool)>,
        pulled: Arc<AtomicUsize>,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl DocStream for CountingStream {
        async fn next(&mut self) -> Result<Option<(Document, bool)>> {
            match self.pairs.next() {
                Some(pair) => {
                    self.pulled.fetch_add(1, Ordering::SeqCst);
                    Ok(Some(pair))
                }
                None => Ok(None),
            }
        }
    }

    /// A fetcher that records how many documents were pulled.
    struct CountingFetcher {
        docs: Vec<(Document, bool)>,
        pulled: Arc<AtomicUsize>,
    }

    impl CountingFetcher {
        fn with_docs(n: usize, pulled: Arc<AtomicUsize>) -> Self {
            let docs = (0..n)
                .map(|_| (crate::test_utils::test_doc(&[]), false))
                .collect();
            Self { docs, pulled }
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl DocFetcher for CountingFetcher {
        async fn stream_by_doc_ids(
            &self,
            collection_name: &str,
            doc_ids: &[String],
        ) -> Result<Option<Box<dyn crate::doc_stream::DocStream>>> {
            let mut short_ids = doc_ids
                .iter()
                .filter_map(|id| {
                    let position = self.docs.iter().position(|(doc, deleted)| {
                        !deleted && doc.id().is_some_and(|doc_id| doc_id.to_string() == *id)
                    })?;
                    Some(position as u64 + 1)
                })
                .collect::<Vec<_>>();
            short_ids.sort_unstable();
            short_ids.dedup();
            Ok(Some(
                self.stream_by_doc_short_ids(collection_name, &short_ids, false)
                    .await?,
            ))
        }

        /// A mock has no storage, so a document's short id is its 1-based position
        /// in the collection, mirroring how the real allocator hands them out.
        async fn stream_by_doc_short_ids(
            &self,
            collection_name: &str,
            doc_short_ids: &[u64],
            show_deleted: bool,
        ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
            let all = self
                .get_all_with_deleted(collection_name, show_deleted)
                .await?;
            let picked = doc_short_ids
                .iter()
                .filter_map(|id| all.get(id.checked_sub(1)? as usize).cloned())
                .collect();
            Ok(Box::new(crate::doc_stream::VecStream::new(picked)))
        }
        async fn get_all(&self, _collection_name: &str) -> Result<Vec<Document>> {
            Ok(self.docs.iter().map(|(doc, _)| doc.clone()).collect())
        }

        async fn get_by_ids(
            &self,
            _collection_name: &str,
            doc_ids: &[String],
        ) -> Result<FetchByIdsResult> {
            Ok(FetchByIdsResult::all_found(
                self.docs
                    .iter()
                    .filter(|(doc, deleted)| {
                        !deleted && doc.id().is_some_and(|id| doc_ids.contains(&id.to_string()))
                    })
                    .map(|(doc, _)| doc.clone())
                    .collect(),
            ))
        }

        async fn get_by_field_value(
            &self,
            _collection_name: &str,
            _field_name: &str,
            _value: &str,
        ) -> Result<Vec<Document>> {
            Ok(Vec::new())
        }

        async fn stream_all_with_deleted(
            &self,
            _collection_name: &str,
            _show_deleted: bool,
        ) -> Result<Box<dyn DocStream>> {
            Ok(Box::new(CountingStream {
                pairs: self.docs.clone().into_iter(),
                pulled: self.pulled.clone(),
            }))
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.query.pg_grouped_join")]
    fn bounded_select_stops_at_first_row_that_exceeds_result_memory() {
        use crate::{QueryExecutor, QueryRequest, QueryRunner};

        workers::block_on(async {
            let pulled = Arc::new(AtomicUsize::new(0));
            let docs = ["first", &"x".repeat(4096), "last"]
                .into_iter()
                .map(|name| {
                    (
                        crate::test_utils::doc_from_json(&format!(r#"{{"name":"{name}"}}"#)),
                        false,
                    )
                })
                .collect();
            let runner = QueryRunner::new(
                CountingFetcher {
                    docs,
                    pulled: pulled.clone(),
                },
                vec![collection_fixture()],
            )
            .with_default_sagax()
            .unwrap();
            let query = "{ users { name } }";
            let request = QueryRequest::new(query)
                .with_context(defra_core::RequestContext::default().with_result_memory_bytes(2048));
            let response = runner.execute(request).await;
            assert_eq!(
                response.errors[0].code(),
                Some(crate::limits::RESULT_MEMORY_EXCEEDED)
            );
            assert_eq!(pulled.load(Ordering::SeqCst), 2);

            let unbounded = runner.execute(QueryRequest::new(query)).await;
            assert_eq!(unbounded.data.unwrap()["users"][2]["name"], "last");
        })
        .unwrap()
    }

    #[test]
    fn exact_document_lookup_does_not_pull_collection_and_preserves_residual_filter() {
        workers::block_on(async {
            let id = document::DocID::new_v0_from_seed("point-read");
            let doc = Document::with_id(id.clone(), crate::test_utils::test_collection(&[]));
            let pulled = Arc::new(AtomicUsize::new(0));
            let mut docs = vec![(crate::test_utils::test_doc(&[]), false); 1000];
            docs.push((doc, false));
            let fetcher = Arc::new(CountingFetcher {
                docs,
                pulled: pulled.clone(),
            });
            for (filter, expected) in [
                (serde_json::json!({"_docID":{"_eq":id.to_string()}}), true),
                (
                    serde_json::json!({"_docID":{"_eq":id.to_string()}, "name":{"_eq":"absent"}}),
                    false,
                ),
                (serde_json::json!({"_docID":{"_eq":"missing"}}), false),
            ] {
                let mut node = ScanNode::new(collection_fixture(), mapping_fixture())
                    .with_fetcher(fetcher.clone())
                    .with_filter(Filter::from_conditions(filter.as_object().unwrap().clone()));
                node.init().await.unwrap();
                assert_eq!(node.next().await.unwrap(), expected);
                if expected {
                    assert_eq!(node.value().doc_id(), Some(id.to_string().as_str()));
                    assert!(!node.next().await.unwrap());
                }
            }
            assert_eq!(pulled.load(Ordering::SeqCst), 0);
            let mut node = ScanNode::new(collection_fixture(), mapping_fixture())
                .with_fetcher(fetcher)
                .with_doc_ids(vec![id.to_string()]);
            node.init().await.unwrap();
            assert!(node.next().await.unwrap());
            assert!(!node.next().await.unwrap());
            assert_eq!(pulled.load(Ordering::SeqCst), 0);
        })
        .unwrap()
    }

    #[test]
    fn several_named_documents_are_read_in_scan_order_without_a_scan() {
        workers::block_on(async {
            let ids: Vec<String> = ["first", "second"]
                .map(|seed| document::DocID::new_v0_from_seed(seed).to_string())
                .to_vec();
            let pulled = Arc::new(AtomicUsize::new(0));
            let mut docs = vec![(crate::test_utils::test_doc(&[]), false); 100];
            for id in &ids {
                let id = document::DocID::from_string(id).unwrap();
                docs.push((
                    Document::with_id(id, crate::test_utils::test_collection(&[])),
                    false,
                ));
            }
            let fetcher = Arc::new(CountingFetcher {
                docs,
                pulled: pulled.clone(),
            });
            let named = vec![
                ids[1].clone(),
                "missing".to_string(),
                ids[0].clone(),
                ids[1].clone(),
            ];
            let scan = || {
                ScanNode::new(collection_fixture(), mapping_fixture()).with_fetcher(fetcher.clone())
            };
            let filter = |value: serde_json::Value| {
                Filter::from_conditions(value.as_object().unwrap().clone())
            };
            for mut node in [
                scan().with_doc_ids(named.clone()),
                scan().with_filter(filter(serde_json::json!({"_docID": {"_in": named}}))),
                scan().with_filter(filter(
                    serde_json::json!({"_and": [{"_docID": {"_in": named}}]}),
                )),
                scan().with_filter_doc_ids(named.clone()),
            ] {
                node.init().await.unwrap();
                let mut found = Vec::new();
                while node.next().await.unwrap() {
                    found.push(node.value().doc_id().unwrap().to_string());
                }
                assert_eq!(found, ids);
            }
            let mut none = scan().with_filter(filter(serde_json::json!({"_docID": {"_in": []}})));
            none.init().await.unwrap();
            assert!(!none.next().await.unwrap());
            assert_eq!(pulled.load(Ordering::SeqCst), 0);

            let mut every = scan().with_doc_ids(Vec::new());
            every.init().await.unwrap();
            while every.next().await.unwrap() {}
            assert_eq!(pulled.load(Ordering::SeqCst), 102);
        })
        .unwrap()
    }

    #[test]
    fn a_list_with_something_else_than_ids_names_no_documents() {
        let filter = Filter::from_conditions(serde_json::Map::from_iter([(
            "_docID".to_string(),
            serde_json::json!({"_in": ["doc", null]}),
        )]));
        assert_eq!(ScanNode::doc_ids_named_by(None, Some(&filter)), None);
    }

    #[test]
    fn scan_node_pulls_only_what_is_consumed() {
        workers::block_on(async {
            let pulled = Arc::new(AtomicUsize::new(0));
            let fetcher = Arc::new(CountingFetcher::with_docs(1000, pulled.clone()));
            let mut node =
                ScanNode::new(collection_fixture(), mapping_fixture()).with_fetcher(fetcher);

            node.init().await.unwrap();
            assert_eq!(
                pulled.load(Ordering::SeqCst),
                0,
                "init() must not pull any document"
            );

            for _ in 0..10 {
                assert!(node.next().await.unwrap());
            }
            assert_eq!(pulled.load(Ordering::SeqCst), 10);
        })
        .unwrap()
    }

    #[test]
    fn a_scan_yields_even_when_it_rejects_every_row() {
        workers::block_on(async {
            let pulled = Arc::new(AtomicUsize::new(0));
            let rows = 2 * ROWS_PER_SLICE as usize;
            let fetcher = Arc::new(CountingFetcher::with_docs(rows, pulled.clone()));
            let mut node = ScanNode::new(collection_fixture(), mapping_fixture())
                .with_fetcher(fetcher)
                .with_filter(Filter::from_conditions(serde_json::Map::from_iter([(
                    "name".into(),
                    serde_json::json!({"_eq": "not present"}),
                )])));
            node.init().await.unwrap();

            let mut next = std::pin::pin!(node.next());
            assert!(futures::poll!(next.as_mut()).is_pending());
            assert_eq!(pulled.load(Ordering::SeqCst), ROWS_PER_SLICE as usize - 1);
            assert!(!next.await.unwrap());
            assert_eq!(pulled.load(Ordering::SeqCst), rows);
        })
        .unwrap()
    }

    #[test]
    fn scan_node_with_docs_path_still_works() {
        workers::block_on(async {
            let mut node = ScanNode::new(collection_fixture(), mapping_fixture())
                .with_docs(plan_docs_fixture(3));

            node.init().await.unwrap();
            let mut seen = 0;
            while node.next().await.unwrap() {
                seen += 1;
            }
            assert_eq!(seen, 3);
        })
        .unwrap()
    }

    #[test]
    fn scan_node_without_docs_or_fetcher_still_errors() {
        workers::block_on(async {
            let mut node = ScanNode::new(collection_fixture(), mapping_fixture());
            assert!(node.init().await.is_err());
        })
        .unwrap()
    }

    #[test]
    fn named_ids_come_from_nested_and_but_not_from_or_or_not() {
        let nested_and = Filter::from_conditions(serde_json::Map::from_iter([(
            "_and".to_string(),
            serde_json::json!([
                {"meta": {"k": {"_eq": "v"}}},
                {"_and": [{"_docID": {"_eq": "doc-nested"}}]}
            ]),
        )]));
        assert_eq!(
            ScanNode::doc_ids_named_by(None, Some(&nested_and)),
            Some(vec!["doc-nested".to_string()])
        );

        let or_filter = Filter::from_conditions(serde_json::Map::from_iter([(
            "_or".to_string(),
            serde_json::json!([
                {"_docID": {"_eq": "doc-or"}},
                {"meta": {"k": {"_eq": "v"}}}
            ]),
        )]));
        assert_eq!(ScanNode::doc_ids_named_by(None, Some(&or_filter)), None);

        let not_filter = Filter::from_conditions(serde_json::Map::from_iter([(
            "_not".to_string(),
            serde_json::json!({"_docID": {"_eq": "doc-not"}}),
        )]));
        assert_eq!(ScanNode::doc_ids_named_by(None, Some(&not_filter)), None);

        let and_with_or = Filter::from_conditions(serde_json::Map::from_iter([(
            "_and".to_string(),
            serde_json::json!([
                {"_or": [{"_docID": {"_eq": "doc-or"}}, {"name": {"_eq": "Alice"}}]},
                {"meta": {"k": {"_eq": "v"}}}
            ]),
        )]));
        assert_eq!(ScanNode::doc_ids_named_by(None, Some(&and_with_or)), None);
    }

    #[test]
    fn filter_doc_ids_seek_without_changing_explain() {
        workers::block_on(async {
            let id = document::DocID::new_v0_from_seed("point-doc-id");
            let doc = Document::with_id(id.clone(), crate::test_utils::test_collection(&[]));
            let pulled = Arc::new(AtomicUsize::new(0));
            let mut docs = vec![(crate::test_utils::test_doc(&[]), false); 10];
            docs.push((doc, false));
            let fetcher = Arc::new(CountingFetcher {
                docs,
                pulled: pulled.clone(),
            });
            let mut node = ScanNode::new(collection_fixture(), mapping_fixture())
                .with_fetcher(fetcher)
                .with_filter_doc_ids(vec![id.to_string()]);

            let explain = node.explain();
            assert_eq!(explain["scanNode"]["filter"], serde_json::json!(null));
            assert_eq!(
                explain["scanNode"]["prefixes"],
                serde_json::json!([format!("/{}", collection_fixture().resolved_root_id())])
            );

            node.init().await.unwrap();
            assert!(node.next().await.unwrap());
            assert_eq!(node.value().doc_id(), Some(id.to_string().as_str()));
            assert!(!node.next().await.unwrap());
            assert_eq!(pulled.load(Ordering::SeqCst), 0);
        })
        .unwrap()
    }
}
