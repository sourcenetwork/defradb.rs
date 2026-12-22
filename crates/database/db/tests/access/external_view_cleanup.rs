//! What an AddView that gives up undoes at an external provider: the objects
//! it registered and no other, and nothing while its commit may have landed.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use acp::DocumentACP;
use async_trait::async_trait;
use bytes::Bytes;
use db::{CollectionSelector, DbTransactionRegistry, DB};
use defra_core::{ActionStatus, RequestContext};
use regolith::sync::{Event, SegQueue};
use schema::{CollectionVersion, QuerySource};
use storage::corekv::{
    intercept_retry_writes, private::Sealed, Key, RetryAttempt, RetryAttemptError, RetryAttemptFn,
    RetryAttemptFuture, RetryAttemptIO, RetryAttemptValue, RetryOptions, RetryTxn, Store,
    TransactionConflict, Txn, TxnCallbacks,
};
use storage::keys::datastore::ViewCacheKey;
use storage::keys::systemstore::{CollectionNameKey, ViewAcpRegistrationKey};
use storage::keys::view::ViewPositionKey;
use storage::RegolithStore;

use super::external_registration::{alice, gate, node, RemoteAcp};
use crate::common::failing_write_store::FailingWriteStore;

const TWO_VIEWS: &str = r#"
    type FirstView @branchable @policy(id: "remote-policy", resource: "users") { name: String }
    type SecondView @branchable @policy(id: "remote-policy", resource: "users") { name: String }
"#;

const ONE_VIEW: &str =
    r#"type UserView @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

const FIRST_VIEW: &str = r#"type FirstView @storage(mode: OnDemand) @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

pub(super) const ONE_MATERIALIZED_VIEW: &str = r#"type UserView @storage(mode: Materialized) @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

/// Not materialized, so it claims no refresh action a twin would wait on.
pub(super) const LIVE_VIEW: &str = r#"type UserView @storage(mode: OnDemand) @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

pub(super) fn materialized_view() -> CollectionVersion {
    let mut view = query::parse_sdl(r#"type UserView { name: String }"#)
        .unwrap()
        .remove(0);
    let select = query::parse_query_with_limits(
        "query { Users { name } }",
        None,
        query::QueryLimits::default(),
    )
    .unwrap()
    .remove(0);
    view.query = Some(QuerySource::new(query::select_to_go_json(&select)));
    view.view_storage = schema::ViewStorage::Materialized;
    view
}

pub(super) fn as_alice() -> RequestContext {
    RequestContext::default().with_identity(Some(alice().to_string()))
}

pub(super) async fn add_view(
    registry: &DbTransactionRegistry,
    sdl: &str,
) -> Result<Vec<schema::CollectionVersion>, db::Error> {
    registry
        .add_view(&as_alice(), "Users { name }", sdl, None, Default::default())
        .await
}

/// The collection IDs `sdl`'s views get, read from a node of their own.
pub(super) async fn view_ids(sdl: &str) -> Vec<String> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let remote = RemoteAcp::new();
    let node = node(store.clone(), gate(&remote, store), true).await;
    add_view(&node.registry, sdl)
        .await
        .unwrap()
        .into_iter()
        .map(|view| view.collection_id)
        .collect()
}

/// A provider that registers the first view and refuses the second leaves
/// nothing registered once the AddView fails.
#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn a_view_list_refused_part_way_undoes_the_registrations_before_it() {
    workers::block_on(async {
        let ids = view_ids(TWO_VIEWS).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        remote.refuse_object(&ids[1]);
        let node = node(store.clone(), gate(&remote, store), true).await;

        let error = add_view(&node.registry, TWO_VIEWS).await.unwrap_err();

        assert!(error.to_string().contains("refuses"), "{error}");
        assert_eq!(
            remote.owner(&ids[0]),
            None,
            "the first view's object stayed registered"
        );
        assert_eq!(remote.registered_objects(), 0);
        assert!(node.db.get_collection("FirstView").unwrap().is_none());
    })
    .unwrap();
}

