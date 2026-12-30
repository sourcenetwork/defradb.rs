//! CachedViewFetcher for reading from materialized view caches.
//!
//! This plan node reads pre-computed results from a materialized view's cache
//! instead of executing the view's query.

use async_trait::async_trait;
use bytes::Bytes;
use std::collections::VecDeque;
use std::sync::Arc;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::fetcher::{
    DocFetcher, ViewCacheItem, ViewCachePage, ViewCacheStream, VIEW_CACHE_PAGE_MAX_BYTES,
    VIEW_CACHE_PAGE_MAX_ITEMS,
};
use crate::plan::view_cache::unmarshal_view_item;
use crate::planner::{Doc, ExecInfo, PlanNode};

struct VecViewCacheStream {
    items: std::vec::IntoIter<Bytes>,
    next_position: u64,
}

impl VecViewCacheStream {
    fn new(items: Vec<Bytes>) -> Self {
        Self {
            items: items.into_iter(),
            next_position: 0,
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ViewCacheStream for VecViewCacheStream {
    async fn next_page(&mut self, max_items: usize, max_bytes: usize) -> Result<ViewCachePage> {
        let mut items = Vec::new();
        let mut bytes = 0usize;
        for _ in 0..max_items {
            let Some(value) = self.items.next() else {
                return Ok(ViewCachePage {
                    items,
                    exhausted: true,
                });
            };
            bytes = bytes.saturating_add(value.len());
            items.push(ViewCacheItem {
                position: self.next_position,
                bytes: value,
            });
            self.next_position += 1;
            if bytes >= max_bytes {
                break;
            }
        }
        Ok(ViewCachePage {
            exhausted: self.items.as_slice().is_empty(),
            items,
        })
    }
}

/// CachedViewFetcher reads documents from a materialized view's cache.
///
/// When a view is marked as materialized (is_materialized = true), query results
/// are cached. This node reads from that cache instead of executing the view query.
pub struct CachedViewFetcher {
    /// Collection root ID for constructing ViewCacheKey prefixes
    collection_id: u32,
    /// Materialized view name for diagnostics
    collection_name: String,
    /// Document mapping for deserializing cached items
    document_mapping: DocumentMapping,
    /// Bounded stream over the materialized view's cache rows
    stream: Option<Box<dyn ViewCacheStream>>,
    /// Current bounded page from the cache stream
    page: VecDeque<ViewCacheItem>,
    /// Whether the cache stream has no more rows
    exhausted: bool,
    /// Whether init has been called
    initialized: bool,
    /// Current document value
    current_doc: Doc,
    /// Document fetcher for loading cache entries
    fetcher: Option<Arc<dyn DocFetcher>>,
    /// Execution statistics
    exec_info: ExecInfo,
}

impl CachedViewFetcher {
    /// Create a new CachedViewFetcher for the given collection.
    pub fn new(
        collection_id: u32,
        collection_name: impl Into<String>,
        document_mapping: DocumentMapping,
    ) -> Self {
        Self {
            collection_id,
            collection_name: collection_name.into(),
            document_mapping,
            stream: None,
            page: VecDeque::new(),
            exhausted: false,
            initialized: false,
            current_doc: Doc::default(),
            fetcher: None,
            exec_info: ExecInfo::default(),
        }
    }

    /// Set the fetcher for loading cached view items.
    pub fn with_fetcher(mut self, fetcher: Arc<dyn DocFetcher>) -> Self {
        self.fetcher = Some(fetcher);
        self
    }

    /// Get the collection ID
    pub fn collection_id(&self) -> u32 {
        self.collection_id
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for CachedViewFetcher {
    async fn init(&mut self) -> Result<()> {
        self.exec_info = ExecInfo::default();
        self.page.clear();
        self.exhausted = false;
        if let Some(mut stream) = self.stream.take() {
            stream.close().await?;
        }

        if let Some(ref fetcher) = self.fetcher {
            self.stream = match fetcher.open_view_cache_stream(self.collection_id).await? {
                Some(stream) => Some(stream),
                None => Some(Box::new(VecViewCacheStream::new(
                    fetcher.get_view_cache_items(self.collection_id).await?,
                ))),
            };
        } else {
            self.exhausted = true;
        }

        self.initialized = true;
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        Ok(())
    }

    async fn next(&mut self) -> Result<bool> {
        if !self.initialized {
            return Err(QueryError::execution(
                "CachedViewFetcher.next() called before init()",
            ));
        }

        self.exec_info.iterations += 1;
        loop {
            if let Some(item) = self.page.pop_front() {
                let doc =
                    unmarshal_view_item(&item.bytes, &self.document_mapping).map_err(|error| {
                        QueryError::CorruptViewCacheRow {
                            view: self.collection_name.clone(),
                            position: item.position,
                            message: error.to_string(),
                        }
                    })?;
                self.current_doc = doc;
                self.exec_info.docs_fetched += 1;
                return Ok(true);
            }

            if self.exhausted {
                return Ok(false);
            }
            let Some(stream) = self.stream.as_mut() else {
                self.exhausted = true;
                return Ok(false);
            };
            let page = stream
                .next_page(VIEW_CACHE_PAGE_MAX_ITEMS, VIEW_CACHE_PAGE_MAX_BYTES)
                .await?;
            if page.exhausted {
                self.exhausted = true;
            }
            if page.items.is_empty() {
                return Ok(false);
            }
            self.page.extend(page.items);
        }
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    async fn close(&mut self) -> Result<()> {
        let closed = match self.stream.take() {
            Some(mut stream) => stream.close().await,
            None => Ok(()),
        };
        self.page.clear();
        self.exhausted = true;
        self.initialized = false;
        closed
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        None // CachedViewFetcher is a leaf node
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.document_mapping
    }

    fn kind(&self) -> &'static str {
        "scanNode"
    }

    fn explain_inner(&self) -> serde_json::Value {
        let mut obj = serde_json::Map::new();
        obj.insert("filter".to_string(), serde_json::Value::Null);
        obj.insert(
            "collectionName".to_string(),
            serde_json::Value::String(String::new()),
        );
        obj.insert(
            "collectionID".to_string(),
            serde_json::Value::String(String::new()),
        );
        obj.insert(
            "prefixes".to_string(),
            serde_json::json!([format!("/{}", self.collection_id)]),
        );
        serde_json::Value::Object(obj)
    }

    fn exec_info(&self) -> ExecInfo {
        self.exec_info.clone()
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
            serde_json::json!(self.exec_info.indexes_fetched),
        );
        serde_json::Value::Object(obj)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;
    use crate::fetcher::{FetchByIdsResult, ViewCachePage};

    struct TestStream {
        items: VecDeque<ViewCacheItem>,
        page_calls: Arc<AtomicUsize>,
        close_calls: Arc<AtomicUsize>,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl ViewCacheStream for TestStream {
        async fn next_page(&mut self, max_items: usize, max_bytes: usize) -> Result<ViewCachePage> {
            self.page_calls.fetch_add(1, Ordering::SeqCst);
            let mut items = Vec::new();
            let mut bytes = 0usize;
            while items.len() < max_items {
                let Some(item) = self.items.pop_front() else {
                    break;
                };
                bytes = bytes.saturating_add(item.bytes.len());
                items.push(item);
                if bytes >= max_bytes {
                    break;
                }
            }
            let exhausted = self.items.is_empty();
            Ok(ViewCachePage { items, exhausted })
        }

        async fn close(&mut self) -> Result<()> {
            self.close_calls.fetch_add(1, Ordering::SeqCst);
            self.items.clear();
            Ok(())
        }
    }

    struct TestFetcher {
        items: Vec<ViewCacheItem>,
        opened: Arc<AtomicUsize>,
        page_calls: Arc<AtomicUsize>,
        close_calls: Arc<AtomicUsize>,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl DocFetcher for TestFetcher {
        async fn get_all(&self, _collection_name: &str) -> Result<Vec<document::Document>> {
            Ok(Vec::new())
        }

        async fn stream_by_doc_ids(
            &self,
            _collection_name: &str,
            _doc_ids: &[String],
        ) -> Result<Option<Box<dyn crate::doc_stream::DocStream>>> {
            Ok(None)
        }

        async fn stream_by_doc_short_ids(
            &self,
            _collection_name: &str,
            _doc_short_ids: &[u64],
            _show_deleted: bool,
        ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
            unreachable!()
        }

        async fn stream_all_with_deleted(
            &self,
            _collection_name: &str,
            _show_deleted: bool,
        ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
            unreachable!()
        }

        async fn get_by_ids(
            &self,
            _collection_name: &str,
            _doc_ids: &[String],
        ) -> Result<FetchByIdsResult> {
            Ok(FetchByIdsResult::all_found(Vec::new()))
        }

        async fn get_by_field_value(
            &self,
            _collection_name: &str,
            _field_name: &str,
            _value: &str,
        ) -> Result<Vec<document::Document>> {
            unreachable!()
        }

        async fn open_view_cache_stream(
            &self,
            _collection_id: u32,
        ) -> Result<Option<Box<dyn ViewCacheStream>>> {
            self.opened.fetch_add(1, Ordering::SeqCst);
            Ok(Some(Box::new(TestStream {
                items: self.items.clone().into(),
                page_calls: Arc::clone(&self.page_calls),
                close_calls: Arc::clone(&self.close_calls),
            })))
        }
    }

    fn mapping() -> DocumentMapping {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.add_render_key(0, "_docID");
        mapping.add_render_key(1, "name");
        mapping
    }

    fn row(position: u64, name: &str) -> ViewCacheItem {
        ViewCacheItem {
            position,
            bytes: serde_json::to_vec(&json!({
                "_docID": format!("doc-{position}"),
                "name": name,
            }))
            .unwrap()
            .into(),
        }
    }

    #[test]
    fn cache_rows_stream_in_bounded_pages() {
        workers::block_on(async {
            let opened = Arc::new(AtomicUsize::new(0));
            let page_calls = Arc::new(AtomicUsize::new(0));
            let close_calls = Arc::new(AtomicUsize::new(0));
            let items = (0..130).map(|position| row(position, "row")).collect();
            let fetcher = Arc::new(TestFetcher {
                items,
                opened: Arc::clone(&opened),
                page_calls: Arc::clone(&page_calls),
                close_calls: Arc::clone(&close_calls),
            });
            let mut node = CachedViewFetcher::new(7, "PeopleView", mapping()).with_fetcher(fetcher);

            node.init().await.unwrap();
            assert_eq!(opened.load(Ordering::SeqCst), 1);
            assert_eq!(page_calls.load(Ordering::SeqCst), 0);

            let mut yielded = 0;
            while node.next().await.unwrap() {
                yielded += 1;
            }
            assert_eq!(yielded, 130);
            assert_eq!(page_calls.load(Ordering::SeqCst), 3);

            node.close().await.unwrap();
            assert_eq!(close_calls.load(Ordering::SeqCst), 1);
        })
        .unwrap();
    }

    #[test]
    fn a_corrupt_cache_row_names_the_view_and_position() {
        workers::block_on(async {
            let opened = Arc::new(AtomicUsize::new(0));
            let page_calls = Arc::new(AtomicUsize::new(0));
            let close_calls = Arc::new(AtomicUsize::new(0));
            let fetcher = Arc::new(TestFetcher {
                items: vec![
                    row(0, "ok"),
                    ViewCacheItem {
                        position: 7,
                        bytes: Bytes::from_static(b"not-json"),
                    },
                ],
                opened,
                page_calls,
                close_calls,
            });
            let mut node = CachedViewFetcher::new(7, "PeopleView", mapping()).with_fetcher(fetcher);

            node.init().await.unwrap();
            assert!(node.next().await.unwrap());
            let error = node.next().await.unwrap_err();
            assert!(matches!(
                error,
                QueryError::CorruptViewCacheRow {
                    ref view,
                    position: 7,
                    ..
                } if view == "PeopleView"
            ));
            assert!(error.to_string().contains("PeopleView"), "{error}");
            assert!(error.to_string().contains("row 7"), "{error}");
        })
        .unwrap();
    }
}
