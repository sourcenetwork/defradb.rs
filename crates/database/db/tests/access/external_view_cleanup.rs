//! What an AddView that gives up undoes at an external provider: the objects
//! it registered and no other, and nothing while its commit may have landed.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use acp::DocumentACP;
use async_trait::async_trait;
use datastore::{NamespaceView, SharedTxn};
use db::{DbTransactionRegistry, DB};
use defra_core::RequestContext;
use futures::FutureExt as _;
use storage::corekv::{
    private::Sealed, IterOptions, RetryAttempt, RetryAttemptError, RetryAttemptValue, RetryOptions,
    Store, Txn,
};
use storage::keys::systemstore::ViewAcpCleanupKey;
use storage::namespace::Namespace;
use storage::RegolithStore;

use super::external_registration::{alice, gate, node, RemoteAcp};

const TWO_VIEWS: &str = r#"
    type FirstView @branchable @policy(id: "remote-policy", resource: "users") { name: String }
    type SecondView @branchable @policy(id: "remote-policy", resource: "users") { name: String }
"#;

const ONE_VIEW: &str =
    r#"type UserView @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

/// Not materialized, so it claims no refresh action a twin would wait on.
const LIVE_VIEW: &str = r#"type UserView @materialized(if: false) @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

fn as_alice() -> RequestContext {
    RequestContext::default().with_identity(Some(alice().to_string()))
}

async fn add_view(
    registry: &DbTransactionRegistry<impl Store + 'static>,
    sdl: &str,
) -> Result<Vec<schema::CollectionVersion>, db::Error> {
    registry
        .add_view(&as_alice(), "Users { name }", sdl, None, Default::default())
        .await
}

