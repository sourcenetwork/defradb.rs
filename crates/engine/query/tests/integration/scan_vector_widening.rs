//! Widening a vector-narrowed scan must not drop the stream it replaces.
//!
//! A `DocStream` flushes deferred per-document work on close: for the
//! auto-commit fetcher that flush releases the read transaction and persists
//! lens write-backs. Each doubling pass opens a new stream, so an unclosed one
//! leaks a transaction and silently discards those writes.

use async_trait::async_trait;
use query::doc_stream::DocStream;
use query::document::DocumentMapping;
use query::error::Result;
use query::fetcher::DocFetcher;
use query::plan::ScanNode;
use query::planner::vector_routing::VectorRoute;
use query::planner::PlanNode;
use schema::{CollectionVersion, FieldDescription, FieldKind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const CORPUS: u64 = 64;

/// Records that it was closed, the way the real streams flush on close.
struct ClosingStream {
    documents: std::vec::IntoIter<(document::Document, bool)>,
    closes: Arc<AtomicUsize>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocStream for ClosingStream {
    async fn next(&mut self) -> Result<Option<(document::Document, bool)>> {
        Ok(self.documents.next())
    }

    async fn close(&mut self) -> Result<()> {
        self.closes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

struct WideningFetcher {
    opened: AtomicUsize,
    closed: Arc<AtomicUsize>,
    /// How many of the corpus\'s documents the index actually holds.
    indexed: u64,
    corpus: u64,
    max_requested: AtomicUsize,
    searches: AtomicUsize,
    /// How many times the scan gave up on the index and read the collection.
    fallbacks: AtomicUsize,
}

impl Default for WideningFetcher {
    fn default() -> Self {
        Self {
            opened: AtomicUsize::new(0),
            closed: Arc::new(AtomicUsize::new(0)),
            indexed: CORPUS,
            corpus: CORPUS,
            max_requested: AtomicUsize::new(0),
            searches: AtomicUsize::new(0),
            fallbacks: AtomicUsize::new(0),
        }
    }
}

impl WideningFetcher {
    fn document(short_id: u64) -> document::Document {
        let mut doc = document::Document::new(definition(&["_docID", "title"]));
        doc.set(
            "_docID",
            document::NormalValue::String(format!("bae-{short_id}")),
        )
        .unwrap();
        doc.set(
            "title",
            document::NormalValue::String(format!("doc-{short_id}")),
        )
        .unwrap();
        doc
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for WideningFetcher {
    async fn get_all(&self, _collection: &str) -> Result<Vec<document::Document>> {
        unreachable!("this test always streams")
    }

    async fn get_by_ids(
        &self,
        _collection: &str,
        _doc_ids: &[String],
    ) -> Result<query::fetcher::FetchByIdsResult> {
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

    /// A routed scan falls back to this once the index is exhausted and the
    /// page is still short, so it counts toward the open/close balance too.
    async fn stream_all_with_deleted(
        &self,
        _collection: &str,
        _show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.fallbacks.fetch_add(1, Ordering::Relaxed);
        self.opened.fetch_add(1, Ordering::Relaxed);
        let documents: Vec<(document::Document, bool)> = (1..=self.corpus)
            .map(|id| (Self::document(id), false))
            .collect();
        Ok(Box::new(ClosingStream {
            documents: documents.into_iter(),
            closes: self.closed.clone(),
        }))
    }

    async fn stream_by_doc_short_ids(
        &self,
        _collection: &str,
        doc_short_ids: &[u64],
        _show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        let documents: Vec<(document::Document, bool)> = doc_short_ids
            .iter()
            .map(|id| (Self::document(*id), false))
            .collect();
        Ok(Box::new(ClosingStream {
            documents: documents.into_iter(),
            closes: self.closed.clone(),
        }))
    }

    fn supports_vector_search(&self) -> bool {
        true
    }

    /// Nearest-first ids, capped at the corpus so the scan sees exhaustion,
    /// reading one index entry per id asked for.
    async fn vector_search(
        &self,
        _collection: &str,
        _index_id: u32,
        _query_vector: &[f64],
        k: usize,
        _effort: Option<usize>,
        include_pending: bool,
    ) -> Result<query::fetcher::VectorCandidates> {
        self.max_requested.fetch_max(k, Ordering::Relaxed);
        self.searches.fetch_add(1, Ordering::Relaxed);
        Ok(query::fetcher::VectorCandidates {
            short_ids: (1..=self.indexed.min(k as u64)).collect(),
            index_reads: k as u64,
            left_out_pending: !include_pending,
        })
    }
}

fn collection() -> CollectionVersion {
    let mut version = CollectionVersion::new(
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
        ],
    );
    version.indexes = vec![schema::IndexDescription::new("by_embedding")];
    version
}

fn mapping() -> DocumentMapping {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "title");
    mapping
}

async fn drain(node: &mut ScanNode) -> usize {
    node.init().await.unwrap();
    node.start().await.unwrap();
    let mut rows = 0;
    while node.next().await.unwrap() {
        rows += 1;
    }
    node.close().await.unwrap();
    rows
}

/// A page that fills on the first batch opens one stream, so nothing is
/// replaced and the count is trivially balanced.
#[test]
fn a_single_batch_closes_its_stream() {
    workers::block_on(async {
        let fetcher = Arc::new(WideningFetcher::default());
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                k: 4,
                include_pending: true,
            });

        assert_eq!(drain(&mut node).await, 4);
        assert_eq!(fetcher.opened.load(Ordering::Relaxed), 1);
        assert_eq!(fetcher.closed.load(Ordering::Relaxed), 1);
        assert_eq!(node.explain_execute_inner()["indexFetches"], 4);
    })
    .unwrap()
}

#[test]
fn widening_has_a_fixed_budget_and_falls_back_without_losing_matches() {
    workers::block_on(async {
        let fetcher = Arc::new(WideningFetcher {
            indexed: 8192,
            corpus: 8192,
            ..WideningFetcher::default()
        });
        let filter = query::mapper::Filter::from_conditions(
            [("title".to_string(), serde_json::json!({"_eq": "doc-8192"}))]
                .into_iter()
                .collect(),
        );
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_filter(filter)
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                k: 4,
                include_pending: true,
            });
        for _ in 0..2 {
            assert_eq!(drain(&mut node).await, 1);
            assert_eq!(fetcher.max_requested.load(Ordering::Relaxed), 4096);
            // Eleven passes, k = 4, 8, ..., 4096, each read k entries.
            assert_eq!(node.explain_execute_inner()["indexFetches"], 8188);
        }
        assert_eq!(
            fetcher.opened.load(Ordering::Relaxed),
            fetcher.closed.load(Ordering::Relaxed)
        );
    })
    .unwrap()
}

#[test]
fn oversized_initial_page_skips_the_index() {
    workers::block_on(async {
        let fetcher = Arc::new(WideningFetcher::default());
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                k: 4097,
                include_pending: true,
            });
        assert_eq!(drain(&mut node).await, CORPUS as usize);
        assert_eq!(fetcher.searches.load(Ordering::Relaxed), 0);
        assert_eq!(fetcher.opened.load(Ordering::Relaxed), 1);
    })
    .unwrap()
}

