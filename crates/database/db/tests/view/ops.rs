//! Which views a refresh touches, and which it refuses.
//!
//! The selector precedence itself is `schema::CollectionSelector`; these are the
//! refresh-specific rules layered on top of it.

use async_trait::async_trait;
use db::database::action::{ActionStartGate, ActionStartWait};
use db::is_refreshable_view;
use db::CollectionSelector;
use schema::CollectionVersion;
use schema::QuerySource;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use storage::corekv::{
    private::Sealed, RetryAttempt, RetryAttemptError, RetryAttemptValue, RetryOptions, Store, Txn,
};
use storage::RegolithStore;

/// The collection the views read.
const ORDERS_SDL: &str = "type Orders { total: Int }";

fn orders() -> CollectionVersion {
    query::parse_sdl(ORDERS_SDL).unwrap().remove(0)
}

/// A materialized view named `name` over `Orders`, built as `AddView` builds
/// one: its SDL, then the query it reads.
fn materialized(name: &str) -> CollectionVersion {
    let mut view = query::parse_sdl(&format!("type {name} {{ total: Int }}"))
        .unwrap()
        .remove(0);
    let select = query::parse_query_with_limits(
        "query { Orders { total } }",
        None,
        query::QueryLimits::default(),
    )
    .unwrap()
    .remove(0);
    view.query = Some(QuerySource::new(query::select_to_go_json(&select)));
    view
}

async fn open() -> Arc<db::DB<storage::RegolithStore>> {
    Arc::new(
        db::DB::open(storage::RegolithStore::in_memory().unwrap())
            .await
            .expect("open"),
    )
}

/// A database holding `Orders` and the materialized view `name` over it.
async fn with_view(name: &str) -> Arc<db::DB<storage::RegolithStore>> {
    let db = open().await;
    db.add_collection(&defra_core::RequestContext::ambient(), ORDERS_SDL)
        .await
        .expect("store the source");
    db.create_view_collections_as(
        &defra_core::RequestContext::ambient(),
        vec![materialized(name)],
        None,
        None,
    )
    .await
    .expect("store view");
    db
}

/// A store whose engine-retried transaction at `fail_at` commits, then answers
/// that the commit may not have landed.
struct LostCommitAnswer {
    inner: RegolithStore,
    remaining: AtomicUsize,
}

impl LostCommitAnswer {
    fn new() -> Self {
        Self {
            inner: RegolithStore::in_memory().unwrap(),
            remaining: AtomicUsize::new(0),
        }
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
        let should_fail = self
            .remaining
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                remaining.checked_sub(1)
            })
            .is_ok();
        let value = self.inner.transact_retry(options, attempt).await?;
        if should_fail {
            return Err(RetryAttemptError::Storage(
                storage::Error::CommitIndeterminate(Box::new(storage::Error::Other(
                    "the commit's answer was lost".into(),
                ))),
            ));
        }
        Ok(value)
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

struct ArmOnRefreshStart {
    store: Arc<LostCommitAnswer>,
    armed: std::sync::atomic::AtomicBool,
}

impl ActionStartGate for ArmOnRefreshStart {
    fn enter<'gate>(&'gate self, _: &'gate str, _: db::Action) -> ActionStartWait<'gate> {
        if self.armed.load(Ordering::SeqCst) {
            self.store.remaining.store(1, Ordering::SeqCst);
        }
        Box::pin(async {})
    }
}

/// Eligibility is separate from selection: a version has to be a materialized,
/// queryable view before any selector is consulted.
#[test]
fn only_materialized_views_are_refreshable() {
    assert!(is_refreshable_view(&materialized("OrdersView")));
    assert!(
        !is_refreshable_view(&orders()),
        "a plain collection is not a view"
    );

    let mut unmaterialized = materialized("OrdersView");
    unmaterialized.is_materialized = false;
    assert!(
        !is_refreshable_view(&unmaterialized),
        "an unmaterialized view has no cache to rebuild"
    );
}

/// Rust excludes embedded-only views where Go does not. That difference is
/// deliberate, because an embedded-only view cannot be queried, so this pins it
/// rather than leaving it to be read as an oversight.
#[test]
fn an_embedded_only_view_is_never_refreshed() {
    let mut embedded = materialized("OrdersView");
    embedded.is_embedded_only = true;
    assert!(!is_refreshable_view(&embedded));

    assert!(
        CollectionSelector::with_names(vec!["OrdersView".to_string()]).selects(&embedded),
        "the selector still matches it; eligibility is what excludes it"
    );
}

/// A selector that matches nothing is a caller mistake, not an empty refresh.
///
/// Go looks a version up directly and propagates not-found
/// (`internal/db/collection.go:211`), so a typo must not read as success. The
/// filter alone returned `Ok(())` over an empty list.
#[test]
fn an_unknown_version_id_is_an_error_not_a_silent_success() {
    workers::block_on(async {
        let db = open().await;

        let error = db
            .refresh_views(CollectionSelector {
                version_id: Some("bae-does-not-exist".to_string()),
                ..CollectionSelector::all()
            })
            .await
            .expect_err("an unknown version must be reported");

        assert!(
            error.to_string().contains("bae-does-not-exist"),
            "the error must name the version: {error}"
        );
    })
    .unwrap()
}