/// The collection IDs `sdl`'s views get, read from a node of their own.
async fn view_ids(sdl: &str) -> Vec<String> {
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

async fn cleanup_records(store: &RegolithStore) -> usize {
    let txn = SharedTxn::new(
        store.new_txn(true).await.unwrap(),
        storage::Crdts::default(),
    );
    let systemstore = NamespaceView::new(txn, Namespace::Systemstore);
    let mut iter = systemstore
        .iterator(IterOptions::default().with_prefix(ViewAcpCleanupKey::prefix()))
        .await
        .unwrap();
    let mut records = 0;
    while iter.next().await.unwrap().is_some() {
        records += 1;
    }
    iter.close().await.unwrap();
    records
}

/// A provider that registers the first view and refuses the second leaves
/// nothing registered once the AddView fails.
#[test]
fn a_view_list_refused_part_way_undoes_the_registrations_before_it() {
    workers::block_on(async {
        let ids = view_ids(TWO_VIEWS).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        remote.archives.store(true, Ordering::SeqCst);
        remote.refuse_object(&ids[1]);
        let node = node(store.clone(), gate(&remote, store), true).await;

        let error = add_view(&node.registry, TWO_VIEWS).await.unwrap_err();

        assert!(error.to_string().contains("refuses"), "{error}");
        assert_eq!(
            remote.registrations.load(Ordering::SeqCst),
            1,
            "the provider never applied the first registration"
        );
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

/// A twin AddView of a live view from the same creator that commits while this one waits
/// on its registration adopts the object this one registered: when this one
/// then fails on the twin's definition, the object stays the twin's.
#[test]
fn a_losing_add_view_keeps_the_object_its_committed_twin_uses() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let node = node(store.clone(), gate(&remote, store), true).await;
        let twin = Arc::downgrade(&node.registry);
        let ran = Arc::new(AtomicBool::new(false));
        let twin_ran = Arc::clone(&ran);
        remote.on_registration(Arc::new(move || {
            if twin_ran.swap(true, Ordering::SeqCst) {
                return;
            }
            let Some(twin) = twin.upgrade() else {
                return;
            };
            std::thread::spawn(move || {
                workers::block_on(async move { add_view(&twin, LIVE_VIEW).await.unwrap() })
                    .unwrap();
            })
            .join()
            .unwrap();
        }));

        let first = add_view(&node.registry, LIVE_VIEW)
            .await
            .expect_err("the first AddView must lose to the twin");

        assert!(ran.load(Ordering::SeqCst), "the twin never ran");
        assert!(first.to_string().contains("already exists"), "{first}");
        let view = node
            .db
            .get_collection("UserView")
            .unwrap()
            .expect("the twin's view");
        assert_eq!(
            remote.owner(&view.schema().collection_id),
            Some(alice()),
            "the committed view lost its registration"
        );
    })
    .unwrap();
}

/// A store whose next retried transaction, once armed, commits and then
/// answers that its commit may not have landed.
struct LostCommitAnswer {
    inner: RegolithStore,
    armed: AtomicBool,
}

/// A store that holds the next armed retry attempt before it starts, so a
/// test can drop the AddView after its registrations and before its commit.
struct HeldAttempt {
    inner: RegolithStore,
    armed: AtomicBool,
    entered: regolith::sync::Event,
    release: regolith::sync::Event,
}

impl Sealed for HeldAttempt {}

#[async_trait]
impl Store for HeldAttempt {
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
        if self.armed.swap(false, Ordering::SeqCst) {
            self.entered.set();
            self.release.wait().await;
        }
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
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
        let value = self.inner.transact_retry(options, attempt).await?;
        if self.armed.swap(false, Ordering::SeqCst) {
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

/// An AddView whose commit landed but whose answer was lost keeps the ACP
/// object its committed view depends on, and fails no refresh action.
#[test]
fn an_add_view_whose_commit_is_unknown_keeps_its_registration() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer {
            inner: RegolithStore::in_memory().unwrap(),
            armed: AtomicBool::new(false),
        });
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

        let error = add_view(&registry, ONE_VIEW).await.unwrap_err();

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

/// Dropping an AddView after it registered its ACP object and before its
/// commit starts unregisters that object in the background.
#[test]
fn a_dropped_add_view_unregisters_the_object_it_has_not_committed() {
    workers::block_on(async {
        let ids = view_ids(ONE_VIEW).await;
        let store = Arc::new(HeldAttempt {
            inner: RegolithStore::in_memory().unwrap(),
            armed: AtomicBool::new(false),
            entered: regolith::sync::Event::new(),
            release: regolith::sync::Event::new(),
        });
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

        let add = add_view(&registry, ONE_VIEW);
        let entered = store.entered.wait();
        let completed = workers::timeout(Duration::from_secs(5), async {
            futures::select! {
                _ = entered.fuse() => None,
                result = add.fuse() => Some(result),
            }
        })
        .await
        .expect("the AddView never reached its held commit");
        assert!(
            completed.is_none(),
            "the AddView committed before it was dropped"
        );
        assert_eq!(remote.owner(&ids[0]), Some(alice()));

        workers::timeout(Duration::from_secs(5), async {
            loop {
                if remote.owner(&ids[0]).is_none() {
                    break;
                }
                workers::yield_now().await;
            }
        })
        .await
        .expect("the dropped AddView kept its ACP registration");
        assert_eq!(remote.registered_objects(), 0);
        assert_eq!(
            db.list_actions().await.unwrap(),
            Vec::new(),
            "a dropped AddView left refresh actions behind"
        );
    })
    .unwrap();
}

/// A cleanup whose provider is still down when the drop's own settle runs
/// stays durable, and runs when the provider is available again: the record
/// and the registration survive the failed attempt, and only the owed-work
/// sweep clears them.
#[test]
fn a_dropped_add_view_cleanup_resumes_after_provider_recovery() {
    workers::block_on(async {
        let ids = view_ids(ONE_VIEW).await;
        let store = Arc::new(HeldAttempt {
            inner: RegolithStore::in_memory().unwrap(),
            armed: AtomicBool::new(false),
            entered: regolith::sync::Event::new(),
            release: regolith::sync::Event::new(),
        });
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
        remote.on_registration(Arc::new(move || {
            arm.armed.store(true, Ordering::SeqCst);
        }));

        let mut add = Box::pin(add_view(&registry, ONE_VIEW));
        let entered = store.entered.wait();
        let completed = workers::timeout(Duration::from_secs(5), async {
            futures::select! {
                _ = entered.fuse() => None,
                _ = add.as_mut().fuse() => Some(()),
            }
        })
        .await
        .expect("the AddView never reached its held commit");
        assert!(
            completed.is_none(),
            "the AddView committed before it was dropped"
        );
        assert_eq!(remote.owner(&ids[0]), Some(alice()));

        // The drop's own settle must actually fail: the provider goes down
        // before the cleanup record can be settled, so the drop task reaches
        // it and is refused.
        let attempts_before = remote.unregister_attempts.load(Ordering::SeqCst);
        remote.down.store(true, Ordering::SeqCst);
        drop(add);

        workers::timeout(Duration::from_secs(5), async {
            loop {
                if remote.unregister_attempts.load(Ordering::SeqCst) > attempts_before {
                    break;
                }
                workers::yield_now().await;
            }
        })
        .await
        .expect("the dropped AddView never attempted its cleanup");

        assert_eq!(
            remote.owner(&ids[0]),
            Some(alice()),
            "a provider outage discarded the registration"
        );
        assert_eq!(
            cleanup_records(&store.inner).await,
            1,
            "a provider outage discarded the durable cleanup record"
        );

        // No owed-work sweep has run yet, so the failed attempt has cleared
        // nothing and the record is still owed with its object registered.
        assert_eq!(
            remote.owner(&ids[0]),
            Some(alice()),
            "a failed attempt cleared the registration"
        );

        remote.down.store(false, Ordering::SeqCst);
        let task = Arc::clone(&db).start_owed_work();
        workers::timeout(Duration::from_secs(5), async {
            loop {
                if remote.owner(&ids[0]).is_none() && cleanup_records(&store.inner).await == 0 {
                    break;
                }
                workers::yield_now().await;
            }
        })
        .await
        .expect("the owed-work sweep did not resume the durable cleanup");
        task.abort();
        assert_eq!(remote.registered_objects(), 0);
        assert_eq!(db.list_actions().await.unwrap(), Vec::new());
    })
    .unwrap()
}

/// Sets its event once the task it was handed is woken.
struct WakeEvent(regolith::sync::Event);

impl std::task::Wake for WakeEvent {
    fn wake(self: Arc<Self>) {
        self.0.set();
    }
}

/// Dropping an AddView after its registration has answered and before it
/// reads the answer still unregisters the object: the registration keeps the
/// objects until the AddView has taken them, so an answer nobody reads leaves
/// them to the registration's own cleanup.
#[test]
fn an_add_view_dropped_before_it_reads_its_registration_unregisters_the_object() {
    workers::block_on(async {
        let ids = view_ids(LIVE_VIEW).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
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
        // The registration lands and then holds its task, so its answer cannot
        // reach the AddView until the test lets it go.
        let registered = Arc::new(regolith::sync::Event::new());
        let release = Arc::new(regolith::sync::Event::new());
        let (landed, released) = (Arc::clone(&registered), Arc::clone(&release));
        remote.on_registration(Arc::new(move || {
            landed.set();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !released.is_set() && Instant::now() < deadline {
                std::thread::yield_now();
            }
        }));

        // Drive the AddView by hand until its registration has landed. The
        // held task has not answered, so the AddView is parked on the answer.
        let mut add = Box::pin(add_view(&registry, LIVE_VIEW));
        workers::timeout(Duration::from_secs(5), async {
            while !registered.is_set() {
                let woken = Arc::new(WakeEvent(regolith::sync::Event::new()));
                let waker = Waker::from(Arc::clone(&woken));
                if let Poll::Ready(result) = add.as_mut().poll(&mut Context::from_waker(&waker)) {
                    panic!("the AddView ended before its registration landed: {result:?}");
                }
                futures::select! {
                    _ = woken.0.wait().fuse() => {}
                    _ = registered.wait().fuse() => {}
                }
            }
        })
        .await
        .expect("the AddView never reached its provider registration");
        let answered = Arc::new(WakeEvent(regolith::sync::Event::new()));
        let waker = Waker::from(Arc::clone(&answered));
        assert!(
            add.as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending(),
            "the AddView went on before its held registration answered"
        );
        assert_eq!(remote.owner(&ids[0]), Some(alice()));

        // The answer is sent, which wakes the AddView, and the AddView goes
        // away without reading it.
        release.set();
        workers::timeout(Duration::from_secs(5), answered.0.wait())
            .await
            .expect("the registration never answered the AddView");
        drop(add);

        let task = Arc::clone(&db).start_owed_work();
        workers::timeout(Duration::from_secs(5), async {
            loop {
                if remote.owner(&ids[0]).is_none() && cleanup_records(&store).await == 0 {
                    break;
                }
                workers::yield_now().await;
            }
        })
        .await
        .expect("the dropped AddView kept the ACP registration its unread answer carried");
        task.abort();
        assert_eq!(remote.registered_objects(), 0);
        assert!(db.get_collection("UserView").unwrap().is_none());
    })
    .unwrap()
}

/// A materialized view, whose build announces a refresh action before the
/// ACP registration and the commit.
const MATERIALIZED_VIEW: &str = r#"type UserView @materialized(if: true) @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

/// A gate that holds the first action it is shown until the test releases it,
/// and says whether it was reached.
struct GateOnRefreshStart {
    entered: regolith::sync::Event,
    release: regolith::sync::Event,
}

impl db::database::action::ActionStartGate for GateOnRefreshStart {
    fn enter<'gate>(
        &'gate self,
        _: &'gate str,
        _: defra_core::Action,
    ) -> db::database::action::ActionStartWait<'gate> {
        self.entered.set();
        Box::pin(self.release.wait())
    }
}