/// Every stream a widening pass replaces must be closed, not dropped.
#[test]
fn every_replaced_stream_is_closed() {
    workers::block_on(async {
        let fetcher = Arc::new(WideningFetcher::default());
        // A filter nothing matches forces widening all the way to exhaustion.
        let filter = query::mapper::Filter::from_conditions(
            [(
                "title".to_string(),
                serde_json::json!({"_eq": "no such document"}),
            )]
            .into_iter()
            .collect(),
        );
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_filter(filter)
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                k: 4,
                include_pending: true,
            });

        assert_eq!(drain(&mut node).await, 0, "the filter matches nothing");

        let opened = fetcher.opened.load(Ordering::Relaxed);
        assert!(
            opened > 1,
            "an unsatisfiable filter must widen more than once, opened {opened}"
        );
        assert_eq!(
            fetcher.closed.load(Ordering::Relaxed),
            opened,
            "every stream opened must also be closed"
        );
    })
    .unwrap()
}

/// An index that cannot fill the page hands the rest of the scan to a full
/// read, rather than reporting a short page as the whole answer.
#[test]
fn an_exhausted_index_falls_back_to_the_collection() {
    workers::block_on(async {
        // The index holds a fraction of the collection, as it does when vectors are
        // null or the index was created over existing documents.
        let fetcher = Arc::new(WideningFetcher {
            indexed: 8,
            ..WideningFetcher::default()
        });
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                k: (CORPUS as usize) + 8,
                include_pending: true,
            });

        let rows = drain(&mut node).await;

        assert_eq!(
            rows, CORPUS as usize,
            "the fallback must supply every document the index could not"
        );
        assert_eq!(
            fetcher.closed.load(Ordering::Relaxed),
            fetcher.opened.load(Ordering::Relaxed),
            "every stream opened, fallback included, must be closed"
        );
    })
    .unwrap()
}

