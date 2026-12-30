//! The compiled engine's own failures. A query it fails on is answered by the
//! usual path: once, within the request's one time limit, with nothing the
//! failed run collected, and counted.
//!
//! The failure is a damaged row on the raw stream only the compiled engine
//! reads; the usual path's reads stay correct.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::doc_stream::DocStream;
use query::error::{QueryError, Result as QueryResult, TransactionError};
use query::executor::AtomicOperation;
use query::fetcher::{
    CollectionProvider, DocFetcher, FetchByIdsResult, RawDocEntry, RawDocStream, RAW_PAGE_MAX_DOCS,
};
use query::mutator::DocMutator;
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use regolith::sync::SegQueue;
use serde_json::Value as JsonValue;
use storage::RegolithStore;

/// More rows than one raw page holds, so there is a second page to damage.
const ROWS: usize = RAW_PAGE_MAX_DOCS + 40;

const OFF: u8 = 0;
const DAMAGE_FIRST_PAGE: u8 = 1;
const DAMAGE_SECOND_PAGE: u8 = 2;
const STORAGE_ERROR: u8 = 3;
const MEMORY_LIMIT: u8 = 4;
/// Damage on the first page, with the compiled run and the usual one each
/// taking [`SLOW_STEP`].
const SLOW: u8 = 5;

/// Under the runner's limit of two seconds alone, over it twice.
const SLOW_STEP: Duration = Duration::from_millis(1500);

const ROWS_QUERY: &str = r#"query { Item(filter: {name: {_ne: "param-secret"}}) { name rank } }"#;
const COUNT_QUERY: &str = "query { COUNT(Item: {filter: {rank: {_gt: 10}}}) }";

#[derive(Default)]
struct Fault {
    mode: AtomicU8,
    /// Raw streams opened: one for each compiled run.
    raw_opens: AtomicUsize,
    /// Pages the last raw stream served.
    pages: AtomicUsize,
    /// Whether the next usual read is still to be slowed.
    slow_read: AtomicBool,
}

impl Fault {
    fn set(&self, mode: u8) {
        self.mode.store(mode, Ordering::Relaxed);
        self.slow_read.store(mode == SLOW, Ordering::Relaxed);
    }

    fn raw_opens(&self) -> usize {
        self.raw_opens.load(Ordering::Relaxed)
    }

    async fn slow_usual_read(&self) {
        if self.slow_read.swap(false, Ordering::Relaxed) {
            sleep(SLOW_STEP).await;
        }
    }
}

async fn sleep(duration: Duration) {
    workers::delay(duration).unwrap().await.unwrap();
}

