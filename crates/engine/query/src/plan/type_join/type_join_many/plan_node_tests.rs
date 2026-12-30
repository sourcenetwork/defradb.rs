use async_trait::async_trait;
use document::{Document, NormalValue};
use regolith::sync::SegQueue;
use schema::{CollectionVersion, FieldDescription, FieldKind};
use serde_json::json;
use std::sync::Arc;

use crate::document::DocumentMapping;
use crate::error::Result;
use crate::fetcher::{DocFetcher, FetchByIdsResult, IndexScanResult};
use crate::planner::{Doc, IndexScanParams, IndexScanType, PlanNode};

use super::super::JoinSide;
use super::node::TypeJoinMany;

/// Counts the drain marker the way `ScanNode` does: nested drains stack, so an
/// `init` sees it set for as long as any drain is running.
struct MockPlanNode {
    docs: Vec<Doc>,
    mapping: DocumentMapping,
    current: Doc,
    position: usize,
    parent_drains: usize,
    drain_log: Option<Arc<SegQueue<String>>>,
    fail_next: bool,
    hang_next: bool,
}

impl MockPlanNode {
    fn new(docs: Vec<Doc>, mapping: DocumentMapping) -> Self {
        Self {
            docs,
            mapping,
            current: Doc::default(),
            position: 0,
            parent_drains: 0,
            drain_log: None,
            fail_next: false,
            hang_next: false,
        }
    }

    fn logging_drain(
        docs: Vec<Doc>,
        mapping: DocumentMapping,
        drain_log: Arc<SegQueue<String>>,
    ) -> Self {
        Self {
            drain_log: Some(drain_log),
            ..Self::new(docs, mapping)
        }
    }

    /// A parent whose first pull fails, as a failed read would.
    fn failing_drain(
        docs: Vec<Doc>,
        mapping: DocumentMapping,
        drain_log: Arc<SegQueue<String>>,
    ) -> Self {
        Self {
            fail_next: true,
            ..Self::logging_drain(docs, mapping, drain_log)
        }
    }

    /// A parent whose first pull never resolves, as a read waiting on a remote
    /// check does until its query is cancelled.
    fn hanging_drain(
        docs: Vec<Doc>,
        mapping: DocumentMapping,
        drain_log: Arc<SegQueue<String>>,
    ) -> Self {
        Self {
            hang_next: true,
            ..Self::logging_drain(docs, mapping, drain_log)
        }
    }

    fn log(&self, event: &str) {
        if let Some(log) = &self.drain_log {
            log.push(event.to_string());
        }
    }
}

/// Everything the log holds so far, in order.
fn logged(log: &SegQueue<String>) -> Vec<String> {
    std::iter::from_fn(|| log.pop()).collect()
}