/// A protected routed scan reads index entries for candidates the reader may not
/// read, so what it read before giving up on the index tells how many such
/// documents the index holds. Once it has fallen back it reports no index reads,
/// in its explain and in the counters a join reads from it, while an unprotected
/// scan, whose reader sees every document, keeps reporting them.
#[test]
fn a_protected_fallback_scan_reports_no_index_reads() {
    workers::block_on(async {
        let run = |protected: bool| async move {
            let fetcher = Arc::new(WideningFetcher {
                indexed: 2,
                ..WideningFetcher::default()
            });
            let mut node = ScanNode::new(collection(), mapping())
                .with_fetcher(fetcher.clone())
                .with_vector_route(VectorRoute {
                    index_id: 0,
                    query_vector: vec![1.0],
                    k: (CORPUS as usize) + 8,
                    include_pending: true,
                });
            if protected {
                node = node.with_vector_page(query::planner::vector_routing::AcceptedRows::new());
            }
            let rows = drain(&mut node).await;
            assert_eq!(rows, CORPUS as usize);
            assert_eq!(fetcher.fallbacks.load(Ordering::Relaxed), 1);
            (
                node.exec_info().indexes_fetched,
                node.explain_execute_inner()["indexFetches"].clone(),
            )
        };

        let (reads, explained) = run(true).await;
        assert_eq!(reads, 0, "a protected fallback reports no index reads");
        assert_eq!(explained, 0, "and its explain says the same");

        let (reads, _) = run(false).await;
        assert!(reads > 0, "an unprotected scan reports the reads it made");
    })
    .unwrap()
}

fn definition(fields: &[&str]) -> schema::CollectionVersion {
    fields
        .iter()
        .enumerate()
        .fold(
            schema::CollectionBuilder::new("Test", "bafytest"),
            |builder, (i, name)| {
                builder.field(schema::FieldDescription::new(
                    i.to_string(),
                    *name,
                    schema::FieldKind::Scalar(schema::ScalarKind::None),
                    schema::CType::LwwRegister,
                ))
            },
        )
        .build()
}

/// A read check that answers only once the test lets it: every routed
/// candidate's check is still pending while the filter pulls, the worst case
/// for a page counted in accepted rows. A remote ACP behaves the same way:
/// nothing it is asked resolves within the synchronous pull that empties the
/// index stream.
struct LaggingReadCheck {
    /// Which documents this check lets through.
    visible: &'static [&'static str],
    /// Set by the test once the scan has finished its first pull.
    release: Arc<regolith::sync::Event>,
    /// Set by the first check to arrive, so the test knows the scan's first
    /// pull has queued work and can release it without guessing at a delay.
    entered: Arc<regolith::sync::Event>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl query::access_hooks::ReadValidator for LaggingReadCheck {
    fn governs(&self, _collection: &CollectionVersion) -> bool {
        true
    }

    async fn may_read(&self, request: &query::access_hooks::ReadRequest<'_>) -> Result<bool> {
        // The check suspends until the test says the pull is over. This is the
        // wait a remote ACP does, without its network.
        self.entered.set();
        self.release.wait().await;
        Ok(self.visible.contains(&request.doc_id))
    }
}