struct DamagedStream {
    inner: Box<dyn RawDocStream>,
    fault: Arc<Fault>,
    mode: u8,
    page: usize,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl RawDocStream for DamagedStream {
    async fn next_page(
        &mut self,
        max_docs: usize,
        max_bytes: usize,
    ) -> QueryResult<Vec<RawDocEntry>> {
        match self.mode {
            STORAGE_ERROR => return Err(QueryError::execution("injected storage failure")),
            MEMORY_LIMIT => return Err(QueryError::ResultMemoryExceeded),
            SLOW => sleep(SLOW_STEP).await,
            _ => {}
        }
        let mut page = self.inner.next_page(max_docs, max_bytes).await?;
        self.page += 1;
        self.fault.pages.store(self.page, Ordering::Relaxed);
        let damaged = match self.mode {
            DAMAGE_FIRST_PAGE | SLOW => 1,
            DAMAGE_SECOND_PAGE => 2,
            _ => 0,
        };
        if self.page == damaged {
            let entry = page.first_mut().expect("a row to damage");
            entry.raw_bytes = vec![0xff; 16].into();
        }
        Ok(page)
    }

    async fn resolve_doc_ids(&mut self, short_ids: &[u64]) -> QueryResult<Vec<Option<String>>> {
        self.inner.resolve_doc_ids(short_ids).await
    }

    async fn close(&mut self) -> QueryResult<()> {
        self.inner.close().await
    }
}

/// Reads as the node does, but for the raw stream, which `fault` breaks.
struct DamagingFetcher {
    inner: Arc<dyn DocFetcher>,
    fault: Arc<Fault>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for DamagingFetcher {
    async fn get_all(&self, collection_name: &str) -> QueryResult<Vec<Document>> {
        self.fault.slow_usual_read().await;
        self.inner.get_all(collection_name).await
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> QueryResult<Vec<(Document, bool)>> {
        self.fault.slow_usual_read().await;
        self.inner
            .get_all_with_deleted(collection_name, show_deleted)
            .await
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> QueryResult<Box<dyn DocStream>> {
        self.fault.slow_usual_read().await;
        self.inner
            .stream_all_with_deleted(collection_name, show_deleted)
            .await
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> QueryResult<Box<dyn DocStream>> {
        self.inner
            .stream_by_doc_short_ids(collection_name, doc_short_ids, show_deleted)
            .await
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> QueryResult<FetchByIdsResult> {
        self.inner.get_by_ids(collection_name, doc_ids).await
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> QueryResult<Vec<Document>> {
        self.inner
            .get_by_field_value(collection_name, field_name, value)
            .await
    }

    async fn open_raw_collection_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> QueryResult<Option<Box<dyn RawDocStream>>> {
        self.fault.raw_opens.fetch_add(1, Ordering::Relaxed);
        let stream = self
            .inner
            .open_raw_collection_stream(
                collection_name,
                expected_version_id,
                show_deleted,
                need_doc_id,
                limit_hint,
            )
            .await?;
        Ok(stream.map(|inner| {
            Box::new(DamagedStream {
                inner,
                fault: self.fault.clone(),
                mode: self.fault.mode.load(Ordering::Relaxed),
                page: 0,
            }) as Box<dyn RawDocStream>
        }))
    }
}

/// `count` items in a store of their own.
async fn items(count: usize) -> Arc<DB> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    let version = db
        .add_collection(
            &RequestContext::ambient(),
            "type Item { name: String rank: Int }",
        )
        .await
        .unwrap()
        .remove(0);
    let mutator = AutoCommitMutator::new(db.clone());
    for rank in 0..count {
        let mut item = Document::new(version.clone());
        item.set("name", NormalValue::String(format!("doc-secret-{rank}")))
            .unwrap();
        item.set("rank", NormalValue::Int(rank as i64)).unwrap();
        mutator.create("Item", item).await.unwrap();
    }
    db
}

/// The same node's reads with and without compiled queries.
struct Runners {
    usual: QueryRunner,
    compiled: QueryRunner,
    runtime: Arc<SagaxRuntime>,
    fault: Arc<Fault>,
}

async fn runners(count: usize) -> Runners {
    let db = items(count).await;
    let fault = Arc::new(Fault::default());
    let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
    let usual = QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        DbCollectionProvider::new_arc(db.clone()),
    );
    let compiled = QueryRunner::with_provider(
        DamagingFetcher {
            inner: Arc::new(LensedAutoCommitFetcher::new(db.clone())),
            fault: fault.clone(),
        },
        DbCollectionProvider::new_arc(db),
    )
    .with_sagax(runtime.clone());
    Runners {
        usual,
        compiled,
        runtime,
        fault,
    }
}

async fn answer(runner: &QueryRunner, query: &str) -> JsonValue {
    let response = runner.execute(QueryRequest::new(query)).await;
    assert!(!response.has_errors(), "{query}: {:?}", response.errors);
    response.data.expect("data")
}

/// Damages `mode`'s page for both queries and holds each answer to the usual
/// path's.
async fn answered_by_the_usual_path(mode: u8, pages: usize) {
    let Runners {
        usual,
        compiled,
        runtime,
        fault,
    } = runners(ROWS).await;
    for (failed, query) in [(1, ROWS_QUERY), (2, COUNT_QUERY)] {
        let expected = answer(&usual, query).await;
        fault.set(mode);
        assert_eq!(answer(&compiled, query).await, expected, "{query}");
        assert_eq!(fault.pages.load(Ordering::Relaxed), pages, "{query}");
        assert_eq!(runtime.stats().failed, failed, "{query}");
        assert_eq!(runtime.stats().answered, 0, "{query}");
    }
    // The compiled engine takes both queries once the rows are whole again.
    fault.set(OFF);
    for (answered, query) in [(1, ROWS_QUERY), (2, COUNT_QUERY)] {
        assert_eq!(answer(&compiled, query).await, answer(&usual, query).await);
        assert_eq!(runtime.stats().answered, answered, "{query}");
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn a_damaged_row_on_the_first_page_is_answered_by_the_usual_path() {
    workers::block_on(answered_by_the_usual_path(DAMAGE_FIRST_PAGE, 1)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn a_damaged_row_on_a_later_page_leaves_no_partial_rows() {
    workers::block_on(answered_by_the_usual_path(DAMAGE_SECOND_PAGE, 2)).unwrap();
}

/// A query `compiled` remembers fails, twice over, then heals.
async fn forgets_the_query_it_failed(
    compiled: &QueryRunner,
    usual: &QueryRunner,
    runtime: &SagaxRuntime,
    fault: &Fault,
) {
    let expected = answer(usual, ROWS_QUERY).await;
    assert_eq!(answer(compiled, ROWS_QUERY).await, expected);
    assert_eq!(runtime.remembered_len(), 1);

    fault.set(DAMAGE_FIRST_PAGE);
    for failed in [1, 2] {
        let opens = fault.raw_opens();
        assert_eq!(answer(compiled, ROWS_QUERY).await, expected);
        assert_eq!(
            fault.raw_opens() - opens,
            1,
            "one compiled run a request, whether the query was remembered or not"
        );
        assert_eq!(runtime.stats().failed, failed);
        assert_eq!(runtime.remembered_len(), 0, "forgotten, and not kept again");
    }

    fault.set(OFF);
    assert_eq!(answer(compiled, ROWS_QUERY).await, expected);
    assert_eq!(runtime.stats().repeated, 0);
    assert_eq!(runtime.remembered_len(), 1);
}

/// A transaction context over the damaging fetcher: the registry path answers
/// a remembered query through it.
struct DamagedContext(Arc<dyn DocFetcher>);

impl query::txn::TransactionContext for DamagedContext {
    fn id(&self) -> &str {
        "fallback-turn"
    }

    fn is_readonly(&self) -> bool {
        true
    }

    fn doc_fetcher(&self) -> Arc<dyn DocFetcher> {
        self.0.clone()
    }
}

/// Runs each standalone read on a turn over [`DamagedContext`], as the node's
/// registry runs one on a transaction of its own.
struct DamagedRegistry(Arc<dyn DocFetcher>);

fn unsupported() -> QueryError {
    QueryError::Transaction(TransactionError::not_supported(
        "explicit transactions are not supported in this test",
    ))
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl query::txn::TransactionRegistry for DamagedRegistry {
    fn abandon(&self, _handle: &query::txn::TransactionHandle) {}

    async fn begin(&self, _readonly: bool) -> QueryResult<query::txn::TransactionHandle> {
        Err(unsupported())
    }

    async fn commit(&self, _handle: &query::txn::TransactionHandle) -> QueryResult<()> {
        Err(unsupported())
    }

    async fn discard(&self, _handle: &query::txn::TransactionHandle) -> QueryResult<()> {
        Err(unsupported())
    }

    async fn read_erased(
        &self,
        _timeout: Option<Duration>,
        job: query::txn::TxnJob<query::txn::TxnOutput>,
    ) -> QueryResult<query::txn::TxnOutput> {
        let mut turn = query::txn::SharedTurn(Arc::new(DamagedContext(self.0.clone())));
        Ok(job(&mut turn).await)
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn a_failed_remembered_query_is_forgotten_and_tried_once() {
    workers::block_on(async {
        // With no transactions, the runner reads through its own fetcher.
        let Runners {
            usual,
            compiled,
            runtime,
            fault,
        } = runners(ROWS).await;
        forgets_the_query_it_failed(&compiled, &usual, &runtime, &fault).await;

        // With a registry, the whole request runs on one transaction's turn.
        let db = items(ROWS).await;
        let fault = Arc::new(Fault::default());
        let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let fetcher = |db: &Arc<DB>| DamagingFetcher {
            inner: Arc::new(LensedAutoCommitFetcher::new(db.clone())),
            fault: fault.clone(),
        };
        let compiled = QueryRunner::from_dyn(
            Arc::new(fetcher(&db)),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DamagedRegistry(Arc::new(fetcher(&db)))),
        )
        .with_sagax(runtime.clone());
        let usual = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        );
        forgets_the_query_it_failed(&compiled, &usual, &runtime, &fault).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn a_storage_error_or_memory_limit_is_returned_without_a_fallback() {
    workers::block_on(async {
        let Runners {
            compiled,
            runtime,
            fault,
            ..
        } = runners(4).await;
        for (mode, message) in [
            (STORAGE_ERROR, "injected storage failure"),
            (MEMORY_LIMIT, "query result memory limit exceeded"),
        ] {
            fault.set(mode);
            let opens = fault.raw_opens();
            let response = compiled.execute(QueryRequest::new(ROWS_QUERY)).await;
            assert!(response.has_errors(), "{message} was swallowed");
            assert!(
                response.errors[0].message.contains(message),
                "{:?}",
                response.errors
            );
            assert_eq!(fault.raw_opens() - opens, 1);
            assert_eq!(runtime.stats().failed, 0);
        }
    })
    .unwrap();
}

/// The warnings of the compiled bridge, one line each.
struct Warnings(Arc<SegQueue<String>>);

struct Line(String);

impl tracing::field::Visit for Line {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        write!(self.0, "{}={value:?} ", field.name()).unwrap();
    }
}

impl tracing::Subscriber for Warnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::WARN && metadata.target().contains("sagax_bridge")
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut line = Line(String::new());
        event.record(&mut line);
        self.0.push(line.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn a_failure_is_counted_and_logged_without_values() {
    let warnings = Arc::new(SegQueue::new());
    let _recording = tracing::subscriber::set_default(Warnings(warnings.clone()));
    workers::block_on(async {
        let Runners {
            compiled,
            runtime,
            fault,
            ..
        } = runners(4).await;
        let exported = telemetry::compiled_query_failure_count();
        fault.set(DAMAGE_FIRST_PAGE);
        answer(&compiled, ROWS_QUERY).await;
        assert_eq!(runtime.stats().failed, 1);
        // Every test of this process adds to it.
        assert!(telemetry::compiled_query_failure_count() > exported);
    })
    .unwrap();
    let line = warnings.pop().expect("one warning");
    assert_eq!(warnings.pop(), None);
    for part in ["collection=Item", "error=\"Layout\"", "Scan", "Filter"] {
        assert!(line.contains(part), "no {part} in {line}");
    }
    assert!(!line.contains("secret"), "a value was logged: {line}");
    // A decoding error formats what it was given, so only its name is logged.
    assert!(
        !line.contains("detail="),
        "the error's text was logged: {line}"
    );
}

/// The node's registry, with `fault` breaking the reads of each read turn.
struct DamagedTurns {
    inner: DbTransactionRegistry,
    fault: Arc<Fault>,
}

/// A real turn whose context reads through a [`DamagingFetcher`].
struct DamagedTurn<'a> {
    inner: &'a mut dyn query::txn::TxnTurn,
    fault: Arc<Fault>,
}

impl query::txn::TxnTurn for DamagedTurn<'_> {
    fn is_readonly(&self) -> bool {
        self.inner.is_readonly()
    }

    fn context(&mut self) -> QueryResult<Arc<dyn query::txn::TransactionContext>> {
        Ok(Arc::new(DamagedReads {
            inner: self.inner.context()?,
            fault: self.fault.clone(),
        }))
    }

    fn begin_statement(&mut self) -> QueryResult<()> {
        self.inner.begin_statement()
    }

    fn end_statement(&mut self, keep: bool) -> QueryResult<()> {
        self.inner.end_statement(keep)
    }
}

struct DamagedReads {
    inner: Arc<dyn query::txn::TransactionContext>,
    fault: Arc<Fault>,
}

impl query::txn::TransactionContext for DamagedReads {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn is_readonly(&self) -> bool {
        self.inner.is_readonly()
    }

    fn doc_fetcher(&self) -> Arc<dyn DocFetcher> {
        Arc::new(DamagingFetcher {
            inner: self.inner.doc_fetcher(),
            fault: self.fault.clone(),
        })
    }

    fn collection_provider(&self) -> Option<Arc<dyn CollectionProvider>> {
        self.inner.collection_provider()
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl query::txn::TransactionRegistry for DamagedTurns {
    fn abandon(&self, _handle: &query::txn::TransactionHandle) {}

    async fn begin(&self, _readonly: bool) -> QueryResult<query::txn::TransactionHandle> {
        Err(unsupported())
    }

    async fn commit(&self, _handle: &query::txn::TransactionHandle) -> QueryResult<()> {
        Err(unsupported())
    }

    async fn discard(&self, _handle: &query::txn::TransactionHandle) -> QueryResult<()> {
        Err(unsupported())
    }

    async fn read_erased(
        &self,
        timeout: Option<Duration>,
        job: query::txn::TxnJob<query::txn::TxnOutput>,
    ) -> QueryResult<query::txn::TxnOutput> {
        let fault = self.fault.clone();
        let damaged = query::txn::txn_job(move |turn: &mut dyn query::txn::TxnTurn| {
            Box::pin(async move { job(&mut DamagedTurn { inner: turn, fault }).await })
        });
        self.inner.read_erased(timeout, damaged).await
    }
}

/// Runs `query` with both of its runs slowed, and holds it to one limit.
async fn times_out(compiled: &QueryRunner, runtime: &SagaxRuntime, fault: &Fault, query: &str) {
    fault.set(SLOW);
    let opens = fault.raw_opens();
    let failed = runtime.stats().failed;
    let response = compiled.execute(QueryRequest::new(query)).await;
    assert_eq!(fault.raw_opens() - opens, 1);
    assert_eq!(
        runtime.stats().failed,
        failed + 1,
        "no run to fall back from"
    );
    assert!(
        response.has_errors(),
        "{query}: each run got a limit of its own"
    );
    assert!(
        response.errors[0]
            .message
            .contains("timed out after 2 seconds"),
        "{:?}",
        response.errors
    );
}

/// A query run for the first time, then one the node remembers, whose
/// compiled run comes before parsing.
async fn each_holds_both_runs_to_one_limit(
    compiled: &QueryRunner,
    runtime: &SagaxRuntime,
    fault: &Fault,
) {
    times_out(compiled, runtime, fault, ROWS_QUERY).await;
    fault.set(OFF);
    answer(compiled, ROWS_QUERY).await;
    assert_eq!(runtime.remembered_len(), 1);
    times_out(compiled, runtime, fault, ROWS_QUERY).await;
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn both_runs_share_one_time_limit() {
    workers::block_on(async {
        // With no transactions, the runner reads through its own fetcher.
        let Runners {
            compiled,
            runtime,
            fault,
            ..
        } = runners(4).await;
        let compiled = compiled.with_query_timeout(2);
        each_holds_both_runs_to_one_limit(&compiled, &runtime, &fault).await;

        // Through the node's registry, the request runs on a transaction's
        // turn under the registry's deadline.
        let db = items(4).await;
        let fault = Arc::new(Fault::default());
        let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let registry = DamagedTurns {
            inner: DbTransactionRegistry::new(db.clone()),
            fault: fault.clone(),
        };
        let compiled = QueryRunner::from_dyn(
            Arc::new(LensedAutoCommitFetcher::new(db.clone())),
            DbCollectionProvider::new_arc(db),
            Arc::new(registry),
        )
        .with_sagax(runtime.clone())
        .with_query_timeout(2);
        each_holds_both_runs_to_one_limit(&compiled, &runtime, &fault).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn a_direct_query_tries_the_compiled_engine_once() {
    const TWO_FIELDS: &str = "query {
        first: Item(filter: {rank: {_gt: 0}}) { name }
        second: Item(filter: {rank: {_gt: 1}}) { name }
    }";
    workers::block_on(async {
        let Runners {
            usual,
            compiled,
            runtime,
            fault,
        } = runners(4).await;
        fault.set(DAMAGE_FIRST_PAGE);
        assert_eq!(
            compiled.execute_query(TWO_FIELDS).await.unwrap(),
            usual.execute_query(TWO_FIELDS).await.unwrap()
        );
        assert_eq!(fault.raw_opens(), 1);
        assert_eq!(runtime.stats().failed, 1);
    })
    .unwrap();
}

/// An integer `SUM` past 64 bits, which the compiled engine fails on.
const OVERFLOWING_SUM: &str = "query { SUM(Item: {field: rank}) }";

/// `items` with one more, whose rank takes their sum past 64 bits.
async fn items_past_i64() -> Arc<DB> {
    let db = items(4).await;
    let version = DbCollectionProvider::new_arc(db.clone())
        .get_collection("Item")
        .await
        .unwrap()
        .expect("Item");
    let mut item = Document::new((*version).clone());
    item.set("rank", NormalValue::Int(i64::MAX)).unwrap();
    AutoCommitMutator::new(db.clone())
        .create("Item", item)
        .await
        .unwrap();
    db
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn a_scoped_runner_gives_each_request_its_own_compiled_run() {
    workers::block_on(async {
        let db = items_past_i64().await;
        let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db),
        )
        .with_sagax(runtime.clone())
        .for_request(RequestContext::ambient());

        answer(&runner, OVERFLOWING_SUM).await;
        assert_eq!(runtime.stats().failed, 1);
        answer(&runner, COUNT_QUERY).await;
        assert_eq!(runtime.stats().answered, 1);
        assert_eq!(runtime.stats().failed, 1);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.fallback")]
fn each_statement_of_an_atomic_operation_gets_its_own_compiled_run() {
    workers::block_on(async {
        let db = items_past_i64().await;
        let runtime = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db)))
        .with_sagax(runtime.clone());

        let operation: AtomicOperation = Arc::new(|statements| {
            Box::pin(async move {
                for query in [OVERFLOWING_SUM, COUNT_QUERY] {
                    let response = statements.execute(QueryRequest::new(query)).await;
                    assert!(!response.has_errors(), "{query}: {:?}", response.errors);
                }
                Ok(JsonValue::Null)
            })
        });
        runner
            .execute_atomic(RequestContext::ambient(), operation)
            .await
            .unwrap();
        assert_eq!(runtime.stats().failed, 1);
        assert_eq!(runtime.stats().answered, 1);
    })
    .unwrap();
}
