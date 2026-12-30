//! Every stream a scan opens is told which fields its plan reads, so a source
//! that decodes stored documents can leave the rest (an embedding a query never
//! selects) undecoded (`defra.query.unselected_fields`).
//!
//! The streams here count how many opened with exactly the plan's field names.
//! A scan that opens one without them, on any of its paths, leaves the count
//! short of the streams opened.

use async_trait::async_trait;
use query::doc_stream::DocStream;
use query::document::DocumentMapping;
use query::error::Result;
use query::fetcher::{
    DocFetcher, FetchByIdsResult, FieldProjection, IndexScanResult, VectorCandidates,
};
use query::plan::{IndexScanNode, ScanNode};
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use query::planner::vector_routing::VectorRoute;
use query::planner::PlanNode;
use schema::{CollectionVersion, FieldDescription, FieldKind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const READ: [&str; 2] = ["_docID", "title"];

fn is_exactly_what_the_plan_reads(projection: &FieldProjection) -> bool {
    projection.len() == READ.len() && READ.iter().all(|name| projection.contains(*name))
}

struct RecordingStream {
    documents: std::vec::IntoIter<(document::Document, bool)>,
    projected: Arc<AtomicUsize>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocStream for RecordingStream {
    fn set_projection(&mut self, projection: FieldProjection) {
        if is_exactly_what_the_plan_reads(&projection) {
            self.projected.fetch_add(1, Ordering::Relaxed);
        }
    }

    async fn next(&mut self) -> Result<Option<(document::Document, bool)>> {
        Ok(self.documents.next())
    }
}

#[derive(Default)]
struct ProjectionFetcher {
    opened: AtomicUsize,
    projected: Arc<AtomicUsize>,
    /// How many documents the vector index names, of the eight in the collection.
    indexed: u64,
    /// Whether an index scan streams its candidates, rather than naming their
    /// ids for a stream over them.
    streams_index_scans: bool,
}

impl ProjectionFetcher {
    fn stream(&self, short_ids: impl IntoIterator<Item = u64>) -> Box<dyn DocStream> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        let documents: Vec<_> = short_ids
            .into_iter()
            .map(|id| {
                let mut doc = document::Document::new(collection());
                doc.set("_docID", document::NormalValue::String(format!("bae-{id}")))
                    .unwrap();
                doc.set("title", document::NormalValue::String(format!("doc-{id}")))
                    .unwrap();
                (doc, false)
            })
            .collect();
        Box::new(RecordingStream {
            documents: documents.into_iter(),
            projected: self.projected.clone(),
        })
    }

    /// Opened streams that were told the plan's fields, and all that opened.
    fn counts(&self) -> (usize, usize) {
        (
            self.projected.load(Ordering::Relaxed),
            self.opened.load(Ordering::Relaxed),
        )
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for ProjectionFetcher {
    async fn get_all(&self, _collection: &str) -> Result<Vec<document::Document>> {
        unreachable!("this test always streams")
    }

    async fn get_by_ids(&self, _collection: &str, _doc_ids: &[String]) -> Result<FetchByIdsResult> {
        unreachable!("this test never fetches by document id")
    }

    async fn get_by_field_value(
        &self,
        _collection: &str,
        _field_name: &str,
        _value: &str,
    ) -> Result<Vec<document::Document>> {
        unreachable!("this test never fetches by field value")
    }

    async fn stream_all_with_deleted(
        &self,
        _collection: &str,
        _show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        Ok(self.stream(1..=8))
    }

    async fn stream_by_doc_ids(
        &self,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> Result<Option<Box<dyn DocStream>>> {
        Ok(None)
    }

    async fn stream_by_doc_short_ids(
        &self,
        _collection: &str,
        doc_short_ids: &[u64],
        _show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        Ok(self.stream(doc_short_ids.iter().copied()))
    }

    async fn stream_index_scan(
        &self,
        _collection: &str,
        _params: &IndexScanParams,
        _show_deleted: bool,
    ) -> Result<Option<Box<dyn DocStream>>> {
        Ok(self.streams_index_scans.then(|| self.stream(1..=8)))
    }

    /// The eager path an index scan takes when it cannot stream: the ids, then
    /// a stream over them.
    async fn get_by_index_scan(
        &self,
        _collection: &str,
        _params: &IndexScanParams,
    ) -> Result<IndexScanResult> {
        IndexScanResult::new((1..=3).map(|id| format!("bae-{id}")).collect())
            .with_doc_short_ids(vec![1, 2, 3])
    }

    fn supports_vector_search(&self) -> bool {
        true
    }

    async fn vector_search(
        &self,
        _collection: &str,
        _index_id: u32,
        _query_vector: &[f64],
        k: usize,
        _effort: Option<usize>,
    ) -> Result<VectorCandidates> {
        Ok(VectorCandidates {
            short_ids: (1..=self.indexed.min(k as u64)).collect(),
            index_reads: k as u64,
        })
    }
}

/// A collection with a vector the plan never reads: `embedding` is stored but
/// has no place in the mapping.
fn collection() -> CollectionVersion {
    CollectionVersion::new(
        "docs",
        "v1",
        "col-docs",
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
                "embedding",
                FieldKind::float32_array(),
                schema::CType::LwwRegister,
            ),
        ],
    )
}

fn mapping() -> DocumentMapping {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "title");
    mapping
}

fn index_params() -> IndexScanParams {
    IndexScanParams {
        index_name: "by_title".to_string(),
        scan_type: IndexScanType::ExactMatch {
            values: vec![document::NormalValue::String("doc-1".into())],
        },
        limit: None,
        offset: 0,
        value_filter: None,
        cursor_seek: None,
    }
}

async fn drain(node: &mut dyn PlanNode) {
    node.init().await.unwrap();
    node.start().await.unwrap();
    while node.next().await.unwrap() {}
    node.close().await.unwrap();
}

#[test]
fn a_full_scan_reads_only_the_plans_fields() {
    workers::block_on(async {
        let fetcher = Arc::new(ProjectionFetcher::default());
        let mut node = ScanNode::new(collection(), mapping()).with_fetcher(fetcher.clone());
        drain(&mut node).await;
        assert_eq!(fetcher.counts(), (1, 1));
    })
    .unwrap()
}

#[test]
fn a_scan_of_named_documents_reads_only_the_plans_fields() {
    workers::block_on(async {
        let fetcher = Arc::new(ProjectionFetcher::default());
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_doc_short_ids(vec![2, 5]);
        drain(&mut node).await;
        assert_eq!(fetcher.counts(), (1, 1));
    })
    .unwrap()
}

/// The routed batch, each wider one and the full read an exhausted index falls
/// back to are streams of their own, and none reads more than the plan does.
#[test]
fn a_vector_routed_scan_reads_only_the_plans_fields_on_every_stream() {
    workers::block_on(async {
        let fetcher = Arc::new(ProjectionFetcher {
            indexed: 8,
            ..ProjectionFetcher::default()
        });
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                // Wider than the index holds, so the scan widens, then falls
                // back to reading the collection.
                k: 20,
            });
        drain(&mut node).await;
        let (projected, opened) = fetcher.counts();
        assert!(opened >= 2, "the page needs more than one stream: {opened}");
        assert_eq!(projected, opened);
    })
    .unwrap()
}

#[test]
fn a_streamed_index_scan_reads_only_the_plans_fields() {
    workers::block_on(async {
        let fetcher = Arc::new(ProjectionFetcher {
            streams_index_scans: true,
            ..ProjectionFetcher::default()
        });
        let mut node = IndexScanNode::new(collection(), mapping(), index_params())
            .with_fetcher(fetcher.clone());
        drain(&mut node).await;
        assert_eq!(fetcher.counts(), (1, 1));
    })
    .unwrap()
}

/// An index scan that cannot stream names its documents, and the stream over
/// them reads only the plan's fields as well.
#[test]
fn an_index_scan_of_named_documents_reads_only_the_plans_fields() {
    workers::block_on(async {
        let fetcher = Arc::new(ProjectionFetcher::default());
        let mut node = IndexScanNode::new(collection(), mapping(), index_params())
            .with_fetcher(fetcher.clone());
        drain(&mut node).await;
        assert_eq!(fetcher.counts(), (1, 1));
    })
    .unwrap()
}
