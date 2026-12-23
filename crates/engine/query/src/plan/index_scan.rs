//! IndexScanNode for index-driven document scanning
//!
//! This node represents an index-based scan in the query plan.
//! It uses documents retrieved via index lookup, providing better performance
//! than full collection scans when filters match indexed fields.
//!
//! # Data Loading
//!
//! IndexScanNode can obtain documents in two ways:
//! 1. Pre-loaded via `with_docs()` - for testing or when data is already available
//! 2. On-demand via a `DocFetcher` - fetches during `init()` using index scan params

use async_trait::async_trait;
use schema::CollectionVersion;
use std::sync::Arc;
use tracing::debug;

use crate::doc_stream::DocStream;
use crate::document::{document_to_plan_doc_with_status, documents_to_plan_docs, DocumentMapping};
use crate::error::Result;
use crate::fetcher::{DocFetcher, FieldProjection};
use crate::mapper::Filter;
use crate::planner::index_selection::{CursorSeek, IndexScanParams};
use crate::planner::{Doc, ExecInfo, PlanNode};

/// IndexScanNode scans documents retrieved via index lookup.
///
/// Similar to ScanNode, but uses index-based document fetching for better
/// performance when filters match indexed fields. The index scan parameters
/// are stored for query explanation and optimization analysis.
pub struct IndexScanNode {
    /// Collection schema
    collection: CollectionVersion,
    /// Document mapping for field positions
    document_mapping: DocumentMapping,
    /// Index scan parameters that were used
    index_params: IndexScanParams,
    /// Residual filter for conditions not covered by index
    residual_filter: Option<Filter>,
    /// Filter shown in explain output. This is the filter that selected the
    /// index, even when the index itself evaluates part of it.
    explain_filter: Option<Filter>,
    /// Whether to show deleted documents
    show_deleted: bool,
    /// Current document
    current_doc: Doc,
    /// Documents fetched via index
    docs: Vec<Doc>,
    stream: Option<Box<dyn DocStream>>,
    /// Current position in docs
    position: usize,
    scan_budget: workers::Budget,
    /// Whether the node has been initialized
    initialized: bool,
    /// Optional fetcher for loading documents on-demand
    fetcher: Option<Arc<dyn DocFetcher>>,
    /// Whether docs were explicitly provided (even if empty)
    docs_provided: bool,
    /// Number of index key lookups performed (for explain output)
    index_fetches: u64,
    /// Execution statistics for explain execute mode
    exec_info: ExecInfo,
    /// The fields this scan reads from a stored document, for every stream it opens.
    projection: FieldProjection,
}

impl IndexScanNode {
    /// Create a new index scan node
    pub fn new(
        collection: CollectionVersion,
        document_mapping: DocumentMapping,
        index_params: IndexScanParams,
    ) -> Self {
        Self {
            collection,
            projection: document_mapping.field_projection(),
            document_mapping,
            index_params,
            residual_filter: None,
            explain_filter: None,
            show_deleted: false,
            current_doc: Doc::default(),
            docs: Vec::new(),
            stream: None,
            position: 0,
            scan_budget: workers::Budget::new(super::scan::ROWS_PER_SLICE),
            initialized: false,
            fetcher: None,
            docs_provided: false,
            index_fetches: 0,
            exec_info: ExecInfo::default(),
        }
    }

    /// `stream`, told which fields this scan reads so it decodes no others.
    fn projected(&self, mut stream: Box<dyn DocStream>) -> Box<dyn DocStream> {
        stream.set_projection(self.projection.clone());
        stream
    }

    /// Set a residual filter for conditions not covered by the index.
    ///
    /// When a filter has multiple conditions but only some are covered by the index,
    /// the remaining conditions become the residual filter applied after index lookup.
    pub fn with_residual_filter(mut self, filter: Filter) -> Self {
        // The fetcher sees candidates before this filter. Only the parent
        // LimitNode may count passing documents, including cursor pages.
        self.index_params.limit = None;
        self.index_params.offset = 0;
        self.residual_filter = Some(filter);
        self
    }

    /// Set the filter to show in explain output.
    pub fn with_explain_filter(mut self, filter: Filter) -> Self {
        self.explain_filter = Some(filter);
        self
    }

    /// Set whether to include deleted documents
    pub fn with_show_deleted(mut self, show_deleted: bool) -> Self {
        self.show_deleted = show_deleted;
        self
    }