/// A request-bound delegation reaches both the view registration and the
/// cleanup that undoes it when the commit fails.
#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn a_request_bound_add_view_keeps_its_delegation_for_cleanup() {
    workers::block_on(async {
        let refuse_name = Arc::new(AtomicBool::new(false));
        let view_name = CollectionNameKey::new("UserView").bytes();
        let fail = Arc::clone(&refuse_name);
        let store = Arc::new(FailingWriteStore::in_memory(Arc::new(move |key, value| {
            if fail.load(Ordering::SeqCst)
                && value.is_some()
                && key.strip_prefix(b"s") == Some(&view_name[..])
            {
                return Err(storage::Error::Other("view name write refused".into()));
            }
            Ok(())
        })));
        let remote = RemoteAcp::new();
        let arm = Arc::clone(&refuse_name);
        remote.on_registration(Arc::new(move || arm.store(true, Ordering::SeqCst)));
        let acp: Arc<dyn DocumentACP> =
            Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store.clone()));
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(acp);
        let registry = DbTransactionRegistry::new(db.clone());
        let context = RequestContext::default()
            .with_identity(Some(alice().to_string()))
            .with_request_delegation(alice().to_string(), "view-delegation".into());

        let error = registry
            .add_view(
                &context,
                "Users { name }",
                LIVE_VIEW,
                None,
                Default::default(),
            )
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("view name write refused"),
            "{error}"
        );
        assert_eq!(remote.registered_objects(), 0);
        assert!(
            remote.request_bound_binds.load(Ordering::SeqCst) >= 2,
            "registration and cleanup did not both receive the request-bound delegation"
        );
        assert_eq!(
            remote.plain_binds.load(Ordering::SeqCst),
            0,
            "a plain bearer was presented in place of the request-bound delegation"
        );
    })
    .unwrap();
}

/// A twin AddView of a live view from the same creator that commits while this one waits
/// on its registration adopts the object this one registered: when this one
/// then fails on the twin's definition, the object stays the twin's.
#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.twin")]
fn a_losing_add_view_keeps_the_object_its_committed_twin_uses() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let node = node(store.clone(), gate(&remote, store), true).await;
        let twin = Arc::clone(&node.registry);
        let ran = Arc::new(AtomicBool::new(false));
        let twin_ran = Arc::clone(&ran);
        remote.on_registration(Arc::new(move || {
            if twin_ran.swap(true, Ordering::SeqCst) {
                return;
            }
            let twin = Arc::clone(&twin);
            std::thread::spawn(move || {
                workers::block_on(async move { add_view(&twin, LIVE_VIEW).await.unwrap() })
                    .unwrap();
            })
            .join()
            .unwrap();
        }));

        let first = add_view(&node.registry, LIVE_VIEW).await;

        assert!(ran.load(Ordering::SeqCst), "the twin never ran");
        let view = node
            .db
            .get_collection("UserView")
            .unwrap()
            .expect("the twin's view");
        assert_eq!(
            remote.owner(&view.schema().collection_id),
            Some(alice()),
            "the committed view lost its registration (first AddView: {:?})",
            first.map(|_| ())
        );
    })
    .unwrap();
}

/// A store whose next retried transaction, once armed, commits and then
/// answers that its commit may not have landed.
pub(super) struct LostCommitAnswer {
    inner: RegolithStore,
    armed: AtomicBool,
    lands: bool,
    checkpoint_failure: Arc<AtomicUsize>,
    checkpoint_failures: Arc<AtomicUsize>,
    transaction_failure: AtomicBool,
    cleaned_marker: Arc<CleanedMarkerProbe>,
}

/// Watches the writes that turn a view's `cleaning:` marker into `cleaned:`.
#[derive(Default)]
pub(super) struct CleanedMarkerProbe {
    fail_next: AtomicBool,
    fail_all: AtomicBool,
    failures: AtomicUsize,
    writes: AtomicUsize,
}

