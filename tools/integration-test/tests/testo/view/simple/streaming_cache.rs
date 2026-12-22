//! Materialized views stream their cache rows in bounded pages.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, Document,
    LensedAutoCommitFetcher, NormalValue, DB,
};
use defra_core::RequestContext;
use integration_test::actions::{AddCollection, AddView, RefreshViews, Request};
use integration_test::test_case::{State, TestCase};
use integration_test::ClientType;
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use regolith::sync::SegQueue;
use serde::Serialize;
use serde_json::json;
use storage::corekv::private::Sealed;
use storage::corekv::{
    IterOptions, Iterator, Key, KvPair, Reader, Result as KvResult, Store, Txn, Writer,
};
use storage::keys::datastore::ViewCacheKey;
use storage::keys::view::ViewPositionKey;
use storage::RegolithStore;
use testo::prelude::*;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// More rows than one cache page holds, so a read crosses several pages.
const ROWS_OVER_PAGES: usize = query::fetcher::VIEW_CACHE_PAGE_MAX_ITEMS * 2 + 22;

/// A stored view of `ROWS_OVER_PAGES` users kept in score order, read back
/// without an order of its own: the rows come back as the view stored them.
fn every_row_in_order(storage: &str) {
    let docs = (0..ROWS_OVER_PAGES)
        .map(|score| format!(r#"{{name: "User {score}", score: {score}}}"#))
        .collect::<Vec<_>>()
        .join(", ");
    let mutation = format!("mutation {{ add_User(input: [{docs}]) {{ _docID }} }}");
    let expected = (0..ROWS_OVER_PAGES)
        .map(|score| json!({ "name": format!("User {score}"), "score": score }))
        .collect::<Vec<_>>();

    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String score: Int }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: mutation.into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User(order: {score: ASC}) { name score }".into(),
                sdl: format!(
                    "type UserView @storage(mode: {storage}) {{ name: String score: Int }}"
                )
                .into(),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("UserView".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView { name score } }".into(),
                expected_data: json!({ "UserView": expected }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query.streaming_cache")]
fn a_materialized_view_larger_than_one_page_returns_every_row_in_order() {
    every_row_in_order("Materialized");
}

#[test]
#[mantra_macros::req_test("defra.view.query.streaming_cache")]
fn a_per_pull_view_larger_than_one_page_returns_every_row_in_order() {
    every_row_in_order("MaterializedPerPull");
}

#[test]
#[mantra_macros::req_test("defra.view.query.streaming_cache")]
fn materialized_view_filters_orders_and_limits_a_large_cache() {
    let docs = (0..130)
        .map(|score| format!(r#"{{name: "User {score}", score: {score}}}"#))
        .collect::<Vec<_>>()
        .join(", ");
    let mutation = format!("mutation {{ add_User(input: [{docs}]) {{ _docID }} }}");

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String score: Int }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: mutation.into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User { name score }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String score: Int }"
                    .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query {
                    UserView(
                        filter: {score: {_gte: 120}},
                        order: {score: DESC},
                        limit: 3
                    ) { name score }
                }"#
                .into(),
                expected_data: json!({
                    "UserView": [
                        { "name": "User 129", "score": 129 },
                        { "name": "User 128", "score": 128 },
                        { "name": "User 127", "score": 127 },
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query.streaming_cache")]
fn a_view_orders_by_a_field_it_does_not_return() {
    let docs = (0..130)
        .map(|score| format!(r#"{{name: "User {score}", score: {score}}}"#))
        .collect::<Vec<_>>()
        .join(", ");
    let mutation = format!("mutation {{ add_User(input: [{docs}]) {{ _docID }} }}");

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String score: Int }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: mutation.into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User { name score }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String score: Int }"
                    .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query {
                    UserView(order: {score: DESC}, limit: 3) { name }
                }"#
                .into(),
                expected_data: json!({
                    "UserView": [
                        { "name": "User 129" },
                        { "name": "User 128" },
                        { "name": "User 127" },
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[derive(Clone, Debug, Serialize)]
struct CorruptMaterializedViewCacheRow;

impl Action for CorruptMaterializedViewCacheRow {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(corrupt_materialized_view_cache_row());
    }
}

async fn corrupt_materialized_view_cache_row() {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    let context = RequestContext::ambient();
    db.add_collection(&context, "type Source { value: Int }")
        .await
        .unwrap();
    let views = DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &context,
            "Source { value }",
            "type Cached @storage(mode: Materialized) { value: Int }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap();
    let view = &views[0];

    let txn = db.new_txn(false).await.unwrap();
    {
        let generation =
            views::generation::serving_generation(&txn.headstore().unwrap(), view.root_id)
                .await
                .unwrap()
                .expect("the view serves a generation");
        let datastore = txn.datastore().unwrap();
        datastore
            .set(
                &ViewCacheKey::new(view.root_id, generation, 0).bytes(),
                b"not valid view row",
            )
            .await
            .unwrap();
    }
    txn.commit().await.unwrap();

    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&db)),
        DbCollectionProvider::new_arc(Arc::clone(&db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(&db))),
    );
    let response = runner
        .execute(QueryRequest::new("query { Cached { value } }"))
        .await;

    assert!(response.has_errors(), "corrupt cache row was ignored");
    let errors = format!("{:?}", response.errors);
    assert!(
        errors.contains("materialized view 'Cached' cache row 0 could not be decoded"),
        "{errors}"
    );
}

#[test]
#[mantra_macros::req_test("defra.view.query.streaming_cache")]
fn a_corrupt_materialized_view_cache_row_fails_the_query() {
    testo::action::execute::<State, CorruptMaterializedViewCacheRow, CorruptMaterializedViewCacheRow>(
        State::default(),
        &[ActionInstance::Sync(CorruptMaterializedViewCacheRow)],
    );
}

/// One call made through the storage boundary to fill a view cache page.
#[derive(Debug)]
struct PageCall {
    requested_items: usize,
    requested_bytes: usize,
    returned_items: usize,
    returned_bytes: usize,
    more: bool,
}

#[derive(Default)]
struct PageCounts {
    pages: SegQueue<PageCall>,
    next_calls: AtomicUsize,
    iterators_opened: AtomicUsize,
}

impl PageCounts {
    fn reset(&self) {
        while self.pages.pop().is_some() {}
        self.next_calls.store(0, Ordering::SeqCst);
        self.iterators_opened.store(0, Ordering::SeqCst);
    }

    fn pages(&self) -> Vec<PageCall> {
        let mut pages = Vec::new();
        while let Some(page) = self.pages.pop() {
            pages.push(page);
        }
        pages
    }

    fn next_calls(&self) -> usize {
        self.next_calls.load(Ordering::SeqCst)
    }

    fn iterators_opened(&self) -> usize {
        self.iterators_opened.load(Ordering::SeqCst)
    }
}

/// Wraps the store to record every page pulled from a materialized view's
/// cache and any per-row `next` calls made instead of a page.
struct PagingStore {
    inner: RegolithStore,
    counts: Arc<PageCounts>,
}

impl PagingStore {
    fn new(inner: RegolithStore) -> Self {
        Self {
            inner,
            counts: Arc::new(PageCounts::default()),
        }
    }

    fn counts(&self) -> &PageCounts {
        &self.counts
    }
}

impl Sealed for PagingStore {}

#[async_trait]
impl Store for PagingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn transaction_stats_handle(&self) -> Option<storage::backends::TransactionStatsHandle> {
        self.inner.transaction_stats_handle()
    }

    async fn new_txn(&self, readonly: bool) -> KvResult<Box<dyn Txn>> {
        let inner = self.inner.new_txn(readonly).await?;
        Ok(Box::new(PagingTxn {
            inner,
            counts: Arc::clone(&self.counts),
        }))
    }

    async fn transact_retry(
        &self,
        options: storage::corekv::RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<storage::corekv::RetryAttemptValue, storage::corekv::RetryAttemptError>
    {
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> KvResult<()> {
        self.inner.close().await
    }
}

struct PagingTxn {
    inner: Box<dyn Txn>,
    counts: Arc<PageCounts>,
}

impl Sealed for PagingTxn {}

#[async_trait]
impl Reader for PagingTxn {
    async fn get(&self, key: &[u8]) -> KvResult<Option<bytes::Bytes>> {
        self.inner.get(key).await
    }

    async fn get_parts(&self, key: &[u8], parts: &[u32]) -> KvResult<Option<bytes::Bytes>> {
        self.inner.get_parts(key, parts).await
    }

    async fn has(&self, key: &[u8]) -> KvResult<bool> {
        self.inner.has(key).await
    }

    async fn get_size(&self, key: &[u8]) -> KvResult<Option<usize>> {
        self.inner.get_size(key).await
    }

    async fn iterator(&self, opts: IterOptions) -> KvResult<Box<dyn Iterator>> {
        let datastore = storage::namespace::Namespace::Datastore.prefix();
        let mut view_cache_prefix = vec![datastore];
        view_cache_prefix.extend_from_slice(&ViewCacheKey::view_cache_prefix());
        let mut position_prefix = vec![datastore];
        position_prefix.extend_from_slice(ViewPositionKey::START);
        let tracked = opts.prefix().is_some_and(|prefix| {
            prefix.starts_with(&view_cache_prefix) || prefix.starts_with(&position_prefix)
        });
        if tracked {
            self.counts.iterators_opened.fetch_add(1, Ordering::SeqCst);
        }
        let inner = self.inner.iterator(opts).await?;
        Ok(Box::new(PagingIterator {
            inner,
            counts: Arc::clone(&self.counts),
            tracked,
        }))
    }
}

#[async_trait]
impl Writer for PagingTxn {
    async fn merge_shared(&self, key: &[u8], operand: &[u8]) -> KvResult<()> {
        self.inner.merge_shared(key, operand).await
    }

    async fn append_shared(
        &self,
        log: &storage::corekv::AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> KvResult<()> {
        self.inner.append_shared(log, entry, once_key).await
    }

    async fn truncate_log_shared(
        &self,
        log: &storage::corekv::AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> KvResult<()> {
        self.inner.truncate_log_shared(log, positions).await
    }

    async fn appended(&self, log: &storage::corekv::AppendLog) -> KvResult<Vec<Vec<u8>>> {
        self.inner.appended(log).await
    }

    async fn set_shared(&self, key: &[u8], value: &[u8]) -> KvResult<()> {
        self.inner.set_shared(key, value).await
    }

    async fn delete_shared(&self, key: &[u8]) -> KvResult<()> {
        self.inner.delete_shared(key).await
    }
}

#[async_trait]
impl Txn for PagingTxn {
    async fn commit(self: Box<Self>) -> KvResult<()> {
        self.inner.commit().await
    }

    fn set_savepoint(&mut self) -> KvResult<()> {
        self.inner.set_savepoint()
    }

    fn rollback_to_savepoint(&mut self) -> KvResult<()> {
        self.inner.rollback_to_savepoint()
    }

    fn release_savepoint(&mut self) -> KvResult<()> {
        self.inner.release_savepoint()
    }

    fn discard(self: Box<Self>) {
        self.inner.discard()
    }

    fn on_commit(&mut self, callback: storage::corekv::OnCommit) -> KvResult<()> {
        self.inner.on_commit(callback)
    }

    fn on_abort(&mut self, callback: storage::corekv::OnAbort) {
        self.inner.on_abort(callback)
    }

    fn before_commit(&mut self, callback: storage::corekv::BeforeCommit) {
        self.inner.before_commit(callback)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn is_readonly(&self) -> bool {
        self.inner.is_readonly()
    }

    fn callback_count(&self) -> usize {
        self.inner.callback_count()
    }
}

struct PagingIterator {
    inner: Box<dyn Iterator>,
    counts: Arc<PageCounts>,
    tracked: bool,
}

impl Sealed for PagingIterator {}

#[async_trait]
impl Iterator for PagingIterator {
    async fn next(&mut self) -> KvResult<Option<KvPair>> {
        if self.tracked {
            self.counts.next_calls.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.next().await
    }

    async fn next_page(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        out: &mut Vec<KvPair>,
    ) -> KvResult<bool> {
        let from = out.len();
        let more = self.inner.next_page(max_entries, max_bytes, out).await?;
        if self.tracked {
            let returned_bytes = out[from..]
                .iter()
                .map(|pair| pair.key.len() + pair.value.len())
                .sum();
            self.counts.pages.push(PageCall {
                requested_items: max_entries,
                requested_bytes: max_bytes,
                returned_items: out.len() - from,
                returned_bytes,
                more,
            });
        }
        Ok(more)
    }

    async fn close(&mut self) -> KvResult<()> {
        self.inner.close().await
    }

    async fn seek(&mut self, key: &[u8]) -> KvResult<bool> {
        self.inner.seek(key).await
    }

    async fn reset(&mut self) -> KvResult<()> {
        self.inner.reset().await
    }

    fn is_valid(&self) -> bool {
        self.inner.is_valid()
    }
}

#[derive(Clone, Debug, Serialize)]
struct MaterializedViewPaging;

impl Action for MaterializedViewPaging {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(materialized_view_paging());
    }
}

fn assert_page_within_bounds(page: &PageCall) {
    assert_eq!(
        page.requested_items,
        query::fetcher::VIEW_CACHE_PAGE_MAX_ITEMS
    );
    assert_eq!(
        page.requested_bytes,
        query::fetcher::VIEW_CACHE_PAGE_MAX_BYTES
    );
    assert!(page.returned_items <= page.requested_items, "{page:?}");
    assert!(page.returned_bytes <= page.requested_bytes, "{page:?}");
}

async fn materialized_view_paging() {
    let store = Arc::new(PagingStore::new(RegolithStore::in_memory().unwrap()));
    let db = Arc::new(DB::open_from_arc(Arc::clone(&store)).await.unwrap());
    let context = RequestContext::ambient();
    db.add_collection(&context, "type User { name: String score: Int }")
        .await
        .unwrap();
    let schema = db.require_collection("User").unwrap().schema_arc();
    let docs: Vec<Document> = (0..130i64)
        .map(|score| {
            let mut doc = Document::new(schema.clone());
            doc.set("name", NormalValue::String(format!("User {score}")))
                .unwrap();
            doc.set("score", NormalValue::Int(score)).unwrap();
            doc
        })
        .collect();
    AutoCommitMutator::new(Arc::clone(&db))
        .create_many("User", docs)
        .await
        .unwrap();
    DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &context,
            "User { name score }",
            "type UserView @storage(mode: Materialized) { name: String score: Int }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap();

    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&db)),
        DbCollectionProvider::new_arc(Arc::clone(&db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(&db))),
    );

    // An unordered query stops after the page that fills its limit.
    store.counts().reset();
    let response = runner
        .execute(QueryRequest::new("query { UserView(limit: 3) { name } }"))
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let rows = response.data.unwrap()["UserView"].as_array().unwrap().len();
    assert_eq!(rows, 3);
    assert_eq!(store.counts().next_calls(), 0);
    assert_eq!(store.counts().iterators_opened(), 1);
    let pages = store.counts().pages();
    assert_eq!(pages.len(), 1, "{pages:?}");
    assert_page_within_bounds(&pages[0]);
    assert_eq!(
        pages[0].returned_items,
        query::fetcher::VIEW_CACHE_PAGE_MAX_ITEMS
    );
    assert!(pages[0].more, "{:?}", pages[0]);

    // Filtered, ordered and limited: one bounded page per storage crossing,
    // never a whole-cache read in one call or per-row fetches.
    store.counts().reset();
    let response = runner
        .execute(QueryRequest::new(
            r#"query { UserView(filter: {score: {_gte: 120}}, order: {score: DESC}, limit: 3) { name score } }"#,
        ))
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.unwrap(),
        json!({
            "UserView": [
                { "name": "User 129", "score": 129 },
                { "name": "User 128", "score": 128 },
                { "name": "User 127", "score": 127 },
            ],
        })
    );
    assert_eq!(store.counts().next_calls(), 0);
    assert_eq!(store.counts().iterators_opened(), 1);
    let pages = store.counts().pages();
    assert_eq!(pages.len(), 3, "{pages:?}");
    for page in &pages {
        assert_page_within_bounds(page);
    }
    assert_eq!(
        pages.iter().map(|page| page.returned_items).sum::<usize>(),
        130
    );
    assert_eq!(pages.iter().filter(|page| page.more).count(), 2);
    let last = pages.iter().find(|page| !page.more).unwrap();
    assert_eq!(last.returned_items, 2);
}

#[test]
#[mantra_macros::req_test("defra.view.query.streaming_cache")]
fn a_materialized_view_query_reads_its_cache_a_bounded_page_at_a_time() {
    testo::action::execute::<State, MaterializedViewPaging, MaterializedViewPaging>(
        State::default(),
        &[ActionInstance::Sync(MaterializedViewPaging)],
    );
}