#[derive(Default)]
struct IndexedMockFetcher {
    docs: Vec<Document>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for IndexedMockFetcher {
    async fn stream_by_doc_ids(
        &self,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> Result<Option<Box<dyn crate::doc_stream::DocStream>>> {
        Ok(None)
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
        Ok(self.docs.clone())
    }

    /// In-memory mock: there is no storage to stream from.
    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
        Ok(Box::new(crate::doc_stream::VecStream::new(
            self.get_all_with_deleted(collection_name, show_deleted)
                .await?,
        )))
    }

    async fn get_by_ids(
        &self,
        _collection_name: &str,
        doc_ids: &[String],
    ) -> Result<FetchByIdsResult> {
        let mut found = Vec::new();
        let mut missing = Vec::new();

        for doc_id in doc_ids {
            match self
                .docs
                .iter()
                .find(|doc| doc.id().is_some_and(|id| id.to_string() == *doc_id))
            {
                Some(doc) => found.push(doc.clone()),
                None => missing.push(doc_id.clone()),
            }
        }

        Ok(FetchByIdsResult::partial(found, missing))
    }

    async fn get_by_field_value(
        &self,
        _collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> Result<Vec<Document>> {
        Ok(self
            .docs
            .iter()
            .filter(|doc| doc.get(field_name).and_then(|v| v.as_str()) == Some(value))
            .cloned()
            .collect())
    }

    async fn get_by_index_scan(
        &self,
        _collection_name: &str,
        params: &IndexScanParams,
    ) -> Result<IndexScanResult> {
        let values: Vec<&str> = match &params.scan_type {
            IndexScanType::ExactMatch { values } => values
                .iter()
                .filter_map(|value| match value {
                    NormalValue::String(value) => Some(value.as_str()),
                    _ => None,
                })
                .collect(),
            IndexScanType::InScan { values, .. } => values
                .iter()
                .filter_map(|value| match value {
                    NormalValue::String(value) => Some(value.as_str()),
                    _ => None,
                })
                .collect(),
            other => panic!("unexpected index scan type in test: {other:?}"),
        };

        let mut doc_ids = Vec::new();
        let mut raw_fetches = 0u64;
        for value in values {
            for doc in &self.docs {
                if doc.get("_authorID").and_then(|v| v.as_str()) == Some(value) {
                    raw_fetches += 1;
                    if let Some(doc_id) = doc.id() {
                        doc_ids.push(doc_id.to_string());
                    }
                }
            }
        }

        Ok(IndexScanResult::with_raw_count(doc_ids, raw_fetches))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for MockPlanNode {
    async fn init(&mut self) -> Result<()> {
        self.position = 0;
        self.current = Doc::default();
        self.log(&format!("init:{}", self.parent_drains > 0));
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        Ok(())
    }

    async fn next(&mut self) -> Result<bool> {
        if self.hang_next {
            std::future::pending::<()>().await;
        }
        if self.fail_next {
            return Err(crate::error::QueryError::execution(
                "the parent read failed",
            ));
        }
        if self.position >= self.docs.len() {
            return Ok(false);
        }

        self.current = self.docs[self.position].deep_clone();
        self.position += 1;
        Ok(true)
    }

    fn value(&self) -> &Doc {
        &self.current
    }

    async fn close(&mut self) -> Result<()> {
        self.log("close");
        Ok(())
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        None
    }

    fn set_parent_drain(&mut self, draining: bool) {
        if draining {
            self.parent_drains += 1;
        } else {
            self.parent_drains = self.parent_drains.saturating_sub(1);
        }
        self.log(&format!("set:{draining}"));
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.mapping
    }

    fn kind(&self) -> &'static str {
        "mockPlan"
    }
}

fn make_parent_collection() -> CollectionVersion {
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
            FieldDescription::new(
                "2",
                "posts",
                FieldKind::relation("posts", true),
                schema::CType::LwwRegister,
            )
            .with_relation_name("author_posts"),
        ],
    )
}

fn make_child_collection() -> CollectionVersion {
    CollectionVersion::new(
        "posts",
        "v1",
        "posts-v1",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "2",
                "title",
                FieldKind::string(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "3",
                "author",
                FieldKind::relation("users", false),
                schema::CType::LwwRegister,
            )
            .with_relation_name("author_posts")
            .as_primary(),
            FieldDescription::new(
                "4",
                "_authorID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            )
            .with_relation_name("author_posts")
            .as_primary(),
        ],
    )
}

fn make_parent_mapping() -> DocumentMapping {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "posts");
    mapping
}

fn make_child_mapping() -> DocumentMapping {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "title");
    mapping.add(2, "author");
    mapping.add(3, "_authorID");
    mapping.add_render_key(0, "_docID");
    mapping.add_render_key(1, "title");
    mapping
}

fn make_parent_doc(doc_id: &str) -> Doc {
    let mut doc = Doc::new(2);
    doc.set_doc_id(doc_id);
    doc.stored_field_count = 1;
    doc
}