impl CleanedMarkerProbe {
    fn observe(&self, key: &[u8], value: Option<&[u8]>) -> storage::Result<()> {
        let is_cleaned_marker = value.is_some_and(|value| value.starts_with(b"cleaned:"))
            && key
                .windows(ViewAcpRegistrationKey::prefix().len())
                .any(|window| window == ViewAcpRegistrationKey::prefix().as_slice());
        if !is_cleaned_marker {
            return Ok(());
        }
        if self.fail_next.swap(false, Ordering::SeqCst) || self.fail_all.load(Ordering::SeqCst) {
            let failures = self.failures.fetch_add(1, Ordering::SeqCst);
            assert!(
                failures < 20,
                "cleanup repeatedly retried an unwritable tombstone"
            );
            return Err(storage::Error::Other(
                "view cleanup tombstone write failed".into(),
            ));
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// The `cleaned:` marker writes that went through.
    pub(super) fn writes(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }

    pub(super) fn fail_all(&self) {
        self.fail_all.store(true, Ordering::SeqCst);
    }
}

impl LostCommitAnswer {
    pub(super) fn new(lands: bool) -> Self {
        Self::with_store(RegolithStore::in_memory().unwrap(), lands)
    }

    pub(super) fn with_store(inner: RegolithStore, lands: bool) -> Self {
        Self {
            inner,
            armed: AtomicBool::new(false),
            lands,
            checkpoint_failure: Arc::default(),
            checkpoint_failures: Arc::default(),
            transaction_failure: AtomicBool::new(false),
            cleaned_marker: Arc::default(),
        }
    }

    pub(super) fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }

    pub(super) fn is_armed(&self) -> bool {
        self.armed.load(Ordering::SeqCst)
    }

    pub(super) fn fail_checkpoint_after(&self, writes: usize) {
        assert!(writes > 0);
        self.checkpoint_failure.store(writes, Ordering::SeqCst);
    }

    pub(super) fn checkpoint_failures(&self) -> usize {
        self.checkpoint_failures.load(Ordering::SeqCst)
    }

    pub(super) fn fail_next_transaction(&self) {
        self.transaction_failure.store(true, Ordering::SeqCst);
    }

    /// Fails the next write that marks a view's ACP cleanup done.
    pub(super) fn fail_next_cleaned_marker(&self) {
        self.cleaned_marker.fail_next.store(true, Ordering::SeqCst);
    }

    pub(super) fn cleaned_marker_failures(&self) -> usize {
        self.cleaned_marker.failures.load(Ordering::SeqCst)
    }

    pub(super) fn cleaned_marker(&self) -> &CleanedMarkerProbe {
        &self.cleaned_marker
    }

    pub(super) fn is_checkpoint_write(key: &[u8], value: Option<&[u8]>) -> bool {
        value.is_some() && Self::is_checkpoint_key(key)
    }

    /// A key only a paged view build's start or page writes: its
    /// generation record and its rows, or a Single view's positions, its
    /// view-level tree's root and nodes.
    fn is_build_step_key(key: &[u8]) -> bool {
        key.starts_with(b"h/vg/")
            || key.starts_with(b"h/vp/")
            || storage::stores::prolly_nodes::is_node_key(key)
            || key.strip_prefix(b"d").is_some_and(|key| {
                key.starts_with(&ViewCacheKey::view_cache_prefix())
                    || key.starts_with(ViewPositionKey::START)
            })
    }

    fn is_checkpoint_key(key: &[u8]) -> bool {
        key.starts_with(b"s/view-outcome/batch/") || key.starts_with(b"s/view-outcome/cleanup/")
    }
}

impl Sealed for LostCommitAnswer {}

#[async_trait]
impl Store for LostCommitAnswer {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> storage::corekv::Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        if self.transaction_failure.swap(false, Ordering::SeqCst) {
            return Err(RetryAttemptError::Storage(storage::Error::Other(
                "view registration cancellation failed".into(),
            )));
        }
        let remaining = self.checkpoint_failure.clone();
        let failures = self.checkpoint_failures.clone();
        let cleaned_marker = self.cleaned_marker.clone();
        let attempt = intercept_retry_writes(
            attempt,
            Arc::new(move |key: &[u8], value: Option<&[u8]>| {
                cleaned_marker.observe(key, value)?;
                if Self::is_checkpoint_write(key, value)
                    && remaining.try_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                        count.checked_sub(1)
                    }) == Ok(1)
                {
                    failures.fetch_add(1, Ordering::SeqCst);
                    return Err(storage::Error::Other("view checkpoint write failed".into()));
                }
                Ok(())
            }),
        );
        if self.armed.swap(false, Ordering::SeqCst) {
            let journal = Arc::new(AtomicBool::new(false));
            let saw_journal = journal.clone();
            let saw_delete = AtomicBool::new(false);
            // A paged build's start and pages write only its generation;
            // the answer lost is the one of the refresh's outcome commit.
            let outcome = Arc::new(AtomicBool::new(false));
            let saw_outcome = outcome.clone();
            let attempt = intercept_retry_writes(
                attempt,
                Arc::new(move |key: &[u8], value: Option<&[u8]>| {
                    if !Self::is_build_step_key(key) {
                        saw_outcome.store(true, Ordering::SeqCst);
                    }
                    if value.is_none() && Self::is_checkpoint_key(key) {
                        // Acknowledgment may park cleanup in the same transaction.
                        saw_delete.store(true, Ordering::SeqCst);
                        saw_journal.store(false, Ordering::SeqCst);
                    } else if Self::is_checkpoint_write(key, value)
                        && !saw_delete.load(Ordering::SeqCst)
                    {
                        saw_journal.store(true, Ordering::SeqCst);
                    }
                    Ok(())
                }),
            );
            if !self.lands {
                let result = self
                    .inner
                    .transact_retry(
                        options,
                        Box::new(LostAfterRun {
                            inner: attempt,
                            journal: journal.clone(),
                            outcome: outcome.clone(),
                        }),
                    )
                    .await;
                if journal.load(Ordering::SeqCst) || !outcome.load(Ordering::SeqCst) {
                    self.arm();
                }
                return result;
            }
            let value = self
                .inner
                .transact_retry(
                    options,
                    Box::new(LostCompletion {
                        inner: attempt,
                        journal: journal.clone(),
                    }),
                )
                .await;
            if journal.load(Ordering::SeqCst) || !outcome.load(Ordering::SeqCst) {
                self.arm();
                return value;
            }
            value?;
            return Err(RetryAttemptError::Storage(
                storage::Error::CommitIndeterminate(Box::new(storage::Error::Other(
                    "the commit's answer was lost".into(),
                ))),
            ));
        }
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

