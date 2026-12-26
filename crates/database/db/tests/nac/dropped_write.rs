//! A NAC write whose future is dropped after its commit, before it refreshes
//! the edge snapshot, must not leave the edge answering from the snapshot taken
//! before the write.

use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;

use acp::nac::NodePermission;
use acp::{PersistentZanzibarStore, Policy, Relationship, Subject};
use db::{NacConfig, NacManager};
use identity::Did;
use storage::RegolithStore;
use zanzibar::error::Result;
use zanzibar::store::{ScopeAttempt, ScopeOutcome, ZanzibarScope, ZanzibarStore};
use zanzibar::types::ObjectRef;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const STRANGER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";

/// A NAC store whose reads outside a scope never finish once a write that
/// started after `armed` has committed, until `stalled` is cleared: the
/// manager's reload after that commit is where its caller drops it.
struct StallingReloadStore {
    inner: Arc<dyn ZanzibarStore>,
    armed: Arc<AtomicBool>,
    stalled: Arc<AtomicBool>,
    /// Stall already where the committed write would return to the manager.
    before_return: bool,
}

impl StallingReloadStore {
    fn new() -> Self {
        Self {
            inner: Arc::new(PersistentZanzibarStore::from_store(Arc::new(
                RegolithStore::in_memory().unwrap(),
            ))),
            armed: Arc::new(AtomicBool::new(false)),
            stalled: Arc::new(AtomicBool::new(false)),
            before_return: false,
        }
    }

    async fn stall(&self) {
        if self.stalled.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
    }
}

/// A scope whose commit lands and never returns.
struct StallingScope {
    inner: Box<dyn ZanzibarScope>,
    stalled: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl ZanzibarScope for StallingScope {
    fn store(&self) -> Arc<dyn ZanzibarStore> {
        self.inner.store()
    }

    async fn commit(self: Box<Self>) -> Result<()> {
        self.inner.commit().await?;
        self.stalled.store(true, Ordering::SeqCst);
        std::future::pending().await
    }
}

#[async_trait::async_trait]
impl ZanzibarStore for StallingReloadStore {
    fn supports_transactions(&self) -> bool {
        self.inner.supports_transactions()
    }

    async fn begin_scope(&self, readonly: bool) -> Result<Option<Box<dyn ZanzibarScope>>> {
        let scope = self.inner.begin_scope(readonly).await?;
        if !self.before_return || !self.armed.load(Ordering::SeqCst) {
            return Ok(scope);
        }
        Ok(scope.map(|inner| {
            let stalled = self.stalled.clone();
            Box::new(StallingScope { inner, stalled }) as Box<dyn ZanzibarScope>
        }))
    }

    async fn transact(
        &self,
        max_attempts: u32,
        attempt: ScopeAttempt,
    ) -> Result<Option<ScopeOutcome>> {
        let outcome = self.inner.transact(max_attempts, attempt).await?;
        if self.armed.load(Ordering::SeqCst) {
            self.stalled.store(true, Ordering::SeqCst);
            if self.before_return {
                std::future::pending::<()>().await;
            }
        }
        Ok(outcome)
    }

    async fn store_policy(&self, policy: &Policy) -> Result<()> {
        self.inner.store_policy(policy).await
    }

    async fn replace_policy(&self, policy: &Policy) -> Result<bool> {
        self.inner.replace_policy(policy).await
    }

    async fn get_policy(&self, policy_id: &str) -> Result<Option<Policy>> {
        self.stall().await;
        self.inner.get_policy(policy_id).await
    }

    async fn has_policy(&self, policy_id: &str) -> Result<bool> {
        self.stall().await;
        self.inner.has_policy(policy_id).await
    }

    async fn list_policies(&self) -> Result<Vec<Policy>> {
        self.inner.list_policies().await
    }

    async fn next_policy_counter(&self) -> Result<u64> {
        self.inner.next_policy_counter().await
    }

    async fn delete_policy(&self, policy_id: &str) -> Result<bool> {
        self.inner.delete_policy(policy_id).await
    }

    async fn store_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        self.inner.store_relationship(policy_id, rel).await
    }

    async fn delete_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<bool> {
        self.inner.delete_relationship(policy_id, rel).await
    }