fn make_child_doc(doc_id: &str, title: &str, parent_id: &str) -> Doc {
    let mut doc = Doc::new(4);
    doc.set_doc_id(doc_id);
    doc.set(1, json!(title));
    doc.set(3, json!(parent_id));
    doc.stored_field_count = 3;
    doc
}

fn make_child_storage_doc(doc_id: &str, title: &str, parent_id: &str) -> Document {
    crate::test_utils::doc_from_json(&format!(
        r#"{{"_docID":"{doc_id}","title":"{title}","_authorID":"{parent_id}"}}"#
    ))
}

async fn build_join(parent_scoped: bool) -> TypeJoinMany {
    let parent_collection = make_parent_collection();
    let child_collection = make_child_collection();

    let parent_mapping = make_parent_mapping();
    let child_mapping = make_child_mapping();

    let parent_docs = vec![make_parent_doc("user-1"), make_parent_doc("user-3")];
    let child_docs = vec![
        make_child_doc("post-1", "hello", "user-1"),
        make_child_doc("post-2", "skip", "user-2"),
        make_child_doc("post-3", "world", "user-3"),
    ];

    let parent_plan: Box<dyn PlanNode> = Box::new(MockPlanNode::new(parent_docs, parent_mapping));
    let child_plan: Box<dyn PlanNode> = Box::new(MockPlanNode::new(child_docs, child_mapping));

    let mut join_mapping = make_parent_mapping();
    join_mapping.set_child_at(1, make_child_mapping());

    let parent_side = JoinSide::new(
        parent_collection.clone(),
        parent_collection.field_by_name("posts").unwrap().clone(),
        1,
    )
    .unwrap();
    let child_side = JoinSide::new(
        child_collection.clone(),
        child_collection.field_by_name("author").unwrap().clone(),
        2,
    )
    .unwrap();

    let join = TypeJoinMany::new(
        parent_plan,
        child_plan,
        parent_side,
        child_side,
        join_mapping,
    )
    .unwrap();

    if parent_scoped {
        join.with_parent_scoped_child_cache()
    } else {
        join
    }
}

#[test]
fn init_restricts_child_cache_to_parent_scope_when_enabled() {
    workers::block_on(async {
        let mut join = build_join(true).await;

        join.init().await.unwrap();

        assert_eq!(join.child_cache.len(), 2);
        assert!(join.child_cache.contains_key("user-1"));
        assert!(join.child_cache.contains_key("user-3"));
        assert!(!join.child_cache.contains_key("user-2"));
        assert_eq!(join.total_children_in_cache, 2);
    })
    .unwrap()
}

#[test]
fn init_keeps_all_children_without_parent_scope_restriction() {
    workers::block_on(async {
        let mut join = build_join(false).await;

        join.init().await.unwrap();

        assert_eq!(join.child_cache.len(), 3);
        assert!(join.child_cache.contains_key("user-1"));
        assert!(join.child_cache.contains_key("user-2"));
        assert!(join.child_cache.contains_key("user-3"));
        assert_eq!(join.total_children_in_cache, 3);
    })
    .unwrap()
}

#[test]
fn child_limit_iterations_include_terminal_call_per_parent() {
    workers::block_on(async {
        for per_parent in [false, true] {
            let join = build_join(false).await.with_limit(1);
            let mut join = if per_parent {
                join.with_per_parent_child_scan()
            } else {
                join
            };

            join.init().await.unwrap();
            join.start().await.unwrap();
            while join.next().await.unwrap() {}

            assert_eq!(join.child_limit_iterations, 4);
        }
    })
    .unwrap()
}