struct LostCompletion {
    inner: RetryAttempt,
    journal: Arc<AtomicBool>,
}

impl RetryAttemptFn for LostCompletion {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            self.inner
                .run(&mut NoCompletionTxn {
                    inner: retry,
                    journal: &self.journal,
                })
                .await
        })
    }
}

struct NoCompletionTxn<'a> {
    inner: &'a mut dyn RetryTxn,
    journal: &'a AtomicBool,
}

impl Sealed for NoCompletionTxn<'_> {}

#[async_trait]
impl RetryTxn for NoCompletionTxn<'_> {
    fn previous_conflict(&self) -> Option<TransactionConflict> {
        self.inner.previous_conflict()
    }

    async fn get(&self, key: &[u8]) -> storage::corekv::Result<Option<Bytes>> {
        self.inner.get(key).await
    }

    async fn has(&self, key: &[u8]) -> storage::corekv::Result<bool> {
        self.inner.has(key).await
    }

    async fn set(&mut self, key: &[u8], value: &[u8]) -> storage::corekv::Result<()> {
        self.inner.set(key, value).await
    }

    async fn delete(&mut self, key: &[u8]) -> storage::corekv::Result<()> {
        self.inner.delete(key).await
    }

    fn begin_attempt_io(&mut self) -> storage::corekv::Result<Box<dyn RetryAttemptIO>> {
        self.inner.begin_attempt_io()
    }

    fn finish_attempt_io(
        &mut self,
        io: Box<dyn RetryAttemptIO>,
        mut callbacks: TxnCallbacks,
    ) -> storage::corekv::Result<()> {
        if self.journal.load(Ordering::SeqCst) {
            return self.inner.finish_attempt_io(io, callbacks);
        }
        callbacks.run_before_commit()?;
        // The commit can land, but its completion is never dispatched:
        // neither end's callbacks run.
        callbacks.into_ends().1.forget();
        self.inner.finish_attempt_io(io, TxnCallbacks::new(false))
    }
}

/// Runs the attempt and then reports an indeterminate commit before the
/// store commits it.
struct LostAfterRun {
    inner: RetryAttempt,
    journal: Arc<AtomicBool>,
    outcome: Arc<AtomicBool>,
}

impl RetryAttemptFn for LostAfterRun {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let value = self.inner.run(retry).await?;
            if self.journal.load(Ordering::SeqCst) || !self.outcome.load(Ordering::SeqCst) {
                return Ok(value);
            }
            Err(RetryAttemptError::Storage(
                storage::Error::CommitIndeterminate(Box::new(storage::Error::Other(
                    "the commit's answer was lost".into(),
                ))),
            ))
        })
    }
}