    /// Set documents directly (retrieved via index lookup).
    ///
    /// Providing an empty vector is valid and represents an empty result set.
    pub fn with_docs(mut self, docs: Vec<Doc>) -> Self {
        self.index_fetches = docs.len() as u64;
        self.docs = docs;
        self.docs_provided = true;
        self
    }

    /// Set a document fetcher for on-demand data loading.
    ///
    /// When set, the node will fetch documents from storage during `init()`
    /// using the index scan parameters if no documents were pre-loaded.
    pub fn with_fetcher(mut self, fetcher: Arc<dyn DocFetcher>) -> Self {
        self.fetcher = Some(fetcher);
        self
    }

    /// Get the index scan parameters
    pub fn index_params(&self) -> &IndexScanParams {
        &self.index_params
    }

    /// Get the collection
    pub fn collection(&self) -> &CollectionVersion {
        &self.collection
    }

    /// Get the index name being used
    pub fn index_name(&self) -> &str {
        &self.index_params.index_name
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for IndexScanNode {
    async fn init(&mut self) -> Result<()> {
        self.position = 0;
        // Reset execution stats
        self.exec_info = ExecInfo::default();

        // If docs weren't provided and we have a fetcher, load documents via index
        if !self.docs_provided {
            if let Some(ref fetcher) = self.fetcher {
                if let Some(stream) = fetcher
                    .stream_index_scan(&self.collection.name, &self.index_params, self.show_deleted)
                    .await?
                {
                    self.stream = Some(self.projected(stream));
                    self.index_fetches = 0;
                    self.initialized = true;
                    return Ok(());
                }
                // Use index scan to get document IDs
                let scan_result = fetcher
                    .get_by_index_scan(&self.collection.name, &self.index_params)
                    .await?;

                // Track number of index key lookups (matches Go's IndexesFetched)
                // Uses raw_fetches which is the count BEFORE deduplication
                self.index_fetches = scan_result.raw_fetches();

                let doc_ids = scan_result.doc_ids();
                if let Some(short_ids) = scan_result.doc_short_ids() {
                    let stream = fetcher
                        .stream_by_doc_short_ids(
                            &self.collection.name,
                            short_ids,
                            self.show_deleted,
                        )
                        .await?;
                    self.stream = Some(self.projected(stream));
                } else if !doc_ids.is_empty() {
                    // Fetch the actual documents by their IDs
                    let result = fetcher.get_by_ids(&self.collection.name, doc_ids).await?;
                    self.docs = documents_to_plan_docs(result.docs(), &self.document_mapping)?;
                }
            }
            // Note: If no fetcher and no docs, we have an empty result set.
            // This is valid for index scans that match no documents.
        }

        self.initialized = true;
        debug!(
            collection = %self.collection.name,
            index_name = %self.index_params.index_name,
            doc_count = self.docs.len(),
            index_fetches = self.index_fetches,
            "IndexScanNode initialized"
        );
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        Ok(())
    }

    async fn next(&mut self) -> Result<bool> {
        if !self.initialized {
            return Err(crate::error::QueryError::execution(
                "IndexScanNode.next() called before init()",
            ));
        }

        // Track iteration (Go counts each call to next, including final false)
        self.exec_info.iterations += 1;

        if let Some(stream) = self.stream.as_mut() {
            loop {
                let next = stream.next_with_budget(&mut self.scan_budget).await?;
                self.index_fetches = self.index_fetches.max(stream.index_fetches());
                let Some((document, deleted)) = next else {
                    break;
                };
                let doc =
                    document_to_plan_doc_with_status(&document, &self.document_mapping, deleted)?;
                self.exec_info.docs_fetched += 1;
                self.exec_info.fields_fetched += doc.stored_field_count as u64;
                if !self.show_deleted && doc.is_deleted() {
                    continue;
                }
                if let Some(filter) = &self.residual_filter {
                    if !filter.matches(doc.fields(), &self.document_mapping)? {
                        continue;
                    }
                }
                self.current_doc = doc;
                return Ok(true);
            }
            return Ok(false);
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

            // Apply residual filter if present
            if let Some(ref filter) = self.residual_filter {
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
        if let Some(mut stream) = self.stream.take() {
            stream.close().await?;
        }
        self.docs.clear();
        self.initialized = false;
        Ok(())
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        None // IndexScanNode is a leaf node
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.document_mapping
    }

    fn kind(&self) -> &'static str {
        // Go treats an index-backed read as a normal scanNode in explain.
        "scanNode"
    }

    fn explain_inner(&self) -> serde_json::Value {
        let mut obj = serde_json::Map::new();

        // Go DefraDB uses "collectionName" and "collectionID"
        obj.insert(
            "collectionName".to_string(),
            serde_json::Value::String(self.collection.name.clone()),
        );
        obj.insert(
            "collectionID".to_string(),
            serde_json::Value::String(self.collection.version_id.clone()),
        );

        let filter = match (&self.explain_filter, &self.residual_filter) {
            (Some(shown), Some(residual)) if shown.conditions() != residual.conditions() => {
                Some(shown.and(residual.clone()))
            }
            (Some(shown), _) => Some(shown.clone()),
            (None, residual) => residual.clone(),
        };
        obj.insert(
            "indexName".to_string(),
            serde_json::Value::String(self.index_params.index_name.clone()),
        );
        obj.insert(
            "indexLimit".into(),
            serde_json::json!(self.index_params.limit),
        );
        obj.insert(
            "indexOffset".into(),
            serde_json::json!(self.index_params.offset),
        );
        obj.insert(
            "filter".to_string(),
            filter.map_or_else(
                || serde_json::Value::Null,
                |filter| filter.to_explain_json(),
            ),
        );
        obj.insert(
            "prefixes".to_string(),
            serde_json::json!(vec![format!("/{}", self.collection.resolved_root_id())]),
        );

        if self.show_deleted {
            obj.insert("showDeleted".to_string(), serde_json::Value::Bool(true));
        }

        serde_json::Value::Object(obj)
    }

    fn set_cursor_seek(&mut self, seek: CursorSeek) -> bool {
        use crate::planner::index_selection::IndexScanType;
        // Reject if the seek was built for a different index than this scan uses.
        // Seek key bytes encode field positions specific to one index — applying
        // them to a different scan's index produces incoherent results.
        if self.index_params.index_name != seek.expected_index_name {
            return false;
        }
        // When the seek applies and this scan has NO residual filter, bound the
        // fetch count so the fetcher early-terminates after `fetch_limit` PASSING
        // entries (matching Go's `indexFetches`). A residual filter rejects rows
        // AFTER the fetcher, so bounding here would under-fetch — leave unbounded.
        let bound = if self.residual_filter.is_none() {
            seek.fetch_limit
        } else {
            None
        };
        match &mut self.index_params.scan_type {
            IndexScanType::PrefixScan { reverse, .. } => {
                // Propagate the cursor's desired iteration direction into the scan type
                // BEFORE the KV iterator is created. scan_prefix() reads *reverse at
                // iterator-creation time; mutating it here ensures the storage seek
                // and bound logic run in the correct direction.
                *reverse = seek.reversed;
                self.index_params.cursor_seek = Some(seek);
                if bound.is_some() {
                    self.index_params.limit = bound;
                }
                true
            }
            IndexScanType::RangeScan { reverse, .. } => {
                *reverse = seek.reversed;
                self.index_params.cursor_seek = Some(seek);
                if bound.is_some() {
                    self.index_params.limit = bound;
                }
                true
            }
            // ExactMatch, InScan, and OrScan fetchers intentionally ignore cursor_seek
            // (they lack a RangeIterator to seek). Returning false makes CursorNode take
            // the slow path (skip-until-after / sliding-window) instead of trusting an
            // index seek that never happens, which would cause page 2 to repeat page 1.
            _ => false,
        }
    }

    fn set_cursor_fetch_limit(&mut self, limit: u64) -> bool {
        // A residual filter rejects rows AFTER the fetcher, so bounding the scan
        // would under-fetch (short/missing pages). Only bound residual-filter-free
        // scans. A value_filter is fine — it's counted and applied inside
        // collect_with_limit, which collects `limit` PASSING entries.
        if self.residual_filter.is_some() {
            return false;
        }
        self.index_params.limit = Some(limit);
        true
    }

    fn exec_info(&self) -> ExecInfo {
        let mut info = self.exec_info.clone();
        info.indexes_fetched = self.index_fetches;
        info
    }

    fn is_relation_id_index_scan(&self) -> bool {
        let Some((_, field_and_direction)) = self.index_params.index_name.split_once("__") else {
            return false;
        };
        let field_name = field_and_direction
            .strip_suffix("_ASC")
            .or_else(|| field_and_direction.strip_suffix("_DESC"))
            .unwrap_or(field_and_direction);
        field_name.ends_with("ID")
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
        obj.insert(
            "indexFetches".to_string(),
            serde_json::json!(self.index_fetches),
        );
        obj.insert(
            "indexName".to_string(),
            serde_json::Value::String(self.index_params.index_name.clone()),
        );

        serde_json::Value::Object(obj)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::DocumentMapping;
    use crate::mapper::Filter;
    use crate::planner::index_selection::{CursorSeek, IndexScanParams, IndexScanType};
    use schema::CollectionVersion;

    fn make_index_scan_node(scan_type: IndexScanType) -> IndexScanNode {
        let document_mapping = DocumentMapping::new();
        make_index_scan_node_for(
            CollectionVersion::new("test", "v1", "coll_test_001", vec![]),
            document_mapping,
            scan_type,
        )
    }

    fn make_index_scan_node_for(
        collection: CollectionVersion,
        document_mapping: DocumentMapping,
        scan_type: IndexScanType,
    ) -> IndexScanNode {
        let params = IndexScanParams {
            index_name: "idx_test".to_string(),
            scan_type,
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        IndexScanNode::new(collection, document_mapping, params)
    }

    fn make_seek() -> CursorSeek {
        CursorSeek {
            seek_key: vec![0, 1, 2],
            boundary_doc_id: None,
            inclusive: false,
            reversed: false,
            expected_index_name: "idx_test".to_string(),
            fetch_limit: None,
        }
    }

    #[test]
    fn index_scan_yields_across_successive_pulls() {
        workers::block_on(async {
            let rows = super::super::scan::ROWS_PER_SLICE as usize;
            let docs = (0..rows)
                .map(|row| {
                    let mut doc = Doc::new(1);
                    doc.set_doc_id(row.to_string());
                    doc
                })
                .collect();
            let mut scan =
                make_index_scan_node(IndexScanType::ExactMatch { values: vec![] }).with_docs(docs);
            scan.init().await.unwrap();

            for row in 0..rows {
                {
                    let mut next = std::pin::pin!(scan.next());
                    if row + 1 == rows {
                        assert!(futures::poll!(next.as_mut()).is_pending());
                    }
                    assert!(next.await.unwrap());
                }
                assert_eq!(scan.value().doc_id(), Some(row.to_string().as_str()));
            }
            assert!(!scan.next().await.unwrap());
        })
        .unwrap()
    }

    #[test]
    fn explain_uses_go_scan_shape_with_filter_and_prefixes() {
        let mut collection = CollectionVersion::new("Person", "v1", "coll-person", vec![]);
        collection.root_id = 2;
        let node = make_index_scan_node_for(
            collection,
            DocumentMapping::new(),
            IndexScanType::ExactMatch { values: vec![] },
        )
        .with_explain_filter(Filter::from_conditions(serde_json::Map::from_iter([(
            "name".to_string(),
            serde_json::json!({"_like": "%vid%"}),
        )])));

        assert_eq!(
            node.explain(),
            serde_json::json!({
                "scanNode": {
                    "collectionName": "Person",
                    "collectionID": "v1",
                    "indexName": "idx_test",
                    "indexLimit": serde_json::Value::Null,
                    "indexOffset": 0,
                    "filter": {"name": {"_like": "%vid%"}},
                    "prefixes": ["/2"],
                }
            })
        );
    }

    #[test]
    fn explain_keeps_docid_filter_conditions() {
        let mut collection = CollectionVersion::new("Person", "v1", "coll-person", vec![]);
        collection.root_id = 2;
        let node = make_index_scan_node_for(
            collection,
            DocumentMapping::new(),
            IndexScanType::ExactMatch { values: vec![] },
        )
        .with_explain_filter(Filter::from_conditions(serde_json::Map::from_iter([
            ("_docID".to_string(), serde_json::json!({"_eq": "bae-1"})),
            ("name".to_string(), serde_json::json!({"_like": "%vid%"})),
        ])));

        assert_eq!(
            node.explain()["scanNode"]["filter"],
            serde_json::json!({"_docID": {"_eq": "bae-1"}, "name": {"_like": "%vid%"}}),
        );
    }

    #[test]
    fn explain_keeps_both_distinct_scan_filters() {
        let node = make_index_scan_node(IndexScanType::ExactMatch { values: vec![] })
            .with_explain_filter(Filter::from_conditions(serde_json::Map::from_iter([(
                "name".to_string(),
                serde_json::json!({"_eq": "Ada"}),
            )])))
            .with_residual_filter(Filter::from_conditions(serde_json::Map::from_iter([(
                "score".to_string(),
                serde_json::json!({"_gt": 1}),
            )])));
        assert_eq!(
            node.explain()["scanNode"]["filter"],
            serde_json::json!({
                "_and": [{"name": {"_eq": "Ada"}}, {"score": {"_gt": 1}}]
            })
        );
    }

    #[test]
    fn explain_names_the_selected_index() {
        let mut collection = CollectionVersion::new("Person", "v1", "coll-person", vec![]);
        collection.root_id = 2;
        let node = make_index_scan_node_for(
            collection,
            DocumentMapping::new(),
            IndexScanType::ExactMatch { values: vec![] },
        );

        let explain = node.explain();
        assert_eq!(explain["scanNode"]["filter"], serde_json::Value::Null);
        assert_eq!(explain["scanNode"]["prefixes"], serde_json::json!(["/2"]));
        assert_eq!(explain["scanNode"]["indexName"], "idx_test");
        assert_eq!(explain["scanNode"]["indexLimit"], serde_json::Value::Null);
        assert_eq!(explain["scanNode"]["indexOffset"], 0);
        assert!(explain["scanNode"].get("indexFetches").is_none());
    }

    #[test]
    fn set_cursor_seek_returns_false_for_exact_match() {
        let mut node = make_index_scan_node(IndexScanType::ExactMatch { values: vec![] });
        let applied = node.set_cursor_seek(make_seek());
        assert!(
            !applied,
            "ExactMatch must return false (fetcher ignores cursor_seek)"
        );
        assert!(
            node.index_params.cursor_seek.is_none(),
            "cursor_seek must not be stored for ExactMatch"
        );
    }

    #[test]
    fn set_cursor_seek_returns_false_for_in_scan() {
        let mut node = make_index_scan_node(IndexScanType::InScan {
            values: vec![],
            suffix_values: vec![],
        });
        let applied = node.set_cursor_seek(make_seek());
        assert!(
            !applied,
            "InScan must return false (fetcher ignores cursor_seek)"
        );
        assert!(node.index_params.cursor_seek.is_none());
    }

    #[test]
    fn set_cursor_seek_returns_false_for_or_scan() {
        let mut node = make_index_scan_node(IndexScanType::OrScan { branches: vec![] });
        let applied = node.set_cursor_seek(make_seek());
        assert!(
            !applied,
            "OrScan must return false (fetcher ignores cursor_seek)"
        );
        assert!(node.index_params.cursor_seek.is_none());
    }

    #[test]
    fn set_cursor_seek_returns_true_for_prefix_scan() {
        let mut node = make_index_scan_node(IndexScanType::PrefixScan {
            prefix_values: vec![],
            reverse: false,
        });
        let applied = node.set_cursor_seek(make_seek());
        assert!(applied, "PrefixScan must return true");
        assert!(
            node.index_params.cursor_seek.is_some(),
            "cursor_seek must be stored for PrefixScan"
        );
    }

    #[test]
    fn set_cursor_seek_returns_true_for_range_scan() {
        use storage::index::Bound;
        let mut node = make_index_scan_node(IndexScanType::RangeScan {
            prefix_values: vec![],
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            reverse: false,
        });
        let applied = node.set_cursor_seek(make_seek());
        assert!(applied, "RangeScan must return true");
        assert!(
            node.index_params.cursor_seek.is_some(),
            "cursor_seek must be stored for RangeScan"
        );
    }

    #[test]
    fn set_cursor_seek_propagates_reversed_into_prefix_scan() {
        // Regression: set_cursor_seek must mutate scan_type.reverse so that
        // scan_prefix() (called at iterator-creation time, before apply_cursor_seek)
        // uses the cursor's direction. Without this mutation the KV iterator is
        // created in the wrong direction and apply_cursor_seek's debug_assert fires.
        let mut node = make_index_scan_node(IndexScanType::PrefixScan {
            prefix_values: vec![],
            reverse: false, // initially forward
        });
        let seek = CursorSeek {
            seek_key: vec![0, 1, 2],
            boundary_doc_id: None,
            inclusive: false,
            reversed: true, // cursor wants backward iteration
            expected_index_name: "idx_test".to_string(),
            fetch_limit: None,
        };
        let applied = node.set_cursor_seek(seek);
        assert!(applied, "PrefixScan must return true");
        match &node.index_params.scan_type {
            IndexScanType::PrefixScan { reverse, .. } => {
                assert!(
                    *reverse,
                    "scan_type.reverse must be updated to match seek.reversed"
                );
            }
            _ => panic!("expected PrefixScan"),
        }
    }

    #[test]
    fn set_cursor_seek_propagates_reversed_into_range_scan() {
        use storage::index::Bound;
        let mut node = make_index_scan_node(IndexScanType::RangeScan {
            prefix_values: vec![],
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            reverse: false, // initially forward
        });
        let seek = CursorSeek {
            seek_key: vec![0, 1, 2],
            boundary_doc_id: None,
            inclusive: false,
            reversed: true, // cursor wants backward iteration
            expected_index_name: "idx_test".to_string(),
            fetch_limit: None,
        };
        let applied = node.set_cursor_seek(seek);
        assert!(applied, "RangeScan must return true");
        match &node.index_params.scan_type {
            IndexScanType::RangeScan { reverse, .. } => {
                assert!(
                    *reverse,
                    "scan_type.reverse must be updated to match seek.reversed"
                );
            }
            _ => panic!("expected RangeScan"),
        }
    }

    #[test]
    fn set_cursor_seek_returns_false_for_mismatched_index_name() {
        // If the seek was built for a different index than this scan uses,
        // set_cursor_seek must reject it so that bytes encoded for one index's
        // field positions are never applied to a different index scan.
        let mut node = make_index_scan_node(IndexScanType::PrefixScan {
            prefix_values: vec![],
            reverse: false,
        });
        let seek = CursorSeek {
            seek_key: vec![0, 1, 2],
            boundary_doc_id: None,
            inclusive: false,
            reversed: false,
            expected_index_name: "idx_different".to_string(), // does not match "idx_test"
            fetch_limit: None,
        };
        let applied = node.set_cursor_seek(seek);
        assert!(
            !applied,
            "seek for wrong index must be rejected (expected_index_name mismatch)"
        );
        assert!(
            node.index_params.cursor_seek.is_none(),
            "cursor_seek must not be stored when index name mismatches"
        );
    }

    #[test]
    fn set_cursor_fetch_limit_sets_limit_without_residual_filter() {
        let mut node = make_index_scan_node(IndexScanType::PrefixScan {
            prefix_values: vec![],
            reverse: false,
        });
        assert!(node.index_params.limit.is_none());
        let applied = node.set_cursor_fetch_limit(4);
        assert!(applied, "must bound a residual-filter-free scan");
        assert_eq!(
            node.index_params.limit,
            Some(4),
            "limit must be set to page_size + 1"
        );
    }

    #[test]
    fn set_cursor_fetch_limit_rejected_with_residual_filter() {
        use crate::mapper::Filter;
        let mut node = make_index_scan_node(IndexScanType::PrefixScan {
            prefix_values: vec![],
            reverse: false,
        })
        .with_residual_filter(Filter::new());
        let applied = node.set_cursor_fetch_limit(4);
        assert!(
            !applied,
            "must NOT bound a scan with a residual filter (would under-fetch)"
        );
        assert!(
            node.index_params.limit.is_none(),
            "limit must stay None when a residual filter is present"
        );
    }

    #[test]
    fn set_cursor_seek_applies_fetch_limit_without_residual_filter() {
        let mut node = make_index_scan_node(IndexScanType::RangeScan {
            prefix_values: vec![],
            lower: storage::index::Bound::Unbounded,
            upper: storage::index::Bound::Unbounded,
            reverse: false,
        });
        let mut seek = make_seek();
        seek.fetch_limit = Some(4);
        let applied = node.set_cursor_seek(seek);
        assert!(applied);
        assert_eq!(
            node.index_params.limit,
            Some(4),
            "applied seek with fetch_limit must bound the scan"
        );
    }

    #[test]
    fn set_cursor_seek_skips_fetch_limit_with_residual_filter() {
        use crate::mapper::Filter;
        let mut node = make_index_scan_node(IndexScanType::RangeScan {
            prefix_values: vec![],
            lower: storage::index::Bound::Unbounded,
            upper: storage::index::Bound::Unbounded,
            reverse: false,
        })
        .with_residual_filter(Filter::new());
        let mut seek = make_seek();
        seek.fetch_limit = Some(4);
        let applied = node.set_cursor_seek(seek);
        assert!(applied, "seek still applies (sets cursor_seek + direction)");
        assert!(
            node.index_params.limit.is_none(),
            "fetch_limit must NOT bound a scan with a residual filter"
        );
        assert!(
            node.index_params.cursor_seek.is_some(),
            "seek itself is still stored"
        );
    }
}