#[test]
fn init_builds_child_cache_from_indexed_fetch() {
    workers::block_on(async {
        let parent_collection = make_parent_collection();
        let child_collection = make_child_collection();

        let parent_plan: Box<dyn PlanNode> = Box::new(MockPlanNode::new(
            vec![make_parent_doc("user-1"), make_parent_doc("user-3")],
            make_parent_mapping(),
        ));
        let child_plan: Box<dyn PlanNode> =
            Box::new(MockPlanNode::new(Vec::new(), make_child_mapping()));

        let mut join_mapping = make_parent_mapping();
        join_mapping.set_child_at(1, make_child_mapping());

        let parent_side = JoinSide::new(
            parent_collection.clone(),
            parent_collection.field_by_name("posts").unwrap().clone(),
            1,
        )
        .unwrap();
        let child_side = JoinSide::new(
            child_collection.clone(),
            child_collection.field_by_name("author").unwrap().clone(),
            2,
        )
        .unwrap();

        let fetcher = Arc::new(IndexedMockFetcher {
            docs: vec![
                make_child_storage_doc(
                    "bae-7b649bba-3168-5c05-827c-514c0f8d56fd",
                    "hello",
                    "user-1",
                ),
                make_child_storage_doc(
                    "bae-4500bd3f-c7d3-5254-b4c2-54b7b0b23f30",
                    "skip",
                    "user-2",
                ),
                make_child_storage_doc(
                    "bae-bdeed30f-a5e4-5952-93df-27eccec5a5b9",
                    "world",
                    "user-3",
                ),
            ],
        });

        let mut join = TypeJoinMany::new(
            parent_plan,
            child_plan,
            parent_side,
            child_side,
            join_mapping,
        )
        .unwrap()
        .with_indexed_child_fetch(fetcher, "posts", "_authorID", "posts__authorID_ASC");

        join.init().await.unwrap();

        assert_eq!(join.child_cache.len(), 2);
        assert!(join.child_cache.contains_key("user-1"));
        assert!(join.child_cache.contains_key("user-3"));
        assert!(!join.child_cache.contains_key("user-2"));
        assert_eq!(join.total_children_in_cache, 2);
        assert_eq!(join.child_exec_info.indexes_fetched, 2);
        assert_eq!(join.child_exec_info.fields_fetched, 4);
    })
    .unwrap()
}

#[test]
fn debug_explain_wraps_grouped_child_in_group_and_pipe_nodes() {
    workers::block_on(async {
        let join = build_join(false)
            .await
            .with_group_by(crate::mapper::GroupBy::new(vec!["title".into()]));

        let explain = join.explain_debug();

        assert_eq!(
            explain.pointer(
                "/typeIndexJoin/typeJoinMany/subType/selectTopNode/groupNode/selectNode/pipeNode"
            ),
            Some(&json!({ "mockPlan": {} }))
        );
    })
    .unwrap()
}

/// A join that collects its parent IDs for an indexed child fetch over
/// `parent_plan`.
fn indexed_join(parent_plan: Box<dyn PlanNode>) -> TypeJoinMany {
    let parent_collection = make_parent_collection();
    let child_collection = make_child_collection();
    let child_plan: Box<dyn PlanNode> =
        Box::new(MockPlanNode::new(Vec::new(), make_child_mapping()));

    let mut join_mapping = make_parent_mapping();
    join_mapping.set_child_at(1, make_child_mapping());
    let parent_side = JoinSide::new(
        parent_collection.clone(),
        parent_collection.field_by_name("posts").unwrap().clone(),
        1,
    )
    .unwrap();
    let child_side = JoinSide::new(
        child_collection.clone(),
        child_collection.field_by_name("author").unwrap().clone(),
        2,
    )
    .unwrap();
    let fetcher = Arc::new(IndexedMockFetcher {
        docs: vec![make_child_storage_doc(
            "bae-7b649bba-3168-5c05-827c-514c0f8d56fd",
            "hello",
            "user-1",
        )],
    });
    TypeJoinMany::new(
        parent_plan,
        child_plan,
        parent_side,
        child_side,
        join_mapping,
    )
    .unwrap()
    .with_indexed_child_fetch(fetcher, "posts", "_authorID", "posts__authorID_ASC")
}