    async fn has_relationship(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<bool> {
        self.stall().await;
        self.inner
            .has_relationship(policy_id, resource, object_id, relation, subject)
            .await
    }

    async fn check_permission_direct(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Did,
    ) -> Result<bool> {
        self.stall().await;
        self.inner
            .check_permission_direct(policy_id, resource, object_id, relation, subject)
            .await
    }

    async fn get_relation_subjects(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<Subject>> {
        self.stall().await;
        self.inner
            .get_relation_subjects(policy_id, resource, object_id, relation)
            .await
    }

    async fn get_relation_targets(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<ObjectRef>> {
        self.stall().await;
        self.inner
            .get_relation_targets(policy_id, resource, object_id, relation)
            .await
    }

    async fn delete_object_relationships(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> Result<()> {
        self.inner
            .delete_object_relationships(policy_id, resource, object_id)
            .await
    }
    async fn objects_with_relation_subject(
        &self,
        policy_id: &str,
        resource: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<Vec<String>> {
        self.inner
            .objects_with_relation_subject(policy_id, resource, relation, subject)
            .await
    }
}

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

/// Poll `write` until its commit is durable and it waits on the reload after
/// it, then drop it there, as a caller that gives up on it would.
async fn drop_after_commit<W>(write: W, stalled: &AtomicBool)
where
    W: Future,
{
    let mut write = pin!(write);
    std::future::poll_fn(|cx| {
        if write.as_mut().poll(cx).is_ready() {
            panic!("the write finished; the store never stalled its reload");
        }
        match stalled.load(Ordering::SeqCst) {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    })
    .await;
}

#[test]
fn a_revoke_dropped_after_its_commit_still_checks_the_edge() {
    workers::block_on(async {
        let store = Arc::new(StallingReloadStore::new());
        let armed = store.armed.clone();
        let stalled = store.stalled.clone();
        let nac = NacManager::new(store, NacConfig::new());
        nac.initialize(None).await.unwrap();
        nac.enable(&did(OWNER)).await.unwrap();
        nac.add_permission_grant(&did(OWNER), &did(STRANGER), NodePermission::DacBypass)
            .await
            .unwrap();
        assert!(
            nac.check_permission(&did(STRANGER), NodePermission::DacBypass)
                .await
                .unwrap(),
            "the grant is in place before the revoke"
        );

        armed.store(true, Ordering::SeqCst);
        drop_after_commit(
            nac.remove_permission_grant(&did(OWNER), &did(STRANGER), NodePermission::DacBypass),
            &stalled,
        )
        .await;
        armed.store(false, Ordering::SeqCst);
        stalled.store(false, Ordering::SeqCst);

        let allowed = nac
            .check_permission(&did(STRANGER), NodePermission::DacBypass)
            .await
            .unwrap();
        assert!(
            !allowed,
            "the revoke committed, so the stranger must not pass the edge on the snapshot from before it"
        );
    })
    .unwrap()
}

/// A stream that opens between the news of a disable and the snapshot built
/// after it must see it, or nothing would ever end that stream.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn whoever_looks_after_the_news_of_a_disable_sees_it() {
    workers::block_on(async {
        let store = Arc::new(StallingReloadStore::new());
        let armed = store.armed.clone();
        let nac = NacManager::new(store, NacConfig::new());
        nac.initialize(None).await.unwrap();
        nac.enable(&did(OWNER)).await.unwrap();
        let watch = nac.watch().unwrap();
        let owner = owner();

        armed.store(true, Ordering::SeqCst);
        let mut disable = pin!(nac.disable_as(&owner));
        std::future::poll_fn(|cx| {
            assert!(
                disable.as_mut().poll(cx).is_pending(),
                "the store stalls the reload"
            );
            match watch.listener().off_count() {
                0 => Poll::Pending,
                _ => Poll::Ready(()),
            }
        })
        .await;

        let decided = nac
            .decide_while_enabled(&did(OWNER), &[NodePermission::DocumentRead])
            .await
            .unwrap();
        assert!(decided.is_none(), "{decided:?}");
    })
    .unwrap()
}

fn owner() -> db::NacCaller {
    db::NacCaller {
        identity: Some(did(OWNER)),
        ..Default::default()
    }
}

/// A change a test makes to a manager.
trait Changes<Changing>: FnOnce(Arc<NacManager>) -> Changing {}

impl<Change, Changing> Changes<Changing> for Change where Change: FnOnce(Arc<NacManager>) -> Changing
{}

/// A caller that gives up on a change after its commit does not take the news
/// with it: whoever listens still learns that node access control went off.
async fn told_although_dropped<Change, Changing>(change: Change)
where
    Change: Changes<Changing>,
    Changing: Future,
{
    let store = Arc::new(StallingReloadStore {
        before_return: true,
        ..StallingReloadStore::new()
    });
    let (armed, stalled) = (store.armed.clone(), store.stalled.clone());
    let nac = Arc::new(NacManager::new(store, NacConfig::new().with_dev_mode()));
    nac.initialize(None).await.unwrap();
    nac.enable(&did(OWNER)).await.unwrap();
    let watch = nac.watch().unwrap();
    let mut listener = watch.listener();
    let opened_at = listener.off_count();

    armed.store(true, Ordering::SeqCst);
    drop_after_commit(change(nac), &stalled).await;

    assert_eq!(watch.listener().off_count(), opened_at + 1);
    let mut woken = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(pin!(&mut listener).poll(&mut woken).is_ready());
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_disable_dropped_after_its_commit_is_still_told() {
    workers::block_on(told_although_dropped(|nac| async move {
        nac.disable_as(&owner()).await.unwrap();
    }))
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_purge_dropped_after_its_commit_is_still_told() {
    workers::block_on(told_although_dropped(|nac| async move {
        nac.purge(&did(OWNER)).await.unwrap();
    }))
    .unwrap()
}

/// Notes which edge snapshot was published when it is woken.
struct SnapshotAtWake {
    nac: Arc<NacManager>,
    generation: std::sync::atomic::AtomicU64,
}

impl std::task::Wake for SnapshotAtWake {
    fn wake(self: Arc<Self>) {
        self.generation
            .store(self.nac.edge_generation(), Ordering::SeqCst);
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn the_old_snapshot_is_gone_before_anyone_is_told() {
    workers::block_on(async {
        let nac = Arc::new(NacManager::new(
            Arc::new(StallingReloadStore::new()),
            NacConfig::new(),
        ));
        nac.initialize(None).await.unwrap();
        nac.enable(&did(OWNER)).await.unwrap();
        let before = nac.edge_generation();
        let probe = Arc::new(SnapshotAtWake {
            nac: nac.clone(),
            generation: 0.into(),
        });
        let watch = nac.watch().unwrap();
        let mut listener = pin!(watch.listener());
        let waker = std::task::Waker::from(probe.clone());
        let mut context = std::task::Context::from_waker(&waker);
        assert!(listener.as_mut().poll(&mut context).is_pending());

        let went_off = watch.listener().off_count();
        nac.disable_as(&owner()).await.unwrap();
        assert_eq!(watch.listener().off_count(), went_off + 1, "told once");

        let woken_at = probe.generation.load(Ordering::SeqCst);
        assert!(woken_at > before, "woken at {woken_at}, not after {before}");
    })
    .unwrap()
}