/// A check that is pending on its first poll and ready on the next, for every
/// row, waking the task so it is polled again. Rows never resolve within the
/// pull that queued them.
struct FirstPollLagCheck;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl query::access_hooks::ReadValidator for FirstPollLagCheck {
    fn governs(&self, _collection: &CollectionVersion) -> bool {
        true
    }

    async fn may_read(&self, _request: &query::access_hooks::ReadRequest<'_>) -> Result<bool> {
        let mut first = true;
        std::future::poll_fn(move |cx| {
            if first {
                first = false;
                // The task must be polled again: it holds the decision.
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            } else {
                std::task::Poll::Ready(Ok(true))
            }
        })
        .await
    }
}

/// A page counted in accepted rows stays correct when every read check is
/// still in flight as the scan reaches the end of its index stream: no
/// document is emitted twice, no readable row is lost, and the order is the
/// similarity order.
///
/// The two nearest candidates are hidden, so the page needs a wider search.
/// The check answers only after the test lets it, which is what a remote ACP
/// or an async read validator does: nothing it is asked resolves within the
/// pull that queued it.
#[test]
fn a_lagging_read_check_neither_duplicates_nor_drops_a_page_row() {
    let (ids, fetcher) = workers::block_on_timeout(
        async {
            let release = Arc::new(regolith::sync::Event::new());
            let entered = Arc::new(regolith::sync::Event::new());
            let fetcher = Arc::new(WideningFetcher {
                indexed: 16,
                ..WideningFetcher::default()
            });
            let validator: Arc<dyn query::access_hooks::ReadValidator> =
                Arc::new(LaggingReadCheck {
                    // The nearest two are hidden; the next two fill the page.
                    visible: &["bae-3", "bae-4"],
                    entered: entered.clone(),
                    release: release.clone(),
                });
            let accepted = query::planner::vector_routing::AcceptedRows::new();
            let check =
                query::access_hooks::AppReadCheck::bind(Some(&validator), None, &collection())
                    .expect("the validator governs the collection");
            let source: Box<dyn PlanNode> = Box::new(
                ScanNode::new(collection(), mapping())
                    .with_fetcher(fetcher.clone())
                    .with_vector_route(VectorRoute {
                        index_id: 0,
                        query_vector: vec![1.0],
                        k: 2,
                        include_pending: true,
                    })
                    .with_vector_page(accepted.clone()),
            );
            let mut node = query::plan::PermissionFilterNode::app_only(source, check)
                .with_accepted_rows(Some(accepted));

            node.init().await.unwrap();

            // The first page is driven while every check is pending. The test
            // lets them loose from another task, so the first row is produced
            // only once a decision lands.
            let first = futures::join!(
                async {
                    let has_row = node.next().await.unwrap();
                    (has_row, node.value().doc_id().map(str::to_owned))
                },
                async {
                    // Every check parks in `may_read`; once the first has, the
                    // pull that queued it is over and the test lets them go.
                    entered.wait().await;
                    release.set();
                }
            )
            .0;

            let mut ids: Vec<String> = Vec::new();
            if let (true, Some(id)) = first {
                ids.push(id);
            }
            while node.next().await.unwrap() {
                ids.push(node.value().doc_id().unwrap().to_string());
            }
            node.close().await.unwrap();
            (ids, fetcher)
        },
        Duration::from_secs(30),
    )
    .expect("a lagging check must not hang the scan");

    assert_eq!(
        fetcher.fallbacks.load(Ordering::Relaxed),
        0,
        "the index holds the page, so the fallback must never open"
    );
    let unique: rapidhash::RapidHashSet<&String> = ids.iter().collect();
    assert_eq!(
        unique.len(),
        ids.len(),
        "a routed page must not emit a document twice: {ids:?}"
    );
    assert_eq!(
        ids,
        ["bae-3", "bae-4"],
        "the readable page must be complete and in similarity order"
    );
}