/// Dropping an AddView while it waits at the action-start gate still clears the
/// refresh action it announced: the guard owns the leases before the gate, so
/// no IN_PROGRESS record outlives the request.
#[test]
fn a_dropped_add_view_at_the_action_start_gate_clears_its_refresh_action() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let acp: Arc<dyn DocumentACP> =
            Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store.clone()));
        let gate = Arc::new(GateOnRefreshStart {
            entered: regolith::sync::Event::new(),
            release: regolith::sync::Event::new(),
        });
        let db = Arc::new(
            DB::open_from_arc_with_options(
                store.clone(),
                db::DbOptions::default().with_action_start_gate(gate.clone()),
            )
            .await
            .unwrap(),
        );
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(acp);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));

        let mut add = Box::pin(add_view(&registry, MATERIALIZED_VIEW));
        let entered = gate.entered.wait();
        let completed = workers::timeout(Duration::from_secs(5), async {
            futures::select! {
                _ = entered.fuse() => None,
                result = add.as_mut().fuse() => Some(result),
            }
        })
        .await
        .expect("the AddView never reached the action-start gate");
        assert!(
            completed.is_none(),
            "the AddView finished before it was dropped at the gate"
        );
        assert_eq!(
            db.list_actions().await.unwrap().len(),
            1,
            "the refresh action is not visible while the gate holds it"
        );

        drop(add);

        workers::timeout(Duration::from_secs(5), async {
            loop {
                if db.list_actions().await.unwrap().is_empty() {
                    break;
                }
                workers::yield_now().await;
            }
        })
        .await
        .expect("a dropped AddView at the gate left its refresh action behind");
        assert_eq!(
            remote.registered_objects(),
            0,
            "a request dropped at the gate registered an ACP object"
        );
        assert!(db.get_collection("UserView").unwrap().is_none());
    })
    .unwrap()
}