/// An AddView whose commit landed but whose answer was lost keeps the ACP
/// object its committed view depends on, and fails no refresh action.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_add_view_whose_commit_is_unknown_keeps_its_registration() {
    unknown_commit_keeps_view(ONE_VIEW);
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.live_recovery")]
fn an_unknown_commit_of_a_live_view_restores_its_catalog_entry() {
    unknown_commit_keeps_view(LIVE_VIEW);
}

fn unknown_commit_keeps_view(view: &str) {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new(true));
        let remote = RemoteAcp::new();
        let acp: Arc<dyn DocumentACP> =
            Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store.clone()));
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(acp);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let arm = Arc::clone(&store);
        let first_registration = Arc::new(AtomicBool::new(true));
        remote.on_registration(Arc::new(move || {
            if first_registration.swap(false, Ordering::SeqCst) {
                arm.armed.store(true, Ordering::SeqCst);
            }
        }));

        let error = add_view(&registry, view).await.unwrap_err();

        assert!(error.to_string().contains("answer was lost"), "{error}");
        let view = db
            .get_collection("UserView")
            .unwrap()
            .expect("the commit landed");
        assert_eq!(
            remote.owner(&view.schema().collection_id),
            Some(alice()),
            "a view whose commit may have landed lost its registration"
        );
        assert_eq!(
            db.list_actions().await.unwrap(),
            Vec::new(),
            "a view whose commit may have landed had its refresh action failed"
        );
    })
    .unwrap();
}

/// A failed AddView whose commit did not land ends its refresh action instead
/// of leaving it IN_PROGRESS.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_add_view_whose_commit_did_not_land_ends_its_refresh_action() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new(false));
        let remote = RemoteAcp::new();
        let acp: Arc<dyn DocumentACP> =
            Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store.clone()));
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(acp);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let arm = Arc::clone(&store);
        remote.on_registration(Arc::new(move || arm.armed.store(true, Ordering::SeqCst)));

        let error = add_view(&registry, ONE_MATERIALIZED_VIEW)
            .await
            .unwrap_err();

        assert!(error.to_string().contains("answer was lost"), "{error}");
        assert!(db.get_collection("UserView").unwrap().is_none());
        assert_eq!(remote.registered_objects(), 0);
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].status, ActionStatus::ERRORED, "{actions:?}");
    })
    .unwrap();
}

/// A provider receipt identifies the applied list even if its answer was lost.
#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn a_lost_registration_answer_undoes_every_object_the_provider_holds() {
    workers::block_on(async {
        let ids = view_ids(TWO_VIEWS).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        remote.lose_list_answer.store(true, Ordering::SeqCst);
        let node = node(store.clone(), gate(&remote, store), true).await;

        let error = add_view(&node.registry, TWO_VIEWS).await.unwrap_err();

        assert!(error.to_string().contains("answer was lost"), "{error}");
        assert_eq!(remote.owner(&ids[0]), None);
        assert_eq!(remote.owner(&ids[1]), None);
        assert_eq!(remote.registered_objects(), 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn a_refused_view_registration_does_not_undo_a_same_actor_registration_from_a_twin() {
    workers::block_on(async {
        let ids = view_ids(TWO_VIEWS).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        remote.race_registration(&ids[0]);
        remote.refuse_held.store(true, Ordering::SeqCst);
        let node = node(store.clone(), gate(&remote, store), true).await;

        let error = add_view(&node.registry, TWO_VIEWS).await.unwrap_err();

        assert!(
            error.to_string().contains("is registered already"),
            "{error}"
        );
        assert_eq!(remote.owner(&ids[0]), Some(alice()));
        assert_eq!(remote.owner(&ids[1]), None);
    })
    .unwrap();
}

/// Cleanup claims the object before it unregisters it. A twin AddView that
/// starts in that window waits for the cleanup and registers the object again
/// before its own view commits.
#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.twin")]
fn a_twin_add_view_started_during_cleanup_keeps_its_object() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new(false));
        let remote = RemoteAcp::new();
        let acp: Arc<dyn DocumentACP> =
            Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store.clone()));
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(acp);
        let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&db)));
        let arm = Arc::clone(&store);
        let first_registration = Arc::new(AtomicBool::new(true));
        remote.on_registration(Arc::new(move || {
            if first_registration.swap(false, Ordering::SeqCst) {
                arm.armed.store(true, Ordering::SeqCst);
            }
        }));

        let twins = Arc::new(SegQueue::new());
        let scheduled = Arc::clone(&twins);
        let twin_db = Arc::clone(&db);
        let twin_parked = Arc::new(Event::new());
        remote.on_unregistration(Arc::new(move || {
            let twin_db = Arc::clone(&twin_db);
            let parked = Arc::clone(&twin_parked);
            scheduled.push(std::thread::spawn(move || {
                let twin = DbTransactionRegistry::new(twin_db);
                workers::block_on(async move {
                    let mut attempt = Box::pin(add_view(&twin, LIVE_VIEW));
                    assert!(futures::poll!(attempt.as_mut()).is_pending());
                    parked.set();
                    attempt.await
                })
            }));
            let parked = Arc::clone(&twin_parked);
            Box::pin(async move {
                workers::timeout(std::time::Duration::from_secs(3), parked.wait())
                    .await
                    .expect("the twin never reached the cleanup claim");
            })
        }));

        let error = add_view(&registry, LIVE_VIEW).await.unwrap_err();
        assert!(error.to_string().contains("answer was lost"), "{error}");
        let twin = twins.pop().expect("cleanup started no twin");
        let _ = twin.join().unwrap().unwrap();

        let view = db
            .get_collection("UserView")
            .unwrap()
            .expect("the twin's view");
        assert_eq!(remote.owner(&view.schema().collection_id), Some(alice()));
    })
    .unwrap();
}