/// A page of readable rows must not cost a wider search, or a full collection
/// read, when every check lags: the filter fills its page from the first batch
/// and stops pulling there. Without the settled-count rule the filter keeps
/// pulling to fill its 16-check window, the scan sees a short page and widens.
#[test]
fn a_lagging_check_does_not_widen_past_the_page() {
    let (rows, fetcher) = workers::block_on_timeout(
        async {
            let fetcher = Arc::new(WideningFetcher {
                indexed: 16,
                ..WideningFetcher::default()
            });
            let validator: Arc<dyn query::access_hooks::ReadValidator> =
                Arc::new(FirstPollLagCheck);
            let accepted = query::planner::vector_routing::AcceptedRows::new();
            let check =
                query::access_hooks::AppReadCheck::bind(Some(&validator), None, &collection())
                    .expect("the validator governs the collection");
            let source: Box<dyn PlanNode> = Box::new(
                ScanNode::new(collection(), mapping())
                    .with_fetcher(fetcher.clone())
                    .with_vector_route(VectorRoute {
                        index_id: 0,
                        query_vector: vec![1.0],
                        k: 2,
                        include_pending: true,
                    })
                    .with_vector_page(accepted.clone()),
            );
            let mut node = query::plan::PermissionFilterNode::app_only(source, check)
                .with_accepted_rows(Some(accepted));

            node.init().await.unwrap();
            let mut rows = 0;
            while node.next().await.unwrap() {
                rows += 1;
            }
            node.close().await.unwrap();
            (rows, fetcher)
        },
        Duration::from_secs(30),
    )
    .expect("a lagging check must not hang the scan");

    assert_eq!(
        fetcher.max_requested.load(Ordering::Relaxed),
        2,
        "a full page of accepted rows must not widen the first batch"
    );
    assert_eq!(
        fetcher.fallbacks.load(Ordering::Relaxed),
        0,
        "a full page of accepted rows must not read the collection"
    );
    assert_eq!(rows, 2);
    assert_eq!(
        fetcher.searches.load(Ordering::Relaxed),
        1,
        "a full page of accepted rows must cost exactly the first search"
    );
}

/// Once the readable rows fill the page, the rest of the widened batch is not
/// read: those candidates are farther than the page's rows, so reading them
/// only hands the consumer rows it must discard, and under an explain it leaves
/// a trace of documents beyond the page.
///
/// The nearest four candidates are hidden, so the page needs the batch of
/// eight; its first two readable rows (5, 6) fill the page, and 7 and 8 are the
/// tail.
#[test]
fn a_full_page_stops_the_widened_batch_before_its_tail() {
    let (ids, fetcher) = workers::block_on_timeout(
        async {
            let release = Arc::new(regolith::sync::Event::new());
            release.set();
            let fetcher = Arc::new(WideningFetcher {
                indexed: 16,
                ..WideningFetcher::default()
            });
            let validator: Arc<dyn query::access_hooks::ReadValidator> =
                Arc::new(LaggingReadCheck {
                    visible: &["bae-5", "bae-6", "bae-7", "bae-8"],
                    entered: Arc::new(regolith::sync::Event::new()),
                    release,
                });
            let accepted = query::planner::vector_routing::AcceptedRows::new();
            let check =
                query::access_hooks::AppReadCheck::bind(Some(&validator), None, &collection())
                    .expect("the validator governs the collection");
            let source: Box<dyn PlanNode> = Box::new(
                ScanNode::new(collection(), mapping())
                    .with_fetcher(fetcher.clone())
                    .with_vector_route(VectorRoute {
                        index_id: 0,
                        query_vector: vec![1.0],
                        k: 2,
                        include_pending: true,
                    })
                    .with_vector_page(accepted.clone()),
            );
            let mut node = query::plan::PermissionFilterNode::app_only(source, check)
                .with_accepted_rows(Some(accepted));

            node.init().await.unwrap();
            let mut ids: Vec<String> = Vec::new();
            while node.next().await.unwrap() {
                ids.push(node.value().doc_id().unwrap().to_string());
            }
            node.close().await.unwrap();
            (ids, fetcher)
        },
        Duration::from_secs(30),
    )
    .expect("the scan must finish");

    assert_eq!(
        ids,
        ["bae-5", "bae-6"],
        "the page is the two nearest readable rows; the batch's tail is not read"
    );
    assert_eq!(
        fetcher.fallbacks.load(Ordering::Relaxed),
        0,
        "the index holds the page, so the fallback never opens"
    );
}