/// Collecting parent IDs for an indexed child fetch drains the parent plan
/// with the drain marker set, so a routed scan below knows the read check above
/// the join is not filling its page, and clears it once the drain is done.
#[test]
fn parent_drain_marks_the_parent_plan_and_clears_it_afterwards() {
    workers::block_on(async {
        let log = Arc::new(SegQueue::new());
        let parent_plan: Box<dyn PlanNode> = Box::new(MockPlanNode::logging_drain(
            vec![make_parent_doc("user-1"), make_parent_doc("user-3")],
            make_parent_mapping(),
            log.clone(),
        ));
        let mut join = indexed_join(parent_plan);

        join.init().await.unwrap();

        let log = logged(&log);
        assert!(
            log.starts_with(&[
                "set:true".to_string(),
                "init:true".to_string(),
                "close".to_string(),
                "set:false".to_string()
            ]),
            "the parent drain runs with the marker set and clears it: {log:?}"
        );
        assert_eq!(log.last().map(String::as_str), Some("init:false"));
    })
    .unwrap()
}

/// A join drained by an outer join keeps the marker set for the outer drain's
/// whole run: the inner join's own drain must not clear it, or the parent scan
/// below initialises with the read checks above bypassed and opens the index
/// stream the drain must not use.
#[test]
fn a_nested_join_drain_keeps_the_marker_set_for_the_outer_drain() {
    workers::block_on(async {
        let log = Arc::new(SegQueue::new());
        let parent_plan: Box<dyn PlanNode> = Box::new(MockPlanNode::logging_drain(
            vec![make_parent_doc("user-1"), make_parent_doc("user-3")],
            make_parent_mapping(),
            log.clone(),
        ));
        let mut outer = indexed_join(Box::new(indexed_join(parent_plan)));

        outer.init().await.unwrap();

        let inits: Vec<String> = logged(&log)
            .into_iter()
            .filter(|event| event.starts_with("init:"))
            .collect();
        // The outer drain initialises the inner join twice (its own drain, then
        // its real init), both under the outer marker. Only the outer join's
        // real init, after its drain ended, sees the marker down.
        assert_eq!(
            inits,
            ["init:true", "init:true", "init:true", "init:false"],
            "every init during the outer drain sees the marker set"
        );
    })
    .unwrap()
}

/// A failed drain closes the parent plan and clears the marker, so nothing the
/// scan below does afterwards runs as if a drain were still going on.
#[test]
fn a_failed_parent_drain_closes_the_parent_and_clears_the_marker() {
    workers::block_on(async {
        let log = Arc::new(SegQueue::new());
        let parent_plan: Box<dyn PlanNode> = Box::new(MockPlanNode::failing_drain(
            vec![make_parent_doc("user-1")],
            make_parent_mapping(),
            log.clone(),
        ));
        let mut join = indexed_join(parent_plan);

        assert!(join.init().await.is_err());

        assert_eq!(
            logged(&log),
            ["set:true", "init:true", "close", "set:false"],
            "the parent is closed and the marker cleared on the error path"
        );
    })
    .unwrap()
}

/// A drain whose future is dropped mid-await (a query timeout) still takes the
/// marker down, so a plan that outlives the future does not keep its scan in
/// drain mode.
#[test]
fn a_cancelled_parent_drain_clears_the_marker() {
    workers::block_on(async {
        let log = Arc::new(SegQueue::new());
        let parent_plan: Box<dyn PlanNode> = Box::new(MockPlanNode::hanging_drain(
            vec![make_parent_doc("user-1")],
            make_parent_mapping(),
            log.clone(),
        ));
        let mut join = indexed_join(parent_plan);

        // The first poll parks in the parent's pull; dropping the future is the
        // cancellation.
        assert!(futures::FutureExt::now_or_never(join.init()).is_none());

        assert_eq!(
            logged(&log),
            ["set:true", "init:true", "set:false"],
            "the marker is cleared though the drain never finished"
        );
    })
    .unwrap()
}