#[test]
fn a_name_precedes_an_unknown_version_id() {
    workers::block_on(async {
        let db = with_view("OrdersView").await;

        db.refresh_views(CollectionSelector {
            names: Some(vec!["OrdersView".to_string()]),
            version_id: Some("bae-does-not-exist".to_string()),
            ..CollectionSelector::all()
        })
        .await
        .expect("the version id only filters the active name candidate");
    })
    .unwrap()
}

#[test]
fn an_unknown_collection_id_is_an_error() {
    workers::block_on(async {
        let db = open().await;

        let error = db
            .refresh_views(CollectionSelector {
                collection_id: Some("no-such-collection".to_string()),
                ..CollectionSelector::all()
            })
            .await
            .expect_err("an unknown collection must be reported");

        assert!(error.to_string().contains("no-such-collection"), "{error}");
    })
    .unwrap()
}

#[test]
fn get_inactive_is_allowed_when_no_inactive_view_is_selected() {
    workers::block_on(async {
        let db = open().await;

        db.refresh_views(CollectionSelector {
            get_inactive: true,
            ..CollectionSelector::all()
        })
        .await
        .expect("including inactive candidates must not fail an active-only selection");
    })
    .unwrap()
}

/// Refusing beats corrupting. `build_view_cache` resolves against the active
/// schemas and matches by name, so refreshing an actually inactive version
/// would clear the shared cache and rebuild it from the active definition.
#[test]
fn refreshing_a_selected_inactive_view_is_refused() {
    workers::block_on(async {
        // A patch makes a second version active and leaves the first inactive.
        let db = std::sync::Arc::new(with_view("InactiveView").await);
        db.patch_collection(
            &defra_core::RequestContext::default(),
            r#"[{"op":"add","path":"/InactiveView/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
            None,
        )
        .await
        .expect("patch the view");

        let error = db
            .refresh_views(CollectionSelector {
                get_inactive: true,
                ..CollectionSelector::all()
            })
            .await
            .expect_err("inactive selection must be refused, not silently wrong");

        assert!(
            error.to_string().contains("not supported"),
            "the refusal must say why: {error}"
        );
    })
    .unwrap()
}

#[test]
fn refresh_registration_failure_preserves_previous_action() {
    workers::block_on(async {
        let db = with_view("FirstView").await;
        let context = defra_core::RequestContext::ambient();
        db.create_view_collections_as(&context, vec![materialized("SecondView")], None, None)
            .await
            .unwrap();
        let ids: Vec<_> = db
            .get_collections_as(&context, &CollectionSelector::all())
            .await
            .unwrap()
            .into_iter()
            .filter(is_refreshable_view)
            .map(|view| view.collection_id)
            .collect();
        assert_eq!(ids.len(), 2);

        // Try both claim orders so one refresh reaches the held claim second.
        let refresh = db::Action::REFRESH_DATASTORE;
        for (previous, busy) in [(&ids[0], &ids[1]), (&ids[1], &ids[0])] {
            let action = db.register_action(previous, refresh).await.unwrap();
            db.fail_action(action, "previous error").await.unwrap();
            let held = db.register_action(busy, refresh).await.unwrap();

            let error = db
                .refresh_views(CollectionSelector::all())
                .await
                .unwrap_err();
            assert!(matches!(error, db::Error::ActionInProgress { .. }));
            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 2);
            let record = actions
                .iter()
                .find(|action| &action.collection_id == previous)
                .unwrap();
            assert_eq!(record.status, db::ActionStatus::ERRORED);
            assert_eq!(record.reason, "previous error");
            db.complete_action(held).await.unwrap();
        }
    })
    .unwrap();
}

async fn add_materialized_orders_view(db: &Arc<db::DB<LostCommitAnswer>>) {
    db.add_collection(&defra_core::RequestContext::ambient(), ORDERS_SDL)
        .await
        .expect("store the source");
    let registry = db::DbTransactionRegistry::new(Arc::clone(db));
    registry
        .add_view(
            &defra_core::RequestContext::ambient(),
            "Orders { total }",
            "type OrdersView @materialized(if: true) { total: Int }",
            None,
            Default::default(),
        )
        .await
        .expect("store view");
}

#[test]
fn an_indeterminate_action_start_leaves_no_in_progress_record() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new());
        let db = Arc::new(db::DB::open_from_arc(store.clone()).await.unwrap());
        add_materialized_orders_view(&db).await;
        store.remaining.store(1, Ordering::SeqCst);

        let error = db
            .refresh_views(CollectionSelector::all())
            .await
            .expect_err("the start commit's answer was lost");

        assert!(error.to_string().contains("answer was lost"), "{error}");
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].status, db::ActionStatus::ERRORED);
    })
    .unwrap();
}

#[test]
fn an_indeterminate_refresh_commit_does_not_create_an_errored_action() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new());
        let gate = Arc::new(ArmOnRefreshStart {
            store: store.clone(),
            armed: std::sync::atomic::AtomicBool::new(false),
        });
        let db = Arc::new(
            db::DB::open_from_arc_with_options(
                store.clone(),
                db::DbOptions::default().with_action_start_gate(gate.clone()),
            )
            .await
            .unwrap(),
        );
        add_materialized_orders_view(&db).await;
        gate.armed.store(true, Ordering::SeqCst);

        let error = db
            .refresh_views(CollectionSelector::all())
            .await
            .expect_err("the refresh commit's answer was lost");

        assert!(error.to_string().contains("answer was lost"), "{error}");
        assert_eq!(
            db.list_actions().await.unwrap(),
            Vec::new(),
            "an indeterminate refresh commit must not be turned into an error"
        );
    })
    .unwrap();
}