/// The delegation a node acts under for the view's creator. It is the only
/// authority the node has: it holds no key for the creator.
const DELEGATION: &str = "delegation-for-alice";

fn as_delegated_alice() -> RequestContext {
    RequestContext::default()
        .with_identity(Some(alice().to_string()))
        .with_request_delegation(alice().to_string(), DELEGATION.to_owned())
}

/// A delegated AddView whose immediate cleanup cannot reach the provider
/// keeps the delegation it registered with, so the owed-work sweep does the
/// cleanup later with valid authority, and a restarted node does too. The
/// node holds no key for the creator: without the record's authority every
/// attempt presents nothing and the provider never archives the object.
#[test]
fn a_delegated_add_views_cleanup_keeps_its_authority_across_a_retry_and_a_restart() {
    workers::block_on(async {
        let ids = view_ids(ONE_VIEW).await;
        let store = Arc::new(HeldAttempt {
            inner: RegolithStore::in_memory().unwrap(),
            armed: AtomicBool::new(false),
            entered: regolith::sync::Event::new(),
            release: regolith::sync::Event::new(),
        });
        let remote = RemoteAcp::new();
        remote.credentials.store(true, Ordering::SeqCst);
        remote.carry_delegation(&alice(), DELEGATION);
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
        remote.on_registration(Arc::new(move || {
            arm.armed.store(true, Ordering::SeqCst);
        }));

        let delegated = as_delegated_alice();
        let mut add = Box::pin(registry.add_view(
            &delegated,
            "Users { name }",
            ONE_VIEW,
            None,
            Default::default(),
        ));
        let entered = store.entered.wait();
        let completed = workers::timeout(Duration::from_secs(5), async {
            futures::select! {
                _ = entered.fuse() => None,
                _ = add.as_mut().fuse() => Some(()),
            }
        })
        .await
        .expect("the AddView never reached its held commit");
        assert!(
            completed.is_none(),
            "the AddView committed before it was dropped"
        );
        assert_eq!(remote.owner(&ids[0]), Some(alice()));

        // The drop's own settle fails: the provider is down before it runs.
        let attempts_before = remote.unregister_attempts.load(Ordering::SeqCst);
        remote.down.store(true, Ordering::SeqCst);
        drop(add);
        workers::timeout(Duration::from_secs(5), async {
            loop {
                if remote.unregister_attempts.load(Ordering::SeqCst) > attempts_before {
                    break;
                }
                workers::yield_now().await;
            }
        })
        .await
        .expect("the dropped AddView never attempted its cleanup");
        assert_eq!(remote.owner(&ids[0]), Some(alice()));
        assert_eq!(cleanup_records(&store.inner).await, 1);

        // The provider returns, and the request that carried the delegation
        // is long gone: only the record can still carry authority.
        remote.down.store(false, Ordering::SeqCst);
        remote.forget_delegation(&alice());
        let task = Arc::clone(&db).start_owed_work();
        workers::timeout(Duration::from_secs(5), async {
            loop {
                if remote.owner(&ids[0]).is_none() && cleanup_records(&store.inner).await == 0 {
                    break;
                }
                workers::yield_now().await;
            }
        })
        .await
        .expect("the owed-work sweep did not settle the delegated cleanup");
        task.abort();
        let bearers: Vec<_> = std::iter::from_fn(|| remote.unregister_bearers.pop()).collect();
        assert!(
            bearers
                .iter()
                .any(|bearer| bearer.as_deref() == Some(DELEGATION)),
            "no cleanup attempt presented the recorded delegation: {bearers:?}"
        );
    })
    .unwrap()
}