/// Cleanup decides per object: a twin's committed first view keeps its object,
/// while the second view's object is unregistered because no view uses it.
#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn a_partial_twin_keeps_only_the_object_its_view_uses() {
    workers::block_on(async {
        let ids = view_ids(TWO_VIEWS).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let node = node(store.clone(), gate(&remote, store), true).await;
        let twin = Arc::clone(&node.registry);
        let first_registration = Arc::new(AtomicBool::new(true));
        remote.on_registration(Arc::new(move || {
            if first_registration.swap(false, Ordering::SeqCst) {
                let twin = Arc::clone(&twin);
                std::thread::spawn(move || {
                    workers::block_on(async move { add_view(&twin, FIRST_VIEW).await.unwrap() })
                        .unwrap();
                })
                .join()
                .unwrap();
            }
        }));

        let error = add_view(&node.registry, TWO_VIEWS).await.unwrap_err();

        assert!(error.to_string().contains("already exists"), "{error}");
        assert_eq!(remote.owner(&ids[0]), Some(alice()));
        assert_eq!(
            remote.owner(&ids[1]),
            None,
            "the second view's object stayed registered though no view uses it"
        );
    })
    .unwrap();
}

/// A durable `cleaning` value left by a stopped process must not leave the next
/// AddView waiting on an event nobody owns.
#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.twin")]
fn a_stale_cleanup_claim_does_not_hang_the_next_add_view() {
    workers::block_on(async {
        let ids = view_ids(ONE_VIEW).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let node = node(store.clone(), gate(&remote, store), true).await;
        let txn = node.db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        systemstore
            .set(&ViewAcpRegistrationKey::new(&ids[0]).bytes(), b"cleaning:0")
            .await
            .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();

        workers::timeout(
            std::time::Duration::from_secs(5),
            add_view(&node.registry, ONE_VIEW),
        )
        .await
        .expect("the next AddView waited on a cleanup claim no task owns")
        .unwrap();

        assert_eq!(remote.owner(&ids[0]), Some(alice()));
    })
    .unwrap();
}

/// A refresh whose commit landed but whose answer was lost clears its action;
/// it must not write an ERRORED record over a successful materialization.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_refresh_whose_commit_landed_leaves_no_failed_action() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new(true));
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), r#"type Users { name: String }"#)
            .await
            .unwrap();
        db.create_view_collections_as(
            &RequestContext::ambient(),
            vec![materialized_view()],
            None,
            None,
        )
        .await
        .unwrap();
        store.armed.store(true, Ordering::SeqCst);

        let error = db
            .refresh_views(CollectionSelector::all())
            .await
            .unwrap_err();

        assert!(error.to_string().contains("answer was lost"), "{error}");
        assert_eq!(db.list_actions().await.unwrap(), Vec::new());
    })
    .unwrap();
}