/// How many checks were in flight at once, for the fallback test.
struct InFlight {
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl InFlight {
    fn new() -> Self {
        Self {
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        }
    }

    fn enter(&self) {
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(active, Ordering::SeqCst);
    }

    fn leave(&self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A check that answers at once for the index's rows and holds back every
/// collection row, recording how many it holds at once.
struct HoldingCheck {
    release: Arc<regolith::sync::Event>,
    /// Set once a second collection row is parked beside an earlier one.
    parked: Arc<regolith::sync::Event>,
    in_flight: Arc<InFlight>,
    routed_rows: usize,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl query::access_hooks::ReadValidator for HoldingCheck {
    fn governs(&self, _collection: &CollectionVersion) -> bool {
        true
    }

    async fn may_read(&self, request: &query::access_hooks::ReadRequest<'_>) -> Result<bool> {
        // The routed rows are decided at once, so the index phase fills its page
        // and the scan reaches the collection. The collection's rows then park,
        // which is where a page target left set would show.
        let routed = (1..=self.routed_rows).any(|rank| request.doc_id == format!("bae-{rank}"));
        if routed {
            return Ok(true);
        }
        self.in_flight.enter();
        if self.in_flight.active.load(Ordering::SeqCst) > 1 {
            self.parked.set();
        }
        self.release.wait().await;
        self.in_flight.leave();
        Ok(true)
    }
}

/// The full collection read a fallback opens is as parallel as a routed page:
/// once the scan stops filling a page from the index, the filter must pull more
/// than one row at a time again. A page target left set pins it to one check in
/// flight for the whole fallback, because the page is all but one row full when
/// the fallback opens.
#[test]
fn a_fallback_scan_keeps_checks_in_flight() {
    let (in_flight, fetcher) = workers::block_on_timeout(
        async {
            let release = Arc::new(regolith::sync::Event::new());
            let parked = Arc::new(regolith::sync::Event::new());
            let in_flight = Arc::new(InFlight::new());
            // The index holds four of the five rows the page wants.
            let fetcher = Arc::new(WideningFetcher {
                indexed: 4,
                ..WideningFetcher::default()
            });
            let validator: Arc<dyn query::access_hooks::ReadValidator> = Arc::new(HoldingCheck {
                release: release.clone(),
                parked: parked.clone(),
                in_flight: in_flight.clone(),
                routed_rows: 4,
            });
            let accepted = query::planner::vector_routing::AcceptedRows::new();
            let check =
                query::access_hooks::AppReadCheck::bind(Some(&validator), None, &collection())
                    .expect("the validator governs the collection");
            let source: Box<dyn PlanNode> = Box::new(
                ScanNode::new(collection(), mapping())
                    .with_fetcher(fetcher.clone())
                    .with_vector_route(VectorRoute {
                        index_id: 0,
                        query_vector: vec![1.0],
                        k: 5,
                        include_pending: true,
                    })
                    .with_vector_page(accepted.clone()),
            );
            let mut node = query::plan::PermissionFilterNode::app_only(source, check)
                .with_accepted_rows(Some(accepted));

            node.init().await.unwrap();

            // The collection rows park. The test lets them go once the check has
            // seen a second one parked beside the first, which is the pipelining
            // under test; a filter pinned to one check in flight never gets
            // there, and the deadline reports the hang.
            let (rows, ()) = futures::join!(
                async {
                    let mut rows = 0;
                    while node.next().await.unwrap() {
                        rows += 1;
                    }
                    node.close().await.unwrap();
                    rows
                },
                async {
                    parked.wait().await;
                    release.set();
                }
            );
            (
                in_flight.peak.load(Ordering::SeqCst),
                (rows, fetcher.fallbacks.load(Ordering::Relaxed)),
            )
        },
        Duration::from_secs(30),
    )
    .expect("a fallback must keep a second check in flight, or the scan hangs");

    let (rows, fallbacks) = fetcher;
    assert_eq!(
        fallbacks, 1,
        "a four-row index cannot fill a five-row page, so the fallback opens"
    );
    assert_eq!(
        rows, CORPUS as usize,
        "every collection row reaches the filter exactly once: four from the index and the rest through the fallback"
    );
    assert!(
        in_flight > 1,
        "the fallback must keep more than one check in flight, saw {in_flight}"
    );
}

/// A join draining its parent for parent IDs does not pass through the read
/// check above it, so a routed scan must not widen waiting for accepted rows:
/// it reads the collection directly, once.
#[test]
fn a_parent_drain_reads_the_collection_without_touching_the_index() {
    workers::block_on(async {
        let fetcher = Arc::new(WideningFetcher::default());
        let page = query::planner::vector_routing::AcceptedRows::new();
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                k: 4,
                include_pending: true,
            })
            .with_vector_page(page);
        node.set_parent_drain(true);

        assert_eq!(drain(&mut node).await, CORPUS as usize);
        assert_eq!(
            fetcher.searches.load(Ordering::Relaxed),
            0,
            "a parent drain must not search the vector index"
        );
        assert_eq!(fetcher.max_requested.load(Ordering::Relaxed), 0);
        assert_eq!(fetcher.opened.load(Ordering::Relaxed), 1);
    })
    .unwrap();
}

/// Joins drain stacked parents: an inner join's drain ends while the outer
/// join's is still running. The scan stays in drain mode until every drain has
/// ended, so the inner one clearing its marker does not send the scan to the
/// index while the outer read check is bypassed.
#[test]
fn a_nested_parent_drain_keeps_the_scan_off_the_index_until_the_outer_drain_ends() {
    workers::block_on(async {
        let fetcher = Arc::new(WideningFetcher::default());
        let page = query::planner::vector_routing::AcceptedRows::new();
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher.clone())
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                k: 4,
                include_pending: true,
            })
            .with_vector_page(page);
        // The outer drain starts, then the inner one runs and ends.
        node.set_parent_drain(true);
        node.set_parent_drain(true);
        node.set_parent_drain(false);

        assert_eq!(drain(&mut node).await, CORPUS as usize);
        assert_eq!(
            fetcher.searches.load(Ordering::Relaxed),
            0,
            "the outer drain is still running, so the index must not be searched"
        );
        assert_eq!(fetcher.opened.load(Ordering::Relaxed), 1);
    })
    .unwrap();
}

/// A scan initialised without the filter above it (a join drain skips the index
/// stream that would set a fresh target) must not leave an earlier run's page
/// target behind: that target would pin the filter to one check in flight.
#[test]
fn initialising_a_scan_clears_the_page_target_of_an_earlier_run() {
    workers::block_on(async {
        let fetcher = Arc::new(WideningFetcher::default());
        let page = query::planner::vector_routing::AcceptedRows::new();
        page.set_target(4);
        let mut node = ScanNode::new(collection(), mapping())
            .with_fetcher(fetcher)
            .with_vector_route(VectorRoute {
                index_id: 0,
                query_vector: vec![1.0],
                k: 4,
                include_pending: true,
            })
            .with_vector_page(page.clone());
        node.set_parent_drain(true);

        node.init().await.unwrap();

        assert_eq!(page.target(), None, "init resets the shared page target");
        node.close().await.unwrap();
    })
    .unwrap();
}
