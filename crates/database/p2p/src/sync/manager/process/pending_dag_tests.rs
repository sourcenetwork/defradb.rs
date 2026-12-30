use super::*;
use std::sync::Arc;
use std::time::Duration;

use blockstore::DefraBlockstore;
use defra_core::{Block as DefraBlock, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload};
use multihash_codetable::{Code, MultihashDigest};
use storage::RegolithStore;

use crate::sync::manager::DEFAULT_MAX_PENDING_DAGS;
use crate::sync::{PeerStateTracker, SyncConfig};
use rapidhash::{HashSetExt, RapidHashSet};

#[path = "../../../../tests/unit/acked_pending_ttl.rs"]
mod acked_pending_ttl;
#[path = "../../../../tests/unit/durable_only_ack.rs"]
mod durable_only_ack;
#[path = "../../../../tests/unit/durable_only_repush.rs"]
mod durable_only_repush;
#[path = "../../../../tests/unit/sibling_durable_repush.rs"]
mod sibling_durable_repush;

#[path = "../../../../tests/unit/estimators_observe_only.rs"]
mod estimators_observe_only;

#[path = "../../../../tests/unit/durable_share.rs"]
mod durable_share;
#[path = "../../../../tests/unit/resync_waiting_root.rs"]
mod resync_waiting_root;

fn test_cid(label: usize) -> Cid {
    Cid::new_v1(
        0x55,
        Code::Sha2_256.digest(format!("cid-{label}").as_bytes()),
    )
}

fn test_manager_with_config(config: SyncConfig) -> SyncManager {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, config);
    manager
}

fn test_manager() -> SyncManager {
    test_manager_with_config(SyncConfig::default())
}

fn pending_dag_from(doc_id: &str, source_peer: Option<&str>, inserted_at: Instant) -> PendingDag {
    PendingDag {
        doc_id: doc_id.to_string(),
        collection_id: "collection".to_string(),
        head_priority: None,
        creator: "creator".to_string(),
        missing: RapidHashSet::new(),
        omitted_links: false,
        source_peer: source_peer.map(str::to_owned),
        alternate_providers: Vec::new(),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        is_recovery_registered: false,
        inserted_at,
        attempts: 0,
        fetch_failures: 0,
        last_fetch_error: None,
        next_retry_at: crate::rt::time::Instant::now(),
        key_arrival_pending: false,
        dispatches: 0,
        incomplete_attempts: 0,
        merge_continuation: false,
        storage_blocker: None,
        origin: crate::sync::manager::pending::PendingOrigin::Push,
        estimates: crate::sync::arbitration::RootEstimates::default(),
    }
}

fn pending_dag(doc_id: &str, inserted_at: Instant) -> PendingDag {
    let mut dag = pending_dag_from(doc_id, Some("peer"), inserted_at);
    dag.is_recovery_registered = true;
    dag
}

#[test]
fn linked_dag_providers_require_positive_missing_cid_evidence() {
    let manager = test_manager();
    let root = test_cid(800);
    let missing = test_cid(801);

    manager.peer_state.peer_connected("root-only");
    manager.peer_state.peer_has_cid("root-only", root);
    manager.peer_state.peer_connected("connected-only");
    manager.peer_state.peer_connected("descendant-provider");
    manager
        .peer_state
        .peer_has_cid("descendant-provider", missing);

    assert_eq!(
        manager.get_providers_for_cids(&[missing]),
        vec!["descendant-provider".to_string()],
        "root possession and connectivity alone must not advertise linked-DAG availability"
    );
}

#[nuclei::test]
async fn storage_release_wakes_only_contended_roots_without_resetting_backoff() {
    use futures::FutureExt;
    let manager = test_manager();
    let root = test_cid(910);
    let other = test_cid(911);
    let blocker = test_cid(912);
    let now = crate::rt::time::Instant::now();
    for cid in [root, other] {
        let mut dag = pending_dag("storage", Instant::now());
        dag.next_retry_at = now;
        manager.insert_pending_dag(cid, dag);
        assert!(manager.try_claim_pending_dag_dispatch(&cid, now));
    }
    let owner = manager.process_queue.try_acquire_nowait(&blocker).unwrap();
    manager.defer_pending_dag_for_storage(&root, blocker, Some("peer"), "storage");
    assert!(manager.pending_dag_ready().now_or_never().is_some());
    assert!(manager.due_pending_dag_retries(now).is_empty());
    assert!(!manager.try_claim_pending_dag_dispatch(&root, now + Duration::from_secs(60)));
    drop(owner);
    assert!(manager.pending_dag_ready().now_or_never().is_some());
    let due = manager.due_pending_dag_retries(now);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0, root);
    assert_eq!(due[0].1.dispatches, 1);
    assert!(manager.try_claim_pending_dag_dispatch(&root, now));
    assert!(!manager.try_claim_pending_dag_dispatch(&root, now));
    assert!(manager.due_pending_dag_retries(now).is_empty());
}

#[nuclei::test]
async fn storage_release_before_registration_does_not_lose_wakeup() {
    use futures::FutureExt;
    let manager = test_manager();
    let root = test_cid(920);
    let blocker = test_cid(921);
    manager.insert_pending_dag(root, pending_dag("storage", Instant::now()));
    let now = crate::rt::time::Instant::now();
    assert!(manager.try_claim_pending_dag_dispatch(&root, now));
    let owner = manager.process_queue.try_acquire_nowait(&blocker).unwrap();
    drop(owner);
    assert!(manager.pending_dag_ready().now_or_never().is_some());
    assert!(manager.due_pending_dag_retries(now).is_empty());
    manager.defer_pending_dag_for_storage(&root, blocker, Some("peer"), "storage");
    assert!(manager.pending_dag_ready().now_or_never().is_some());
    assert_eq!(manager.due_pending_dag_retries(now)[0].0, root);
}

#[nuclei::test]
async fn storage_contention_on_an_unregistered_root_is_retried_once_released() {
    use futures::FutureExt;
    let manager = test_manager();
    let root = test_cid(930);
    let blocker = test_cid(931);
    let now = crate::rt::time::Instant::now();
    let owner = manager.process_queue.try_acquire_nowait(&blocker).unwrap();
    manager.defer_pending_dag_for_storage(&root, blocker, Some("peer"), "pushed");
    let parked = manager.pending_dags.read(|pending| pending.snapshot(&root));
    let parked = parked.expect("a contended unregistered root is parked");
    assert_eq!(parked.storage_blocker, Some(blocker));
    assert!(manager.due_pending_dag_retries(now).is_empty());
    drop(owner);
    assert!(manager.pending_dag_ready().now_or_never().is_some());
    let due = manager.due_pending_dag_retries(now);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0, root);
}

/// An attempt whose refusal only ended after the owner released the block must
/// leave its root due at once, not a backoff from now.
#[test]
fn a_deferred_attempt_that_ends_after_the_release_leaves_the_root_due() {
    use crate::sync::arbitration::AttemptSample;
    use crate::sync::coordinator::dag_context::DagFetchContext;
    use crate::sync::coordinator::dag_fetcher::FetchTaskEnd;
    use crate::transport::PeerId;

    let manager = test_manager();
    let root = test_cid(934);
    let blocker = test_cid(935);
    manager.insert_pending_dag(root, pending_dag("deferred", Instant::now()));
    assert!(manager.try_claim_pending_dag_dispatch(&root, crate::rt::time::Instant::now()));
    let owner = manager.process_queue.try_acquire_nowait(&blocker).unwrap();
    manager.defer_pending_dag_for_storage(&root, blocker, Some("peer"), "deferred");
    // The owner finishes before the refused attempt has ended.
    drop(owner);
    assert_eq!(
        manager
            .due_pending_dag_retries(crate::rt::time::Instant::now())
            .len(),
        1,
        "the release makes the root due"
    );
    let context = DagFetchContext::new(
        "deferred".to_string(),
        "collection".to_string(),
        "creator".to_string(),
        PeerId::new("peer".to_string()),
    )
    .with_pending_lease(manager.pending_dag_lease(root));

    context.finish_clock_attempt(FetchTaskEnd::Contended, AttemptSample::Skipped);

    assert!(
        manager
            .due_pending_dag_retries(crate::rt::time::Instant::now())
            .iter()
            .any(|(cid, _)| *cid == root),
        "the attempt end must not write a backoff over the release wake"
    );
}

/// Parking behind a blocker never replaces a registration that arrived
/// meanwhile: only the blocker is recorded on it.
#[test]
fn parking_keeps_a_registered_entry_intact() {
    let manager = test_manager();
    let root = test_cid(936);
    let blocker = test_cid(937);
    let mut dag = pending_dag("registered-doc", Instant::now());
    dag.collection_id = "registered-collection".to_string();
    dag.creator = "registered-creator".to_string();
    dag.head_priority = Some(3);
    dag.source_peer = Some("registered-peer".to_string());
    dag.alternate_providers = vec!["alternate-peer".to_string()];
    dag.is_explicit_replicator = true;
    dag.missing = RapidHashSet::from_iter([test_cid(938)]);
    manager.insert_pending_dag(root, dag);

    manager.defer_pending_dag_for_storage(&root, blocker, Some("parking-peer"), "parking-doc");

    let kept = manager
        .pending_dag_snapshot(&root)
        .expect("the registration stays");
    assert_eq!(kept.doc_id, "registered-doc");
    assert_eq!(kept.collection_id, "registered-collection");
    assert_eq!(kept.creator, "registered-creator");
    assert_eq!(kept.head_priority, Some(3));
    assert_eq!(kept.source_peer.as_deref(), Some("registered-peer"));
    assert_eq!(kept.alternate_providers, ["alternate-peer"]);
    assert!(kept.is_explicit_replicator);
    assert!(kept.is_recovery_registered);
    assert_eq!(kept.missing, RapidHashSet::from_iter([test_cid(938)]));
    assert_eq!(kept.storage_blocker, Some(blocker));
}

/// A released blocker seen before a new park does not clear the newest one.
#[test]
fn clearing_a_released_blocker_keeps_a_newer_one() {
    let manager = test_manager();
    let root = test_cid(940);
    let first = test_cid(941);
    let second = test_cid(942);
    let now = crate::rt::time::Instant::now();
    manager.insert_pending_dag(root, pending_dag("reparked", Instant::now()));
    let first_owner = manager.process_queue.try_acquire_nowait(&first).unwrap();
    manager.defer_pending_dag_for_storage(&root, first, Some("peer"), "reparked");
    let second_owner = manager.process_queue.try_acquire_nowait(&second).unwrap();
    manager.defer_pending_dag_for_storage(&root, second, Some("peer"), "reparked");
    drop(first_owner);

    manager.clear_released_storage_blockers(&[(root, first)], now);

    let kept = manager
        .pending_dag_snapshot(&root)
        .expect("the entry stays");
    assert_eq!(kept.storage_blocker, Some(second));
    assert!(manager.due_pending_dag_retries(now).is_empty());
    drop(second_owner);
    assert_eq!(manager.due_pending_dag_retries(now).len(), 1);
}

/// A PushLog for a parked root takes the normal registration path and keeps
/// the blocker the park recorded.
#[nuclei::test]
async fn a_pushlog_over_a_parked_root_persists_its_registration() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    let store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    manager.install_pending_dag_store(store.clone()).await;

    let (leaf, _) = lww_leaf("name");
    let (root, bytes) = composite_node("name", leaf, 1);
    let blocker = test_cid(939);
    let owner = manager.process_queue.try_acquire_nowait(&blocker).unwrap();
    manager.defer_pending_dag_for_storage(&root, blocker, Some("parking-peer"), "parking-doc");
    let parked = manager
        .pending_dag_snapshot(&root)
        .expect("the contended root is parked");
    assert!(
        !parked.is_recovery_registered,
        "a parked placeholder is not a durable registration"
    );
    assert!(
        !manager.is_pending_dag_owned(&root),
        "a parked placeholder does not cover its sender"
    );

    manager
        .process_pushlog(
            &broadcast("pushed-doc", root, bytes),
            Some("pushed-peer"),
            false,
            None,
        )
        .await
        .expect("ack the PushLog over the parked placeholder");

    let record = store
        .restorable(&root)
        .await
        .unwrap()
        .expect("the PushLog persists its own registration");
    assert_eq!(record.doc_id, "pushed-doc");
    assert_eq!(record.source_peer.as_deref(), Some("pushed-peer"));
    let registered = manager
        .pending_dag_snapshot(&root)
        .expect("the placeholder is replaced by the registration");
    assert_eq!(registered.doc_id, "pushed-doc");
    assert_eq!(registered.collection_id, "collection");
    assert_eq!(registered.creator, "creator");
    assert_eq!(registered.source_peer.as_deref(), Some("pushed-peer"));
    assert!(registered.is_recovery_registered);
    assert_eq!(
        registered.storage_blocker,
        Some(blocker),
        "the registration keeps the blocker the park recorded"
    );
    drop(owner);
}

#[nuclei::test]
async fn pending_dag_wakeup_requires_registration_and_preserves_backoff() {
    use futures::FutureExt;

    let manager = test_manager();
    let root = test_cid(900);
    let inserted_at = Instant::now();
    manager.insert_pending_dag(root, pending_dag_from("wake", Some("peer"), inserted_at));
    assert!(manager.pending_dag_ready().now_or_never().is_none());
    manager.expedite_pending_dag_retry(&root);
    assert!(manager.pending_dag_ready().now_or_never().is_none());

    manager.mark_pending_dag_recovery_registered(&root, inserted_at);
    manager.mark_pending_dag_recovery_registered(&root, inserted_at);
    assert!(manager.pending_dag_ready().now_or_never().is_some());
    assert!(manager.pending_dag_ready().now_or_never().is_none());
    let now = crate::rt::time::Instant::now();
    assert!(manager.try_claim_pending_dag_dispatch(&root, now));
    manager.mark_pending_dag_recovery_registered(&root, inserted_at);
    assert!(manager.pending_dag_ready().now_or_never().is_some());
    assert!(!manager.try_claim_pending_dag_dispatch(&root, now));
}

#[nuclei::test]
async fn a_freed_place_wakes_only_when_the_waiting_peer_has_room() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedPendingDag};
    use futures::FutureExt;

    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 4,
        ..SyncConfig::default()
    });
    let held = test_cid(901);
    let other = test_cid(902);
    let waiting = test_cid(903);
    manager.insert_pending_dag(held, pending_dag_from("held", Some("busy"), Instant::now()));
    manager.insert_pending_dag(
        other,
        pending_dag_from("other", Some("free"), Instant::now()),
    );

    let store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    store
        .put(
            &waiting,
            &PersistedPendingDag {
                doc_id: "waiting".to_string(),
                collection_id: "collection".to_string(),
                head_priority: None,
                creator: "creator".to_string(),
                source_peer: Some("busy".to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
            },
        )
        .await
        .unwrap();
    manager.install_pending_dag_store(store).await;

    assert!(manager.clear_pending_dag(&other));
    assert!(
        manager.durable_only_ready().now_or_never().is_none(),
        "a waiter whose peer is still at quota started a sweep"
    );

    assert!(manager.clear_pending_dag(&held));
    assert!(
        manager.durable_only_ready().now_or_never().is_some(),
        "the waiter did not wake the sweep after its peer's place freed"
    );
}

async fn manager_with_rotation_waiters(waiting_peer: &str) -> (SyncManager, Cid, Cid) {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedPendingDag};

    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 4,
        ..SyncConfig::default()
    });
    let rotating = test_cid(904);
    let anchors = [test_cid(905), test_cid(906), test_cid(907)];
    let waiter = test_cid(908);
    for (index, root) in std::iter::once(rotating).chain(anchors).enumerate() {
        let peer = format!("peer{index}");
        manager.insert_pending_dag(
            root,
            pending_dag_from("held", Some(peer.as_str()), Instant::now()),
        );
    }

    let store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    for (root, doc_id, peer) in [
        (rotating, "rotating", "peer0"),
        (anchors[0], "anchor0", "peer1"),
        (anchors[1], "anchor1", "peer2"),
        (anchors[2], "anchor2", "peer3"),
        (waiter, "waiter", waiting_peer),
    ] {
        store
            .put(
                &root,
                &PersistedPendingDag {
                    doc_id: doc_id.to_string(),
                    collection_id: "collection".to_string(),
                    head_priority: None,
                    creator: "creator".to_string(),
                    source_peer: Some(peer.to_string()),
                    alternate_providers: Vec::new(),
                    is_explicit_replicator: false,
                    explicit_replay_authorization: None,
                },
            )
            .await
            .unwrap();
    }
    manager.install_pending_dag_store(store).await;
    manager.pending_dags.update(|pending| {
        pending.get_mut(&rotating).unwrap().dispatches = PENDING_ROTATE_AFTER_DISPATCHES;
    });
    (manager, rotating, waiter)
}

#[nuclei::test]
async fn rotation_keeps_its_place_when_no_other_root_fits() {
    use futures::FutureExt;

    let (manager, rotating, _) = manager_with_rotation_waiters("peer1").await;
    let lease = manager.pending_dag_lease(rotating);
    lease.finish_attempt(false, crate::sync::arbitration::AttemptSample::Skipped);

    assert!(
        manager
            .pending_dags
            .read(|pending| pending.contains_key(&rotating)),
        "the rotating root left a place no other durable root could take"
    );
    assert!(
        manager.durable_only_ready().now_or_never().is_none(),
        "a rotation that cannot admit another root started a sweep"
    );
}

#[nuclei::test]
async fn rotation_hands_the_place_to_another_fitting_root() {
    use futures::FutureExt;

    let (manager, rotating, _) = manager_with_rotation_waiters("peer0").await;
    let lease = manager.pending_dag_lease(rotating);
    lease.finish_attempt(false, crate::sync::arbitration::AttemptSample::Skipped);

    assert!(
        !manager
            .pending_dags
            .read(|pending| pending.contains_key(&rotating)),
        "the rotating root kept a place another durable root could take"
    );
    assert!(
        manager.durable_only_ready().now_or_never().is_some(),
        "a handoff to another fitting root did not wake the sweep"
    );
}

#[nuclei::test]
async fn key_arrival_promotes_pending_retries() {
    use futures::FutureExt;

    let manager = test_manager();
    let first = test_cid(930);
    let second = test_cid(931);
    let now = crate::rt::time::Instant::now();
    for cid in [first, second] {
        let mut dag = pending_dag("blocked", Instant::now());
        dag.next_retry_at = now + Duration::from_secs(60);
        manager.insert_pending_dag(cid, dag);
    }

    assert!(manager.due_pending_dag_retries(now).is_empty());
    manager.promote_pending_retries();
    assert!(manager.pending_dag_ready().now_or_never().is_some());
    let due = manager.due_pending_dag_retries(crate::rt::time::Instant::now());
    assert_eq!(
        due.iter().map(|(cid, _)| *cid).collect::<Vec<_>>(),
        vec![first, second]
    );

    let now = crate::rt::time::Instant::now();
    assert!(manager.try_claim_pending_dag_dispatch(&first, now));
    assert!(!manager.try_claim_pending_dag_dispatch(&first, now));
    let still_due = manager
        .due_pending_dag_retries(crate::rt::time::Instant::now())
        .iter()
        .map(|(cid, _)| *cid)
        .collect::<Vec<_>>();
    assert_eq!(still_due, vec![second]);
}

#[test]
fn key_arrival_during_attempt_survives_rearm() {
    let manager = test_manager();
    let root = test_cid(932);
    manager.insert_pending_dag(root, pending_dag("blocked", Instant::now()));
    let now = crate::rt::time::Instant::now();
    assert!(manager.try_claim_pending_dag_dispatch(&root, now));
    let lease = manager.pending_dag_lease(root);
    manager.promote_pending_retries();
    lease.finish_attempt(false, crate::sync::arbitration::AttemptSample::Skipped);
    assert!(manager
        .due_pending_dag_retries(crate::rt::time::Instant::now())
        .iter()
        .any(|(cid, _)| *cid == root));
}

/// A fetch that found its peer's permits taken made no attempt: it is due
/// again at once, and its next real attempt backs off as if the deferred
/// dispatch never happened.
#[test]
fn a_contended_return_is_due_at_once_and_does_not_count_its_dispatch() {
    let manager = test_manager();
    let root = test_cid(933);
    manager.insert_pending_dag(root, pending_dag("contended", Instant::now()));
    let dispatches = || {
        manager
            .pending_dags
            .read(|p| p.get(&root).unwrap().dispatches)
    };
    for _ in 0..3 {
        let now = crate::rt::time::Instant::now();
        assert!(manager.try_claim_pending_dag_dispatch(&root, now));
        assert_eq!(dispatches(), 1);
        manager.pending_dag_lease(root).return_contended();
        assert_eq!(dispatches(), 0);
        assert!(manager
            .due_pending_dag_retries(crate::rt::time::Instant::now())
            .iter()
            .any(|(cid, _)| *cid == root));
    }
}

/// Holds the first removal before its transaction until the test releases
/// it, and counts the transitions in flight at once.
struct BlockingRemoveStore {
    inner: crate::sync::pending_store::PendingDagStore,
    unreadable_evidence: Option<Cid>,
    evidence_reads: std::sync::atomic::AtomicUsize,
    remove_calls: std::sync::atomic::AtomicUsize,
    active_writers: std::sync::atomic::AtomicUsize,
    max_active_writers: std::sync::atomic::AtomicUsize,
    first_remove_entered: regolith::sync::Notify,
    release_first_remove: regolith::sync::Notify,
}

impl BlockingRemoveStore {
    fn new(inner: crate::sync::pending_store::PendingDagStore) -> Self {
        Self {
            inner,
            remove_calls: std::sync::atomic::AtomicUsize::new(0),
            unreadable_evidence: None,
            evidence_reads: std::sync::atomic::AtomicUsize::new(0),
            active_writers: std::sync::atomic::AtomicUsize::new(0),
            max_active_writers: std::sync::atomic::AtomicUsize::new(0),
            first_remove_entered: regolith::sync::Notify::new(),
            release_first_remove: regolith::sync::Notify::new(),
        }
    }

    fn max_active_writers(&self) -> usize {
        self.max_active_writers
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    fn enter(&self) {
        let active = self
            .active_writers
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        self.max_active_writers
            .fetch_max(active, std::sync::atomic::Ordering::SeqCst);
    }

    fn leave(&self) {
        self.active_writers
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl crate::sync::pending_store::PendingDagStorage for BlockingRemoveStore {
    async fn register(
        &self,
        registration: crate::sync::pending_store::Registration<'_>,
        view: &Arc<crate::sync::pending_store::PersistedView>,
    ) -> crate::error::Result<crate::sync::pending_store::Admission> {
        self.inner.register(registration, view).await
    }

    async fn remove(
        &self,
        root_cid: &Cid,
        view: &Arc<crate::sync::pending_store::PersistedView>,
    ) -> crate::error::Result<bool> {
        let call = self
            .remove_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.enter();
        if call == 0 {
            self.first_remove_entered.notify_one();
            self.release_first_remove.notified().await;
        }
        let result = self.inner.remove(root_cid, view).await;
        self.leave();
        result
    }

    async fn quarantine(
        &self,
        root_cid: &Cid,
        entry: &crate::sync::pending_store::PersistedQuarantinedDag,
        view: &Arc<crate::sync::pending_store::PersistedView>,
    ) -> crate::error::Result<bool> {
        self.enter();
        let result = self.inner.quarantine(root_cid, entry, view).await;
        self.leave();
        result
    }

    async fn sweep(
        &self,
        view: &Arc<crate::sync::pending_store::PersistedView>,
    ) -> crate::error::Result<Vec<(Cid, crate::sync::pending_store::PersistedPendingDag)>> {
        self.inner.sweep(view).await
    }

    async fn put(
        &self,
        root_cid: &Cid,
        record: &crate::sync::pending_store::PersistedPendingDag,
    ) -> crate::error::Result<()> {
        self.inner.put(root_cid, record).await
    }

    async fn load_all(
        &self,
    ) -> crate::error::Result<Vec<(Cid, crate::sync::pending_store::PersistedPendingDag)>> {
        self.inner.load_all().await
    }

    async fn expire_quarantined(
        &self,
        now_unix_secs: u64,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<usize> {
        self.inner.expire_quarantined(now_unix_secs, view).await
    }

    async fn is_quarantined(&self, root_cid: &Cid) -> crate::error::Result<bool> {
        self.evidence_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self.unreadable_evidence.as_ref() == Some(root_cid) {
            return Err(Error::Storage("unreadable evidence".into()));
        }
        self.inner.is_quarantined(root_cid).await
    }

    async fn restorable(
        &self,
        root_cid: &Cid,
    ) -> crate::error::Result<Option<crate::sync::pending_store::PersistedPendingDag>> {
        self.inner.restorable(root_cid).await
    }

    async fn upgrade_head_priority(
        &self,
        root_cid: &Cid,
        head_priority: u64,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<bool> {
        self.inner
            .upgrade_head_priority(root_cid, head_priority, view)
            .await
    }

    async fn quarantined_count(&self) -> crate::error::Result<usize> {
        self.inner.quarantined_count().await
    }

    async fn load_quarantined(
        &self,
    ) -> crate::error::Result<Vec<(Cid, crate::sync::pending_store::PersistedQuarantinedDag)>> {
        self.inner.load_quarantined().await
    }

    async fn remove_quarantined(
        &self,
        root_cid: &Cid,
        _view: &Arc<crate::sync::pending_store::PersistedView>,
    ) -> crate::error::Result<()> {
        self.inner.remove_quarantined(root_cid, _view).await
    }
}

/// Terminal transitions of one root wait for no lock: while one removal is
/// held, a second removal and a quarantine of the same root run and commit,
/// and the engine settles them. The store ends with the root quarantined and
/// no live record, and the view agrees.
#[nuclei::test]
async fn terminal_transitions_of_one_root_run_concurrently_and_settle_in_the_engine() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedPendingDag};

    let manager = Arc::new(test_manager());
    let root = test_cid(900);
    let store = Arc::new(BlockingRemoveStore::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    ))));
    store
        .put(
            &root,
            &PersistedPendingDag {
                doc_id: "doc".to_string(),
                collection_id: "collection".to_string(),
                head_priority: None,
                creator: "creator".to_string(),
                source_peer: Some("peer".to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
            },
        )
        .await
        .expect("seed pending record");
    manager.install_pending_dag_store(store.clone()).await;
    assert_eq!(manager.persisted_pending_count(), 1);

    let first = crate::rt::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.remove_persisted_pending(&root).await }
    });
    store.first_remove_entered.notified().await;

    crate::rt::time::timeout(Duration::from_secs(5), async {
        assert!(manager.remove_persisted_pending(&root).await);
        manager
            .quarantine_pending_dag(&root, "deterministic rejection")
            .await;
    })
    .await
    .expect("terminal transitions must not wait for the held removal");
    assert!(store.max_active_writers() >= 2);

    store.release_first_remove.notify_one();
    assert!(
        !first.join().await.expect("first terminal task"),
        "the record was gone when the held removal ran"
    );
    assert!(store.load_all().await.unwrap().is_empty());
    assert!(store.is_quarantined(&root).await.unwrap());
    assert_eq!(manager.persisted_pending_count(), 0);
    assert_eq!(manager.quarantined_pending_count(), 1);
}

#[nuclei::test]
async fn already_merged_reconciliation_retires_live_and_durable_obligation() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedPendingDag};
    use blockstore::Blockstore;

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) =
        SyncManager::new(Arc::clone(&blockstore), peer_state, SyncConfig::default());
    let root = test_cid(901);
    let store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    store
        .put(
            &root,
            &PersistedPendingDag {
                doc_id: "doc".to_string(),
                collection_id: "collection".to_string(),
                head_priority: None,
                creator: "creator".to_string(),
                source_peer: Some("peer".to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
            },
        )
        .await
        .expect("seed durable obligation");
    manager.install_pending_dag_store(store.clone()).await;
    assert!(manager.insert_pending_dag(root, pending_dag("doc", Instant::now())));

    // Simulate the crash seam: the merge bit committed, but terminal pending
    // cleanup did not run before this process observed the root again.
    blockstore
        .put(&root, b"cid-901")
        .await
        .expect("seed root block");
    blockstore
        .mark_as_merged(&root)
        .await
        .expect("seed durable merged bit");

    assert!(manager
        .reconcile_merged_pending(&root)
        .await
        .expect("reconcile merged root"));
    assert_eq!(manager.pending_dag_count(), 0);
    assert_eq!(manager.persisted_pending_count(), 0);
    assert!(store.load_all().await.unwrap().is_empty());

    // Repeated terminal observations share the same idempotent transition.
    assert!(manager
        .reconcile_merged_pending(&root)
        .await
        .expect("repeat reconciliation"));
}

#[test]
fn a_scope_head_linking_the_current_one_invalidates_its_fetch_lease() {
    let manager = test_manager();
    let old_root = test_cid(40);
    let sibling_root = test_cid(41);
    let new_root = test_cid(42);
    let mut old = pending_dag("doc", Instant::now());
    old.head_priority = Some(1);
    assert!(manager.insert_pending_dag(old_root, old));
    let old_lease = manager.pending_dag_lease(old_root);
    assert!(old_lease.is_current());

    let mut sibling = pending_dag("doc", Instant::now());
    sibling.head_priority = Some(2);
    assert!(manager.insert_pending_dag(sibling_root, sibling));
    assert!(
        old_lease.is_current(),
        "a head that does not link it retires nothing"
    );

    let mut new = pending_dag("doc", Instant::now());
    new.head_priority = Some(2);
    assert!(matches!(
        manager.try_insert_pending_dag(new_root, &[sibling_root], new),
        PendingDagAdmission::Admitted { .. }
    ));
    assert!(old_lease.is_current());
    let mut pending = manager.pending_dag_cids();
    pending.sort_unstable();
    let mut expected = vec![old_root, new_root];
    expected.sort_unstable();
    assert_eq!(pending, expected, "only the linked current head is retired");
}

#[test]
fn terminal_removal_invalidates_the_fetch_lease() {
    let manager = test_manager();
    let root = test_cid(42);
    assert!(manager.insert_pending_dag(root, pending_dag("doc", Instant::now())));
    let lease = manager.pending_dag_lease(root);
    assert!(lease.is_current());

    assert!(manager.clear_pending_dag(&root));
    assert!(
        !lease.is_current(),
        "terminal cleanup must release any fetch owner for this generation"
    );
}

#[test]
fn insert_pending_dag_replaces_existing_entry_at_capacity() {
    let manager = test_manager();
    let root = test_cid(0);

    assert!(manager.insert_pending_dag(
        root,
        pending_dag_from("original", Some("peer-0"), Instant::now()),
    ));
    for idx in 1..DEFAULT_MAX_PENDING_DAGS {
        let source_peer = format!("peer-{}", idx % PENDING_DAG_PEER_CAPACITY_DIVISOR);
        assert!(manager.insert_pending_dag(
            test_cid(idx),
            pending_dag_from(&format!("doc-{idx}"), Some(&source_peer), Instant::now(),),
        ));
    }
    assert_eq!(manager.pending_dag_count(), DEFAULT_MAX_PENDING_DAGS);

    assert!(manager.insert_pending_dag(
        root,
        pending_dag_from("replacement", Some("peer-0"), Instant::now()),
    ));
    assert_eq!(manager.pending_dag_count(), DEFAULT_MAX_PENDING_DAGS);
    assert_eq!(
        manager.pending_dag_snapshot(&root).map(|dag| dag.doc_id),
        Some("replacement".to_string())
    );
}

#[test]
fn pending_dag_peer_quota_preserves_capacity_for_other_sources() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 8,
        ..Default::default()
    });
    let first = test_cid(0);
    let second = test_cid(1);
    let rejected = test_cid(2);

    for (root, doc_id) in [(first, "first"), (second, "second")] {
        assert!(manager.insert_pending_dag(
            root,
            pending_dag_from(doc_id, Some("noisy"), Instant::now()),
        ));
    }
    assert!(!manager.insert_pending_dag(
        rejected,
        pending_dag_from("rejected", Some("noisy"), Instant::now()),
    ));
    assert!(manager.insert_pending_dag(
        test_cid(3),
        pending_dag_from("healthy", Some("healthy"), Instant::now()),
    ));

    assert!(manager.clear_pending_dag(&first));
    assert!(manager.insert_pending_dag(
        rejected,
        pending_dag_from("retried", Some("noisy"), Instant::now()),
    ));
    assert!(manager.insert_pending_dag(
        second,
        pending_dag_from("replacement", Some("noisy"), Instant::now()),
    ));
    let source_count = |peer: &str| manager.pending_dags.read(|p| p.source_count(peer));
    assert_eq!(source_count("noisy"), 2);

    assert!(manager.insert_pending_dag(
        second,
        pending_dag_from("transferred", Some("healthy"), Instant::now()),
    ));
    assert_eq!(source_count("noisy"), 1);
    assert_eq!(source_count("healthy"), 2);
    assert_eq!(manager.pending_dag_count(), 3);
}

/// A root's frontier is bounded: an arriving block may not extend it past the
/// limit, so one root cannot grow the reverse index without limit.
#[test]
fn a_pending_root_frontier_is_bounded() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_frontier_per_root: 3,
        ..SyncConfig::default()
    });
    let root = test_cid(0);
    let mut dag = pending_dag("bounded", Instant::now());
    dag.missing.insert(test_cid(1));
    assert!(manager.insert_pending_dag(root, dag));

    // Eight new links against a limit of three: the frontier stops at three.
    let arriving: Vec<Cid> = (2..10).map(test_cid).collect();
    manager
        .pending_dags
        .update(|p| p.advance_waiters(&test_cid(1), &arriving, false));
    let frontier = manager.pending_dag_snapshot(&root).unwrap().missing.len();
    assert_eq!(frontier, 3, "the frontier stops at its bound");

    // The arriving link leaves the frontier, so three of the eight candidates
    // are admitted: those three, and only those, are indexed.
    let indexed = (2..10)
        .map(test_cid)
        .filter(|cid| {
            !manager
                .pending_dags
                .read(|p| p.waiting_roots(cid))
                .is_empty()
        })
        .count();
    assert_eq!(indexed, 3, "only the links the bound admitted are indexed");
}

#[test]
fn a_resident_link_after_a_full_frontier_is_not_an_omission() {
    let [root, arrival, resident, fresh] = [0, 1, 2, 3].map(test_cid);
    for links in [[resident, fresh], [fresh, resident]] {
        let manager = test_manager_with_config(SyncConfig {
            max_pending_frontier_per_root: 2,
            ..Default::default()
        });
        let mut dag = pending_dag("diamond", Instant::now());
        dag.missing.extend([arrival, resident]);
        assert!(manager.insert_pending_dag(root, dag));
        manager
            .pending_dags
            .update(|p| p.advance_waiters(&arrival, &links, false));
        let current = manager.pending_dag_snapshot(&root).unwrap();
        assert!(!current.omitted_links);
        assert!(current.missing.contains(&fresh) && current.missing.contains(&resident));
    }
}

/// A wide head is accepted, keeps only a window of its links resident, and
/// completes as the leaves actually arrive — one window at a time.
#[nuclei::test]
async fn wide_head_recovers_in_bounded_windows() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, mut events) = SyncManager::new(
        blockstore,
        peer_state,
        SyncConfig {
            max_pending_frontier_per_root: 1,
            ..SyncConfig::default()
        },
    );

    // A root linking two leaves directly, both absent at admission.
    let (leaf_a, leaf_a_bytes) = lww_leaf("a");
    let (leaf_b, leaf_b_bytes) = lww_leaf("b");
    let block = DefraBlock::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema1".to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new("a", leaf_a), DAGLink::new("b", leaf_b)],
    );
    let root_cid = block.generate_cid().expect("root cid");
    let root_bytes = block.to_dag_cbor().expect("root bytes");
    manager
        .blockstore
        .put(&root_cid, &root_bytes)
        .await
        .expect("root");

    let mut dag = pending_dag("wide", Instant::now());
    dag.missing.extend([leaf_a, leaf_b]);
    assert!(
        manager.insert_pending_dag(root_cid, dag),
        "a wide head is admitted"
    );
    let resident = manager.pending_dag_missing(&root_cid);
    assert_eq!(resident.len(), 1, "one link is resident at a time");

    // Deliver the leaf the window actually holds, so the assertion below is
    // about a refill rather than an unchanged window.
    let indexed = resident[0];
    let indexed_bytes = if indexed == leaf_a {
        &leaf_a_bytes
    } else {
        &leaf_b_bytes
    };
    manager
        .blockstore
        .put(&indexed, indexed_bytes)
        .await
        .expect("indexed leaf");
    let completed = manager
        .retry_pending_dags_waiting_on(&indexed)
        .await
        .expect("indexed leaf arrival");
    assert!(completed.is_empty(), "the DAG is not complete");
    let remaining = if indexed == leaf_a { leaf_b } else { leaf_a };
    assert_eq!(
        manager.pending_dag_missing(&root_cid),
        vec![remaining],
        "the window refilled with the remaining leaf"
    );
    assert!(events.try_recv().is_err(), "no DagReady yet");

    // The last leaf arrives and the root completes.
    let remaining = if indexed == leaf_a { leaf_b } else { leaf_a };
    let remaining_bytes = if remaining == leaf_a {
        &leaf_a_bytes
    } else {
        &leaf_b_bytes
    };
    manager
        .blockstore
        .put(&remaining, remaining_bytes)
        .await
        .expect("remaining leaf");
    let completed = manager
        .retry_pending_dags_waiting_on(&remaining)
        .await
        .expect("remaining leaf arrival");
    assert_eq!(completed, vec![root_cid], "the wide DAG completes");
    match events.try_recv().expect("DagReady event") {
        SyncEvent::DagReady {
            root_cid: event_root,
            ..
        } => assert_eq!(event_root, root_cid),
        other => panic!("expected DagReady, got {other:?}"),
    }
}

/// Retry republishes a frontier through the same bound.
#[test]
fn retry_keeps_the_expanded_frontier_bounded() {
    let config = SyncConfig {
        max_pending_frontier_per_root: 1,
        ..SyncConfig::default()
    };
    let manager = test_manager_with_config(config);
    let root = test_cid(0);
    let mut dag = pending_dag("retry", Instant::now());
    dag.missing.insert(test_cid(1));
    assert!(manager.insert_pending_dag(root, dag));
    // The child reveals two more absent links.
    assert!(manager.update_pending_dag_missing_if_current(
        &root,
        manager.pending_dag_snapshot(&root).unwrap().inserted_at,
        [test_cid(2), test_cid(3)].into_iter().collect(),
    ));
    let dag = manager.pending_dag_snapshot(&root).unwrap();
    assert_eq!(dag.missing.len(), 1, "replacement keeps the window");
    assert!(
        dag.omitted_links,
        "an oversized replacement still reports its omission"
    );
}

#[test]
fn pending_dag_reverse_index_tracks_frontier_lifecycle() {
    let manager = test_manager();
    let root_a = test_cid(0);
    let root_b = test_cid(1);
    let shared = test_cid(2);
    let other = test_cid(3);
    let next = test_cid(4);

    let mut dag_a = pending_dag("a", Instant::now());
    dag_a.missing.insert(shared);
    let mut dag_b = pending_dag("b", Instant::now());
    dag_b.missing.extend([shared, other]);
    assert!(manager.insert_pending_dag(root_a, dag_a));
    assert!(manager.insert_pending_dag(root_b, dag_b));

    let waiting_roots = |cid: &Cid| manager.pending_dags.read(|p| p.waiting_roots(cid));
    let waiting: RapidHashSet<_> = waiting_roots(&shared).into_iter().collect();
    assert_eq!(waiting, [root_a, root_b].into_iter().collect());

    assert!(manager
        .pending_dags
        .update(|p| p.advance_waiters(&shared, &[next], false))
        .is_empty());
    assert!(waiting_roots(&shared).is_empty());
    assert_eq!(
        waiting_roots(&next)
            .into_iter()
            .collect::<RapidHashSet<_>>(),
        [root_a, root_b].into_iter().collect()
    );

    assert!(manager.update_pending_dag_missing_if_current(
        &root_a,
        manager.pending_dag_snapshot(&root_a).unwrap().inserted_at,
        [other].into_iter().collect(),
    ));
    assert_eq!(waiting_roots(&next).as_slice(), &[root_b]);

    assert!(manager.clear_pending_dag(&root_b));
    assert!(waiting_roots(&next).is_empty());
    assert_eq!(waiting_roots(&other).as_slice(), &[root_a]);
}

#[test]
fn stale_pending_dag_update_does_not_resurrect_old_generation() {
    let manager = test_manager();
    let root = test_cid(0);
    let current_inserted_at = Instant::now();
    let stale_inserted_at = current_inserted_at + std::time::Duration::from_secs(1);

    assert!(manager.insert_pending_dag(root, pending_dag("current", current_inserted_at)));
    assert!(!manager.update_pending_dag_missing_if_current(
        &root,
        stale_inserted_at,
        [test_cid(1)].into_iter().collect(),
    ));
    assert!(manager.pending_dag_missing(&root).is_empty());
}

#[test]
fn concurrent_pending_dag_insert_burst_stays_bounded() {
    let manager = Arc::new(test_manager());
    let mut handles = Vec::new();

    for worker in 0..8 {
        let manager = Arc::clone(&manager);
        handles.push(std::thread::spawn(move || {
            for idx in 0..200 {
                let label = worker * 1_000 + idx;
                manager.insert_pending_dag(
                    test_cid(label),
                    pending_dag(&format!("doc-{label}"), Instant::now()),
                );
            }
        }));
    }

    for handle in handles {
        handle.join().expect("insert worker should not panic");
    }

    assert!(manager.pending_dag_count() <= DEFAULT_MAX_PENDING_DAGS);
}

#[nuclei::test(start_paused = true)]
async fn claim_bumps_clock_and_suppresses_duplicates() {
    let manager = test_manager();
    let root = test_cid(1);
    let mut dag = pending_dag("doc", Instant::now());
    dag.missing.insert(test_cid(2));
    assert!(manager.insert_pending_dag(root, dag));

    let now = crate::rt::time::Instant::now();
    // Fresh entry is due immediately (insert leaves next_retry_at = now).
    assert!(manager.try_claim_pending_dag_dispatch(&root, now));
    // Second claim in the same instant is suppressed.
    assert!(!manager.try_claim_pending_dag_dispatch(&root, now));
    // Becomes due again after the backoff rung reached by the first
    // claim (dispatches=1 -> retry_backoff(1) = 4s).
    nuclei::time::advance(std::time::Duration::from_secs(4)).await;
    assert!(manager.try_claim_pending_dag_dispatch(&root, crate::rt::time::Instant::now()));
}

#[nuclei::test(start_paused = true)]
async fn backoff_doubles_and_caps() {
    use crate::sync::manager::pending::retry_backoff;
    assert_eq!(retry_backoff(0), std::time::Duration::from_secs(2));
    assert_eq!(retry_backoff(1), std::time::Duration::from_secs(4));
    assert_eq!(retry_backoff(4), std::time::Duration::from_secs(32));
    assert_eq!(retry_backoff(5), std::time::Duration::from_secs(60));
    assert_eq!(retry_backoff(30), std::time::Duration::from_secs(60));
}

/// How long a root that keeps failing to fetch stays unretried, which is what
/// a caller waiting for convergence is really waiting on.
///
/// A pushed block whose DAG is incomplete is acked as success once it is
/// registered pending, so the sender never retries and the receiver owns
/// recovery alone. The rungs are 2s, 4s, 8s, 16s, 32s: the first dispatch is
/// immediate and the fifth lands a full minute later. Anything asserting
/// convergence sooner than that is asserting something this pacing does not
/// promise.
#[nuclei::test(start_paused = true)]
async fn a_root_that_keeps_failing_is_not_retried_for_a_minute() {
    let manager = test_manager();
    let root = test_cid(1);
    let mut dag = pending_dag("doc", Instant::now());
    dag.missing.insert(test_cid(2));
    assert!(manager.insert_pending_dag(root, dag));

    let start = crate::rt::time::Instant::now();
    let mut dispatches = Vec::new();
    // Every dispatch fails to complete the DAG, so the root stays pending and
    // only the rung advances.
    while dispatches.len() < 5 {
        let now = crate::rt::time::Instant::now();
        if manager.try_claim_pending_dag_dispatch(&root, now) {
            dispatches.push(now.duration_since(start).as_secs());
            continue;
        }
        nuclei::time::advance(std::time::Duration::from_secs(1)).await;
    }

    assert_eq!(
        dispatches,
        vec![0, 4, 12, 28, 60],
        "each failed dispatch advances the rung, so the retries spread out"
    );
    assert_eq!(
        *dispatches.last().expect("five dispatches"),
        crate::sync::manager::pending::PENDING_RECOVERY_WORST_CASE_SECS,
        "the constant conformance waits on must track the ladder"
    );
}

/// The failure a 40s convergence deadline produces, and why the budget moved.
///
/// A root whose first four fetches lose is retried on the ladder above. Inside
/// 40s it has been dispatched four times and is still pending, so a caller
/// polling for a merged value sees nothing and calls it non-convergence. The
/// fifth dispatch — the one that would have succeeded — is not due until 60s.
#[nuclei::test(start_paused = true)]
async fn a_forty_second_deadline_lands_between_the_fourth_and_fifth_retry() {
    let manager = test_manager();
    let root = test_cid(1);
    let mut dag = pending_dag("doc", Instant::now());
    dag.missing.insert(test_cid(2));
    assert!(manager.insert_pending_dag(root, dag));

    let start = crate::rt::time::Instant::now();

    // Walk the clock to 40s, claiming every dispatch that comes due.
    let mut within_forty = 0;
    while crate::rt::time::Instant::now()
        .duration_since(start)
        .as_secs()
        < 40
    {
        if manager.try_claim_pending_dag_dispatch(&root, crate::rt::time::Instant::now()) {
            within_forty += 1;
        }
        nuclei::time::advance(std::time::Duration::from_secs(1)).await;
    }
    assert_eq!(
        within_forty, 4,
        "the old deadline expires after the fourth dispatch"
    );
    assert!(
        !manager.try_claim_pending_dag_dispatch(&root, crate::rt::time::Instant::now()),
        "and the fifth is not due yet, so the root is still pending at 40s"
    );

    // The budget the conformance suite now allows reaches it.
    while crate::rt::time::Instant::now()
        .duration_since(start)
        .as_secs()
        < 90
    {
        if manager.try_claim_pending_dag_dispatch(&root, crate::rt::time::Instant::now()) {
            within_forty += 1;
        }
        nuclei::time::advance(std::time::Duration::from_secs(1)).await;
    }
    assert!(
        within_forty > 4,
        "a budget past the ladder's minute gives the root its next chance"
    );
}

#[nuclei::test(start_paused = true)]
async fn expedite_makes_entry_due_now_without_resetting_backoff() {
    let manager = test_manager();
    let root = test_cid(1);
    let mut dag = pending_dag("doc", Instant::now());
    dag.missing.insert(test_cid(2));
    assert!(manager.insert_pending_dag(root, dag));
    let now = crate::rt::time::Instant::now();
    assert!(manager.try_claim_pending_dag_dispatch(&root, now)); // dispatches -> 1
    manager.expedite_pending_dag_retry(&root);
    assert!(manager.try_claim_pending_dag_dispatch(&root, now)); // dispatches -> 2
                                                                 // Next due time reflects dispatches=2 rung (8s), not a reset.
    nuclei::time::advance(std::time::Duration::from_secs(4)).await;
    assert!(!manager.try_claim_pending_dag_dispatch(&root, crate::rt::time::Instant::now()));
    nuclei::time::advance(std::time::Duration::from_secs(4)).await;
    assert!(manager.try_claim_pending_dag_dispatch(&root, crate::rt::time::Instant::now()));
}

#[nuclei::test(start_paused = true)]
async fn claim_due_includes_complete_roots_awaiting_terminal_merge() {
    let manager = test_manager();
    let due = test_cid(1);
    let complete = test_cid(3);
    let mut dag = pending_dag("doc-due", Instant::now());
    dag.missing.insert(test_cid(2));
    assert!(manager.insert_pending_dag(due, dag));
    // A complete entry remains owned until merge/mark reaches a terminal
    // outcome, so the same clock can re-drive a transient merge failure.
    assert!(manager.insert_pending_dag(complete, pending_dag("doc-done", Instant::now())));

    let claimed = manager.claim_due_pending_dag_retries(crate::rt::time::Instant::now());
    assert_eq!(claimed.len(), 2);
    assert!(claimed.iter().any(|(cid, _)| *cid == due));
    assert!(claimed.iter().any(|(cid, _)| *cid == complete));
    // Claiming consumed due-ness.
    assert!(manager
        .claim_due_pending_dag_retries(crate::rt::time::Instant::now())
        .is_empty());
}

fn lww_leaf(field_name: &str) -> (Cid, Vec<u8>) {
    let block = DefraBlock::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: field_name.to_string(),
            priority: 1,
            collection_version_id: "schema1".to_string(),
            data: b"value".to_vec(),
        }),
        vec![],
        vec![],
    );
    let bytes = block.to_dag_cbor().expect("encode lww block");
    let cid = block.generate_cid().expect("generate lww cid");
    (cid, bytes)
}

fn composite_node(link_name: &str, link_cid: Cid, priority: u64) -> (Cid, Vec<u8>) {
    let block = DefraBlock::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema1".to_string(),
            priority,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new(link_name, link_cid)],
    );
    let bytes = block.to_dag_cbor().expect("encode composite block");
    let cid = block.generate_cid().expect("generate composite cid");
    (cid, bytes)
}

#[nuclei::test]
async fn block_arrival_updates_missing_incrementally_without_full_walks() {
    // A dropped event receiver would fail the completing `retry_pending_dag`
    // call with `ChannelSend` before the assertions below run, so keep it
    // alive (unlike `test_manager()`, which discards it).
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, mut events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());

    // 3-level DAG: root -> child (composite) -> grandchild (lww).
    let (grandchild_cid, grandchild_bytes) = lww_leaf("name");
    let (child_cid, child_bytes) = composite_node("name", grandchild_cid, 1);
    let (root_cid, root_bytes) = composite_node("composite", child_cid, 2);

    manager
        .blockstore
        .put(&root_cid, &root_bytes)
        .await
        .expect("store root");
    manager
        .blockstore
        .put(&child_cid, &child_bytes)
        .await
        .expect("store child");

    let mut dag = pending_dag("doc1", Instant::now());
    dag.missing.insert(child_cid);
    assert!(manager.insert_pending_dag(root_cid, dag));

    // Child arrives; grandchild is still absent. This must only shrink
    // the frontier (child -> grandchild), not run the full walk.
    let completed = manager
        .retry_pending_dags_waiting_on(&child_cid)
        .await
        .expect("retry on child arrival");
    assert!(completed.is_empty(), "root must not complete yet");
    assert_eq!(manager.pending_dag_missing(&root_cid), vec![grandchild_cid]);
    assert_eq!(
        manager.diagnostics.snapshot().missing_link_retries,
        0,
        "a frontier-shrinking arrival must not trigger the full verification walk"
    );

    // Grandchild arrives; the frontier empties, so the full walk runs
    // exactly once to verify completion and the root resolves.
    manager
        .blockstore
        .put(&grandchild_cid, &grandchild_bytes)
        .await
        .expect("store grandchild");
    let completed = manager
        .retry_pending_dags_waiting_on(&grandchild_cid)
        .await
        .expect("retry on grandchild arrival");
    assert_eq!(completed, vec![root_cid]);
    assert_eq!(manager.diagnostics.snapshot().missing_link_retries, 1);
    assert_eq!(
        manager.pending_dag_count(),
        1,
        "DAG completion is not terminal until merge/mark succeeds"
    );
    assert!(manager.pending_dag_missing(&root_cid).is_empty());

    match events.try_recv().expect("DagReady event") {
        SyncEvent::DagReady {
            root_cid: event_root,
            ..
        } => assert_eq!(event_root, root_cid),
        other => panic!("expected DagReady, got {:?}", other),
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn quarantine_pending_dag_moves_live_record_and_clears_in_memory_entry() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedPendingDag};

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());

    let root = test_cid(1);
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    pending_store
        .put(
            &root,
            &PersistedPendingDag {
                doc_id: "doc".to_string(),
                collection_id: "collection".to_string(),
                head_priority: None,
                creator: "creator".to_string(),
                source_peer: Some("peer".to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
            },
        )
        .await
        .expect("persist live pending dag record");

    // Loads the view from the store (put must happen first, see
    // install_pending_dag_store's hydration-at-install contract).
    manager
        .install_pending_dag_store(pending_store.clone())
        .await;

    assert!(manager.insert_pending_dag(root, pending_dag("doc", Instant::now())));
    assert_eq!(manager.pending_dag_count(), 1);

    manager
        .quarantine_pending_dag(&root, "unique constraint violation")
        .await;

    let quarantined = pending_store
        .load_quarantined()
        .await
        .expect("load quarantined records");
    assert_eq!(quarantined.len(), 1);
    assert_eq!(quarantined[0].0, root);
    assert_eq!(quarantined[0].1.reason, "unique constraint violation");
    assert_eq!(quarantined[0].1.record.doc_id, "doc");

    assert!(
        pending_store.load_all().await.unwrap().is_empty(),
        "live durable record must be removed once quarantined"
    );
    assert_eq!(
        manager.pending_dag_count(),
        0,
        "in-memory entry must be cleared on quarantine"
    );
    assert_eq!(manager.persisted_pending_count(), 0);
    assert_eq!(
        manager
            .diagnostics
            .snapshot()
            .pending_dag_terminal_quarantined,
        1
    );
    assert_eq!(manager.quarantined_pending_count(), 1);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn quarantine_pending_dag_dedupes_gauge_on_repeat_rejection() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedPendingDag};

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());

    let root = test_cid(1);
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    pending_store
        .put(
            &root,
            &PersistedPendingDag {
                doc_id: "doc".to_string(),
                collection_id: "collection".to_string(),
                head_priority: None,
                creator: "creator".to_string(),
                source_peer: Some("peer".to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
            },
        )
        .await
        .expect("persist live pending dag record");

    manager
        .install_pending_dag_store(pending_store.clone())
        .await;

    assert!(manager.insert_pending_dag(root, pending_dag("doc", Instant::now())));

    // First rejection: quarantines the root, gauge and counter both move
    // to 1.
    manager
        .quarantine_pending_dag(&root, "unique constraint violation")
        .await;
    assert_eq!(manager.quarantined_pending_count(), 1);
    assert_eq!(
        manager
            .diagnostics
            .snapshot()
            .pending_dag_terminal_quarantined,
        1
    );

    // Second rejection of the SAME root (e.g. a sender-paced re-push
    // after the first rejection re-hits the same deterministic
    // classification): the occurrence counter keeps counting, but the
    // gauge must NOT double-count a root that was already quarantined —
    // it tracks distinct quarantined roots, not quarantine events.
    manager
        .quarantine_pending_dag(&root, "unique constraint violation")
        .await;
    assert_eq!(
        manager
            .diagnostics
            .snapshot()
            .pending_dag_terminal_quarantined,
        2,
        "the occurrence-level diagnostic counter must count every rejection"
    );
    assert_eq!(
        manager.quarantined_pending_count(),
        1,
        "the gauge must not drift above the true number of quarantined roots on repeat rejection"
    );

    let quarantined = pending_store
        .load_quarantined()
        .await
        .expect("load quarantined records");
    assert_eq!(
        quarantined.len(),
        1,
        "the store itself must hold exactly one quarantine record for this root"
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn quarantine_pending_dag_synthesizes_record_when_no_durable_record_exists() {
    let manager = test_manager();
    let root = test_cid(1);

    assert!(manager.insert_pending_dag(root, pending_dag("doc-in-memory", Instant::now())));

    // No pending store installed at all: quarantine must still succeed
    // (never fail for lack of provenance) and clear the in-memory entry.
    manager
        .quarantine_pending_dag(&root, "unique constraint violation")
        .await;

    assert_eq!(manager.pending_dag_count(), 0);
    assert_eq!(
        manager
            .diagnostics
            .snapshot()
            .pending_dag_terminal_quarantined,
        1
    );
    assert_eq!(manager.quarantined_pending_count(), 1);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.recovery")]
async fn resync_deletes_live_leftover_of_quarantined_root_without_redriving() {
    use crate::sync::pending_store::{
        PendingDagStorage, PendingDagStore, PersistedPendingDag, PersistedQuarantinedDag,
    };

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, mut events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());

    let root = test_cid(1);
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    let record = PersistedPendingDag {
        doc_id: "doc".to_string(),
        collection_id: "collection".to_string(),
        head_priority: None,
        creator: "creator".to_string(),
        source_peer: Some("peer".to_string()),
        alternate_providers: Vec::new(),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
    };

    // A store an earlier build wrote may hold both records after a crash
    // between its two quarantine writes: the quarantine record, and the live
    // record it had not deleted yet.
    pending_store
        .quarantine(
            &root,
            &PersistedQuarantinedDag {
                slot: None,
                record: record.clone(),
                reason: "unique constraint violation".to_string(),
                quarantined_at_unix_secs: PersistedQuarantinedDag::now_unix_secs(),
            },
            &Arc::new(crate::sync::pending_store::PersistedView::default()),
        )
        .await
        .expect("persist quarantine record");
    pending_store
        .put(&root, &record)
        .await
        .expect("persist live leftover record");

    manager
        .install_pending_dag_store(pending_store.clone())
        .await;

    // Pins the restart-hydration property the e2e composition fence no
    // longer covers: the in-memory gauge is rebuilt from load_quarantined.
    assert_eq!(manager.quarantined_pending_count(), 1);

    let restored = manager.resync_persisted_pending_dags().await;

    assert_eq!(restored, 0, "a quarantined root must not be re-registered");
    assert_eq!(
        manager.pending_dag_count(),
        0,
        "in-memory pending map must stay empty for a quarantined root"
    );
    assert!(
        pending_store.load_all().await.unwrap().is_empty(),
        "the resync sweep must delete the live leftover record"
    );
    assert!(
        pending_store
            .load_quarantined()
            .await
            .unwrap()
            .iter()
            .any(|(cid, _)| *cid == root),
        "the quarantine record itself must survive the sweep"
    );
    assert!(
        events.try_recv().is_err(),
        "no DagNeedsFetch/DagReady must be emitted for a quarantined root"
    );
}

/// An ordinary resync tick expires evidence even when all known durable
/// roots already have live entries. The rejected root's legacy leftover
/// goes with the evidence rather than being re-driven.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
async fn resync_expires_quarantined_leftover_without_redriving() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedQuarantinedDag};

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, mut events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());

    let root = test_cid(1);
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    manager
        .install_pending_dag_store(pending_store.clone())
        .await;

    let (leaf, _) = lww_leaf("name");
    let (live_root, bytes) = composite_node("name", leaf, 1);
    manager
        .process_pushlog(
            &broadcast("live", live_root, bytes),
            Some("peer"),
            false,
            None,
        )
        .await
        .expect("ack the unrelated live registration");
    // Consume the initial forced tick before there is evidence to expire.
    assert_eq!(manager.resync_persisted_pending_dags().await, 0);

    let record = leftover_record();
    pending_store
        .quarantine(
            &root,
            &PersistedQuarantinedDag {
                slot: None,
                record: record.clone(),
                reason: "unique constraint violation".to_string(),
                // Long past the retention window.
                quarantined_at_unix_secs: 1,
            },
            &manager.persisted,
        )
        .await
        .expect("persist quarantine record");
    pending_store
        .put(&root, &record)
        .await
        .expect("persist live leftover record");

    assert_eq!(manager.quarantined_pending_count(), 1);
    let restored = manager.resync_persisted_pending_dags().await;

    assert_eq!(restored, 0, "a rejected root must not be re-registered");
    assert_eq!(manager.pending_dag_cids(), vec![live_root]);
    assert_eq!(
        pending_store
            .load_all()
            .await
            .unwrap()
            .into_iter()
            .map(|(root, _)| root)
            .collect::<Vec<_>>(),
        vec![live_root],
        "only the unrelated live registration survives"
    );
    assert!(
        pending_store.load_quarantined().await.unwrap().is_empty(),
        "the expired evidence goes"
    );
    assert_eq!(manager.quarantined_pending_count(), 0);
    assert!(
        events.try_recv().is_err(),
        "no DagNeedsFetch/DagReady must be emitted for a rejected root"
    );
}

fn leftover_record() -> crate::sync::pending_store::PersistedPendingDag {
    crate::sync::pending_store::PersistedPendingDag {
        doc_id: "doc".to_string(),
        collection_id: "collection".to_string(),
        head_priority: None,
        creator: "creator".to_string(),
        source_peer: Some("peer".to_string()),
        alternate_providers: Vec::new(),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
    }
}

/// Evidence evicted under the byte bound takes a leftover of its root with
/// it, so a sweep after the eviction does not re-drive a root whose only
/// rejection marker is gone.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.recovery")]
async fn resync_does_not_restore_evicted_quarantine_leftover() {
    use crate::sync::pending_store::{
        PendingDagStorage, PendingDagStore, PersistedQuarantinedDag, PersistedView,
    };

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, mut events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    let view = Arc::new(PersistedView::default());
    let now = PersistedQuarantinedDag::now_unix_secs();

    // An earlier build's crash leftover: the oldest evidence, and the live
    // record it had not deleted yet.
    let root = test_cid(1);
    let evidence = PersistedQuarantinedDag {
        slot: None,
        record: leftover_record(),
        reason: "unique constraint violation".to_string(),
        quarantined_at_unix_secs: now - 10,
    };
    pending_store
        .quarantine(&root, &evidence, &view)
        .await
        .unwrap();
    pending_store.put(&root, &leftover_record()).await.unwrap();

    // A newer record one byte too large to fit beside it evicts it.
    let other = test_cid(2);
    let newer = evicting(&root, &evidence, &other);
    pending_store
        .quarantine(&other, &newer, &view)
        .await
        .unwrap();
    assert!(
        !pending_store.is_quarantined(&root).await.unwrap(),
        "the leftover's evidence was evicted"
    );

    manager
        .install_pending_dag_store(pending_store.clone())
        .await;
    let restored = manager.resync_persisted_pending_dags().await;

    assert_eq!(restored, 0, "a rejected root must not be re-registered");
    assert!(
        pending_store.load_all().await.unwrap().is_empty(),
        "the leftover went with its evidence"
    );
    assert!(
        events.try_recv().is_err(),
        "no DagNeedsFetch/DagReady must be emitted for a rejected root"
    );
}

/// A re-push the store admitted after its root was quarantined is
/// acknowledged work, not a leftover of the rejection: a sweep keeps it.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.recovery")]
async fn resync_keeps_admitted_repush_of_quarantined_root() {
    use crate::sync::pending_store::{
        Admission, PendingDagStorage, PendingDagStore, PersistedQuarantinedDag, PersistedView,
        Registration,
    };

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    let view = Arc::new(PersistedView::default());

    let root = test_cid(1);
    pending_store
        .quarantine(
            &root,
            &PersistedQuarantinedDag {
                slot: None,
                record: leftover_record(),
                reason: "unique constraint violation".to_string(),
                quarantined_at_unix_secs: PersistedQuarantinedDag::now_unix_secs(),
            },
            &view,
        )
        .await
        .unwrap();
    let record = leftover_record();
    assert_eq!(
        pending_store
            .register(
                Registration {
                    root,
                    parents: &[],
                    record: &record,
                    capacity: Some(4),
                    peer_capacity: 4,
                },
                &view,
            )
            .await
            .unwrap(),
        Admission::Registered { retired: None }
    );

    manager
        .install_pending_dag_store(pending_store.clone())
        .await;
    manager.resync_persisted_pending_dags().await;

    assert!(
        pending_store
            .load_all()
            .await
            .unwrap()
            .iter()
            .any(|(kept, _)| *kept == root),
        "an admitted re-push is not deleted as a leftover"
    );
}

/// What a [`FallbackStore`] changes in the store, once.
enum AfterSnapshot {
    /// Quarantines this root with this record.
    Quarantine(Cid, crate::sync::pending_store::PersistedQuarantinedDag),
    /// Registers this root again, as a re-push.
    Repush(Cid, crate::sync::pending_store::PersistedPendingDag),
}

/// When a [`FallbackStore`] makes its change.
#[derive(PartialEq)]
enum Hook {
    /// Right after the snapshot a resync re-drives; its sweep never commits,
    /// so a resync re-drives that snapshot.
    Snapshot,
    /// Right after a resync has found a root restorable; its sweep commits.
    Restorable,
}

/// A store that changes itself once, at a chosen point of a resync.
struct FallbackStore {
    inner: crate::sync::pending_store::PendingDagStore,
    after: AfterSnapshot,
    hook: Hook,
    done: std::sync::atomic::AtomicBool,
}

impl FallbackStore {
    async fn change_once(&self) -> crate::error::Result<()> {
        use crate::sync::pending_store::{PendingDagStorage, Registration};
        if self.done.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        let view = Arc::new(PersistedView::default());
        match &self.after {
            AfterSnapshot::Quarantine(root, entry) => {
                self.inner.quarantine(root, entry, &view).await?;
            }
            AfterSnapshot::Repush(root, record) => {
                self.inner
                    .register(
                        Registration {
                            root: *root,
                            parents: &[],
                            record,
                            capacity: Some(4),
                            peer_capacity: 4,
                        },
                        &view,
                    )
                    .await?;
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::sync::pending_store::PendingDagStorage for FallbackStore {
    async fn register(
        &self,
        registration: crate::sync::pending_store::Registration<'_>,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<crate::sync::pending_store::Admission> {
        self.inner.register(registration, view).await
    }

    async fn remove(
        &self,
        root_cid: &Cid,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<bool> {
        self.inner.remove(root_cid, view).await
    }

    async fn quarantine(
        &self,
        root_cid: &Cid,
        entry: &crate::sync::pending_store::PersistedQuarantinedDag,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<bool> {
        self.inner.quarantine(root_cid, entry, view).await
    }

    async fn sweep(
        &self,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<Vec<(Cid, crate::sync::pending_store::PersistedPendingDag)>> {
        if self.hook == Hook::Snapshot {
            return Err(crate::error::Error::Storage(
                "the store is busy".to_string(),
            ));
        }
        self.inner.sweep(view).await
    }

    async fn put(
        &self,
        root_cid: &Cid,
        record: &crate::sync::pending_store::PersistedPendingDag,
    ) -> crate::error::Result<()> {
        self.inner.put(root_cid, record).await
    }

    async fn load_all(
        &self,
    ) -> crate::error::Result<Vec<(Cid, crate::sync::pending_store::PersistedPendingDag)>> {
        let snapshot = self.inner.load_all().await?;
        if self.hook == Hook::Snapshot {
            self.change_once().await?;
        }
        Ok(snapshot)
    }

    async fn expire_quarantined(
        &self,
        now_unix_secs: u64,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<usize> {
        self.inner.expire_quarantined(now_unix_secs, view).await
    }

    async fn is_quarantined(&self, root_cid: &Cid) -> crate::error::Result<bool> {
        self.inner.is_quarantined(root_cid).await
    }

    async fn restorable(
        &self,
        root_cid: &Cid,
    ) -> crate::error::Result<Option<crate::sync::pending_store::PersistedPendingDag>> {
        let current = self.inner.restorable(root_cid).await?;
        if self.hook == Hook::Restorable {
            self.change_once().await?;
        }
        Ok(current)
    }

    async fn upgrade_head_priority(
        &self,
        root_cid: &Cid,
        head_priority: u64,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<bool> {
        self.inner
            .upgrade_head_priority(root_cid, head_priority, view)
            .await
    }

    async fn quarantined_count(&self) -> crate::error::Result<usize> {
        self.inner.quarantined_count().await
    }

    async fn load_quarantined(
        &self,
    ) -> crate::error::Result<Vec<(Cid, crate::sync::pending_store::PersistedQuarantinedDag)>> {
        self.inner.load_quarantined().await
    }

    async fn remove_quarantined(
        &self,
        root_cid: &Cid,
        view: &Arc<PersistedView>,
    ) -> crate::error::Result<()> {
        self.inner.remove_quarantined(root_cid, view).await
    }
}

/// A store holding `root`'s quarantine record, stamped `age` seconds ago,
/// and the live record an earlier build left beside it.
async fn store_with_leftover(
    root: Cid,
    age: u64,
) -> (
    crate::sync::pending_store::PendingDagStore,
    crate::sync::pending_store::PersistedQuarantinedDag,
) {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedQuarantinedDag};
    let store = PendingDagStore::new(Arc::new(RegolithStore::in_memory().unwrap()));
    let evidence = PersistedQuarantinedDag {
        slot: None,
        record: leftover_record(),
        reason: "unique constraint violation".to_string(),
        quarantined_at_unix_secs: PersistedQuarantinedDag::now_unix_secs() - age,
    };
    store
        .quarantine(&root, &evidence, &Arc::new(PersistedView::default()))
        .await
        .unwrap();
    store.put(&root, &leftover_record()).await.unwrap();
    (store, evidence)
}

/// A quarantine record one byte too large to fit beside `beside`, `root`'s.
fn evicting(
    root: &Cid,
    beside: &crate::sync::pending_store::PersistedQuarantinedDag,
    other: &Cid,
) -> crate::sync::pending_store::PersistedQuarantinedDag {
    use crate::sync::pending_store::{PersistedQuarantinedDag, MAX_QUARANTINED_BYTES};
    use storage::corekv::Key;
    use storage::keys::systemstore::P2PQuarantinedDagKey;
    let footprint = |root: &Cid, entry: &PersistedQuarantinedDag| {
        P2PQuarantinedDagKey::new(root.to_string()).bytes().len()
            + crate::sync::pending_store::encode_evidence(entry)
                .unwrap()
                .len()
    };
    let target = MAX_QUARANTINED_BYTES - footprint(root, beside) + 1;
    let mut entry = PersistedQuarantinedDag {
        slot: None,
        record: leftover_record(),
        reason: "x".repeat(MAX_QUARANTINED_BYTES / 2),
        quarantined_at_unix_secs: PersistedQuarantinedDag::now_unix_secs(),
    };
    let short = target - footprint(other, &entry);
    entry.reason.push_str(&"x".repeat(short));
    assert_eq!(footprint(other, &entry), target);
    entry
}

/// A resync whose sweep did not commit re-drives a snapshot. A leftover in
/// that snapshot whose quarantine record is evicted, taking the leftover with
/// it, before the re-drive is not restored from the stale copy.
#[nuclei::test]
async fn resync_skips_leftover_evicted_after_sweep() {
    use crate::sync::pending_store::PendingDagStorage;

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, mut events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    let root = test_cid(1);
    let (inner, evidence) = store_with_leftover(root, 10).await;
    let other = test_cid(2);
    let store = Arc::new(FallbackStore {
        inner,
        after: AfterSnapshot::Quarantine(other, evicting(&root, &evidence, &other)),
        hook: Hook::Snapshot,
        done: std::sync::atomic::AtomicBool::new(false),
    });

    manager.install_pending_dag_store(store.clone()).await;
    let restored = manager.resync_persisted_pending_dags().await;

    assert!(
        !store.is_quarantined(&root).await.unwrap(),
        "the leftover's evidence was evicted after the snapshot"
    );
    assert_eq!(restored, 0, "the stale copy is not restored");
    assert_eq!(manager.pending_dag_count(), 0);
    assert!(store.load_all().await.unwrap().is_empty());
    assert!(
        events.try_recv().is_err(),
        "no DagNeedsFetch/DagReady must be emitted for a rejected root"
    );
}

/// A re-push that commits after a resync read a leftover is not deleted on
/// what that read saw: the record is the re-push's now, and it stays.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.recovery")]
async fn resync_cleanup_preserves_concurrent_repush() {
    use crate::sync::pending_store::PendingDagStorage;

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    let root = test_cid(1);
    let (inner, _) = store_with_leftover(root, 10).await;
    let store = Arc::new(FallbackStore {
        inner,
        after: AfterSnapshot::Repush(root, leftover_record()),
        hook: Hook::Snapshot,
        done: std::sync::atomic::AtomicBool::new(false),
    });

    manager.install_pending_dag_store(store.clone()).await;
    manager.resync_persisted_pending_dags().await;

    assert!(
        store.restorable(&root).await.unwrap().is_some(),
        "the record is the admitted re-push's"
    );
    assert!(
        store
            .load_all()
            .await
            .unwrap()
            .iter()
            .any(|(kept, _)| *kept == root),
        "the re-push is not deleted on an earlier read"
    );
}

/// Installing a store that holds a leftover retires it in the sweep that
/// builds the view, so the view never holds it and a PushLog re-push of the
/// root is registered, not answered as already covered; the re-push then
/// survives a resync.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.recovery")]
async fn pushlog_repush_of_legacy_leftover_remains_recoverable() {
    use crate::sync::pending_store::PendingDagStorage;

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    let (leaf, _) = lww_leaf("name");
    let (root, bytes) = composite_node("name", leaf, 1);
    let (store, _) = store_with_leftover(root, 10).await;
    let store = Arc::new(store);

    manager.install_pending_dag_store(store.clone()).await;
    assert_eq!(
        manager.persisted_pending_count(),
        0,
        "the view holds no leftover a re-push could be covered by"
    );

    manager
        .process_pushlog(
            &broadcast("doc", root, bytes),
            Some("repush-peer"),
            false,
            None,
        )
        .await
        .expect("ack the ordinary PushLog re-push");
    let record = store
        .restorable(&root)
        .await
        .unwrap()
        .expect("the ack leaves a durable recovery obligation");
    assert_eq!(record.source_peer.as_deref(), Some("repush-peer"));
    assert!(store.is_quarantined(&root).await.unwrap());
    assert!(manager.clear_pending_dag(&root));
    assert_eq!(manager.resync_persisted_pending_dags().await, 1);
    assert_eq!(store.load_all().await.unwrap(), vec![(root, record)]);
    let restored = manager
        .pending_dag_snapshot(&root)
        .expect("re-push restored");
    assert!(restored.is_recovery_registered);
    assert_eq!(restored.missing, RapidHashSet::from_iter([leaf]));
    assert!(store.is_quarantined(&root).await.unwrap());
}

/// A store written before quarantine was bounded may hold more evidence than
/// either bound allows. Installation trims it to the newest records within
/// both bounds, before any quarantine write could.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.count")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
async fn install_bounds_legacy_quarantine() {
    use crate::sync::pending_store::{
        PendingDagStorage, PendingDagStore, PersistedQuarantinedDag, MAX_QUARANTINED_BYTES,
        MAX_QUARANTINED_DAGS,
    };
    use storage::corekv::{Key, Store};
    use storage::keys::systemstore::P2PQuarantinedDagKey;
    use storage::stores::Systemstore;

    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    // More than one page of retention over the count bound.
    let over = MAX_QUARANTINED_DAGS + 300;
    let now = PersistedQuarantinedDag::now_unix_secs();
    let mut txn = Systemstore::new(Arc::clone(&inner))
        .new_txn(false)
        .await
        .unwrap();
    for index in 0..over {
        let root = test_cid(10_000 + index);
        let evidence = PersistedQuarantinedDag {
            slot: None,
            record: leftover_record(),
            reason: "unique constraint violation".to_string(),
            // Older first, all within retention.
            quarantined_at_unix_secs: now - (over - index) as u64,
        };
        txn.set(
            &P2PQuarantinedDagKey::new(root.to_string()).bytes(),
            &evidence.to_bytes().unwrap(),
        )
        .await
        .unwrap();
    }
    txn.commit().await.unwrap();
    let store = Arc::new(PendingDagStore::new(Arc::clone(&inner)));
    assert_eq!(store.load_quarantined().await.unwrap().len(), over);

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    manager.install_pending_dag_store(store.clone()).await;

    let kept = store.load_quarantined().await.unwrap();
    assert_eq!(kept.len(), MAX_QUARANTINED_DAGS, "the count bound holds");
    for index in 0..300 {
        let oldest = test_cid(10_000 + index);
        assert!(
            kept.iter().all(|(root, _)| *root != oldest),
            "the oldest go first"
        );
    }
    let (count, bytes) = raw_quarantine(&inner).await;
    assert_eq!(count, MAX_QUARANTINED_DAGS);
    assert!(
        bytes <= MAX_QUARANTINED_BYTES,
        "the byte bound holds, as stored"
    );
    assert_eq!(manager.quarantined_pending_count(), MAX_QUARANTINED_DAGS);
}

/// The quarantine keyspace as stored: how many records, and their keys and
/// values in bytes, whether or not they decode.
async fn raw_quarantine(inner: &Arc<RegolithStore>) -> (usize, usize) {
    use storage::corekv::{IterOptions, Reader, Store};
    use storage::keys::systemstore::P2PQuarantinedDagKey;
    use storage::stores::Systemstore;
    let txn = Systemstore::new(Arc::clone(inner))
        .new_txn(true)
        .await
        .unwrap();
    let mut iter = txn
        .iterator(
            IterOptions::new().with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix()),
        )
        .await
        .unwrap();
    let (mut count, mut bytes) = (0, 0);
    while let Some(pair) = iter.next().await.unwrap() {
        count += 1;
        bytes += pair.key.len() + pair.value.len();
    }
    iter.close().await.unwrap();
    txn.discard();
    (count, bytes)
}

/// Evidence this build cannot decode still takes its stored bytes. Installed
/// with such a value larger than the whole byte bound, the store trims the
/// raw keyspace within its bounds and keeps the readable evidence.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.legacy")]
async fn install_bounds_raw_quarantine_bytes() {
    use crate::sync::pending_store::{
        PendingDagStorage, PendingDagStore, PersistedQuarantinedDag, MAX_QUARANTINED_BYTES,
    };
    use storage::corekv::{Key, Store};
    use storage::keys::systemstore::P2PQuarantinedDagKey;
    use storage::stores::Systemstore;

    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let mut txn = Systemstore::new(Arc::clone(&inner))
        .new_txn(false)
        .await
        .unwrap();
    let unreadable = test_cid(20_000);
    txn.set(
        &P2PQuarantinedDagKey::new(unreadable.to_string()).bytes(),
        &vec![0xff; MAX_QUARANTINED_BYTES + 4096],
    )
    .await
    .unwrap();
    let readable = [test_cid(20_001), test_cid(20_002)];
    for root in &readable {
        let evidence = PersistedQuarantinedDag {
            slot: None,
            record: leftover_record(),
            reason: "unique constraint violation".to_string(),
            quarantined_at_unix_secs: PersistedQuarantinedDag::now_unix_secs(),
        };
        txn.set(
            &P2PQuarantinedDagKey::new(root.to_string()).bytes(),
            &evidence.to_bytes().unwrap(),
        )
        .await
        .unwrap();
    }
    txn.commit().await.unwrap();
    let store = Arc::new(PendingDagStore::new(Arc::clone(&inner)));

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    manager.install_pending_dag_store(store.clone()).await;

    let (count, bytes) = raw_quarantine(&inner).await;
    assert!(
        bytes <= MAX_QUARANTINED_BYTES,
        "the stored keyspace fits: {bytes}"
    );
    assert_eq!(count, readable.len());
    for root in &readable {
        assert!(store.is_quarantined(root).await.unwrap());
    }
}

/// The gauge starts from every retained quarantine record, as every drop
/// counts each record it deletes: dropping one root's record-less evidence
/// leaves the readable root beside it counted.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn dropping_undecodable_evidence_preserves_other_root_count() {
    use crate::sync::pending_store::{
        PendingDagStorage, PendingDagStore, PersistedQuarantinedDag, Registration,
    };
    use storage::corekv::{Key, Store};
    use storage::keys::systemstore::P2PQuarantinedDagKey;
    use storage::stores::Systemstore;

    #[derive(serde::Serialize)]
    struct NoRecord {
        reason: String,
        quarantined_at_unix_secs: u64,
        slot: Option<u64>,
    }
    let now = PersistedQuarantinedDag::now_unix_secs();
    let (readable, recordless) = (test_cid(40_000), test_cid(40_001));
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let mut txn = Systemstore::new(Arc::clone(&inner))
        .new_txn(false)
        .await
        .unwrap();
    let evidence = PersistedQuarantinedDag {
        slot: None,
        record: leftover_record(),
        reason: "unique constraint violation".to_string(),
        quarantined_at_unix_secs: now,
    };
    txn.set(
        &P2PQuarantinedDagKey::new(readable.to_string()).bytes(),
        &evidence.to_bytes().unwrap(),
    )
    .await
    .unwrap();
    let value = defra_core::cbor::to_vec(&NoRecord {
        reason: "terminal".to_string(),
        quarantined_at_unix_secs: now,
        slot: None,
    })
    .unwrap();
    assert!(PersistedQuarantinedDag::from_bytes(&value).is_err());
    txn.set(
        &P2PQuarantinedDagKey::new(recordless.to_string()).bytes(),
        &value,
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    let store = Arc::new(PendingDagStore::new(Arc::clone(&inner)));

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    manager.install_pending_dag_store(store.clone()).await;
    assert_eq!(
        manager.quarantined_pending_count(),
        2,
        "every record counts"
    );

    // The record-less root's re-push, removed: its evidence goes with it.
    store
        .register(
            Registration {
                root: recordless,
                parents: &[],
                record: &leftover_record(),
                capacity: Some(4),
                peer_capacity: 4,
            },
            &manager.persisted,
        )
        .await
        .unwrap();
    assert!(store.remove(&recordless, &manager.persisted).await.unwrap());

    assert!(!store.is_quarantined(&recordless).await.unwrap());
    assert!(store.is_quarantined(&readable).await.unwrap());
    assert_eq!(
        manager.quarantined_pending_count(),
        1,
        "the readable root still counts"
    );
}

/// A quarantine that commits after a resync found a legacy record restorable,
/// and before its head-priority upgrade, wins: the upgrade neither writes the
/// record back nor makes it a re-push, and the root stays rejected.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.recovery")]
async fn resync_priority_upgrade_does_not_revive_quarantined_root() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedQuarantinedDag};

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    // The root block is local, so its priority decodes and the record, written
    // before records carried one, is due the upgrade.
    let (leaf, _) = lww_leaf("name");
    let (root, bytes) = composite_node("name", leaf, 5);
    manager
        .blockstore
        .put(&root, &bytes)
        .await
        .expect("store root");
    let inner = PendingDagStore::new(Arc::new(RegolithStore::in_memory().unwrap()));
    inner.put(&root, &leftover_record()).await.unwrap();
    let store = Arc::new(FallbackStore {
        inner,
        after: AfterSnapshot::Quarantine(
            root,
            PersistedQuarantinedDag {
                slot: None,
                record: leftover_record(),
                reason: "unique constraint violation".to_string(),
                quarantined_at_unix_secs: PersistedQuarantinedDag::now_unix_secs(),
            },
        ),
        hook: Hook::Restorable,
        done: std::sync::atomic::AtomicBool::new(false),
    });

    manager.install_pending_dag_store(store.clone()).await;
    let restored = manager.resync_persisted_pending_dags().await;

    assert_eq!(restored, 0, "a root quarantined since is not restored");
    assert!(
        manager.pending_dag_snapshot(&root).is_none(),
        "nor taken into memory"
    );

    assert!(
        store.is_quarantined(&root).await.unwrap(),
        "the quarantine won the race"
    );
    assert!(
        store.load_all().await.unwrap().is_empty(),
        "no live record came back"
    );
}

/// Slotless evidence for `root` stamped at `stamp`, padded so its stored key
/// and value take exactly `bytes`.
fn sized_evidence(
    root: &Cid,
    stamp: u64,
    bytes: usize,
) -> crate::sync::pending_store::PersistedQuarantinedDag {
    use storage::corekv::Key;
    use storage::keys::systemstore::P2PQuarantinedDagKey;
    let key = P2PQuarantinedDagKey::new(root.to_string()).bytes().len();
    // Half the target keeps the reason's length header one size throughout.
    let mut entry = crate::sync::pending_store::PersistedQuarantinedDag {
        slot: None,
        record: leftover_record(),
        reason: "x".repeat(bytes / 2),
        quarantined_at_unix_secs: stamp,
    };
    let short = bytes - key - entry.to_bytes().unwrap().len();
    entry.reason.push_str(&"x".repeat(short));
    assert_eq!(key + entry.to_bytes().unwrap().len(), bytes);
    entry
}

/// Fresh, readable evidence well under the count bound whose stored size
/// alone exceeds the byte bound is trimmed at installation: the newest
/// records that fit are kept, the older ones go.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
async fn install_trims_fresh_quarantine_by_bytes_alone() {
    use crate::sync::pending_store::{
        PendingDagStorage, PendingDagStore, PersistedQuarantinedDag, MAX_QUARANTINED_BYTES,
    };
    use storage::corekv::{Key, Store};
    use storage::keys::systemstore::P2PQuarantinedDagKey;
    use storage::stores::Systemstore;

    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let mut txn = Systemstore::new(Arc::clone(&inner))
        .new_txn(false)
        .await
        .unwrap();
    // Two of these fit the byte bound together; three do not.
    let size = MAX_QUARANTINED_BYTES / 3 + 64;
    let now = PersistedQuarantinedDag::now_unix_secs();
    let roots: Vec<Cid> = (0..4).map(|index| test_cid(30_000 + index)).collect();
    for (age, root) in roots.iter().rev().enumerate() {
        let evidence = sized_evidence(root, now - 1 - age as u64, size);
        txn.set(
            &P2PQuarantinedDagKey::new(root.to_string()).bytes(),
            &evidence.to_bytes().unwrap(),
        )
        .await
        .unwrap();
    }
    txn.commit().await.unwrap();
    let store = Arc::new(PendingDagStore::new(Arc::clone(&inner)));

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
    manager.install_pending_dag_store(store.clone()).await;

    let (count, bytes) = raw_quarantine(&inner).await;
    assert_eq!(count, 2, "the newest two fit");
    assert!(bytes <= MAX_QUARANTINED_BYTES);
    // The last root is the newest.
    for (index, root) in roots.iter().enumerate() {
        assert_eq!(
            store.is_quarantined(root).await.unwrap(),
            index >= 2,
            "root {index}: the newest are kept, the oldest go"
        );
    }
}

#[nuclei::test(start_paused = true)]
async fn resync_restore_leaves_root_due_and_discards_volatile_continuation() {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore, PersistedPendingDag};

    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let peer_state = Arc::new(PeerStateTracker::new());
    let (manager, mut events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());

    // The root's block is never put in the blockstore, so the resync
    // sweep falls back to treating the root itself as missing and takes
    // the DagNeedsFetch (non-empty `missing`) path.
    let root = test_cid(1);
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    pending_store
        .put(
            &root,
            &PersistedPendingDag {
                doc_id: "doc".to_string(),
                collection_id: "collection".to_string(),
                head_priority: None,
                creator: "creator".to_string(),
                source_peer: Some("peer".to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
            },
        )
        .await
        .expect("persist pending dag record");

    manager
        .install_pending_dag_store(pending_store.clone())
        .await;

    let restored = manager.resync_persisted_pending_dags().await;
    assert_eq!(restored, 1);

    assert!(
        events.try_recv().is_err(),
        "restart restore must not dispatch outside the receiver clock"
    );
    let claimed = manager.claim_due_pending_dag_retries(crate::rt::time::Instant::now());
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].0, root);
    assert!(manager
        .claim_due_pending_dag_retries(crate::rt::time::Instant::now())
        .is_empty());

    manager.schedule_pending_merge_continuation(&root);
    assert!(
        manager
            .pending_dag_snapshot(&root)
            .unwrap()
            .merge_continuation
    );
    // A restart loses the in-memory entry and keeps the durable record.
    manager.pending_dags.update(|pending| pending.remove(&root));
    assert!(manager.pending_dag_snapshot(&root).is_none());
    assert_eq!(pending_store.load_all().await.unwrap().len(), 1);
    assert_eq!(manager.resync_persisted_pending_dags().await, 1);
    let restored = manager.pending_dag_snapshot(&root).unwrap();
    assert!(!restored.merge_continuation);
    assert!(
        restored.missing.contains(&root),
        "restore validates availability again"
    );
}

fn broadcast(doc_id: &str, cid: Cid, block: Vec<u8>) -> crate::message::PushLogBroadcast {
    crate::message::PushLogBroadcast::new(
        doc_id.to_string(),
        bytes::Bytes::from(cid.to_bytes()),
        "collection".to_string(),
        "creator".to_string(),
        bytes::Bytes::from(block),
    )
}

/// A single-slot manager whose slot is held by `peer-1`'s priority-2 head for
/// `doc123`, so every further head arrival meets the global cap.
fn manager_at_global_cap() -> SyncManager {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 1,
        ..Default::default()
    });
    let mut current = pending_dag_from("doc123", Some("peer-1"), Instant::now());
    current.head_priority = Some(2);
    assert!(manager.insert_pending_dag(test_cid(900), current));
    manager
}

/// A lower version of the scope is not thereby an ancestor of its current
/// head: it may be a sibling the current head never fetches. It needs a slot
/// of its own, so at the cap it is shed and the sender keeps its marker.
#[nuclei::test]
async fn at_global_cap_an_older_scope_head_needs_its_own_slot() {
    let manager = manager_at_global_cap();
    let (leaf_cid, _) = lww_leaf("name");
    let (older_cid, older_bytes) = composite_node("name", leaf_cid, 1);

    let result = manager
        .process_pushlog(
            &broadcast("doc123", older_cid, older_bytes),
            Some("peer-1"),
            false,
            None,
        )
        .await;
    assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
    assert_eq!(manager.pending_dag_count(), 1);
    assert_eq!(
        manager.diagnostics().snapshot().pending_dag_capacity_shed,
        1
    );
}

/// A descendant no registered root waits on carries no receiver obligation, so
/// the cap holds: otherwise a peer could push unlimited unrelated non-head
/// blocks into storage while the registry is full.
#[nuclei::test]
async fn at_global_cap_an_unawaited_descendant_is_shed() {
    let manager = manager_at_global_cap();
    let (leaf_cid, leaf_bytes) = lww_leaf("name");

    let result = manager
        .process_pushlog(
            &broadcast("doc789", leaf_cid, leaf_bytes),
            Some("peer-2"),
            false,
            None,
        )
        .await;
    assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
    assert!(!manager
        .blockstore
        .has(&leaf_cid)
        .await
        .expect("blockstore lookup"));
    assert_eq!(manager.pending_dag_count(), 1);
    assert_eq!(
        manager.diagnostics().snapshot().pending_dag_capacity_shed,
        1
    );
}

/// Malformed DAG-CBOR decodes as a descendant, so a CID-valid block of garbage
/// would clear block verification. Only the cap keeps it out of storage.
#[nuclei::test]
async fn at_global_cap_a_cid_valid_malformed_block_is_shed() {
    let manager = manager_at_global_cap();
    let garbage = vec![0xff; 4 * 1024 * 1024];
    let garbage_cid =
        defra_core::block::generate_cid_from_bytes(&garbage).expect("generate garbage cid");

    let result = manager
        .process_pushlog(
            &broadcast("doc789", garbage_cid, garbage),
            Some("peer-2"),
            false,
            None,
        )
        .await;
    assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
    assert!(!manager
        .blockstore
        .has(&garbage_cid)
        .await
        .expect("blockstore lookup"));
    assert_eq!(
        manager.diagnostics().snapshot().pending_dag_capacity_shed,
        1
    );
}

#[nuclei::test]
async fn at_global_cap_a_genuinely_new_head_is_shed() {
    let manager = manager_at_global_cap();
    let (leaf_cid, _) = lww_leaf("name");
    let (new_cid, new_bytes) = composite_node("name", leaf_cid, 1);

    let result = manager
        .process_pushlog(
            &broadcast("doc456", new_cid, new_bytes),
            Some("peer-2"),
            false,
            None,
        )
        .await;
    assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
    assert!(!manager
        .blockstore
        .has(&new_cid)
        .await
        .expect("blockstore lookup"));
    assert_eq!(manager.pending_dag_count(), 1);
    assert_eq!(
        manager.diagnostics().snapshot().pending_dag_capacity_shed,
        1
    );
}

/// Advancing a full window retains existing links, fills free slots in
/// discovery order, and records omitted dependencies for later lookup.
#[test]
fn a_skipped_refill_records_the_omission() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_frontier_per_root: 2,
        ..SyncConfig::default()
    });
    let root = test_cid(0);
    let arrival = test_cid(1);
    let mut links = [test_cid(2), test_cid(3), test_cid(4)];
    links.sort();
    let [skipped, indexed, retained] = links;
    let mut dag = pending_dag("incremental", Instant::now());
    dag.missing.extend([arrival, retained]);
    assert!(manager.insert_pending_dag(root, dag));
    assert!(
        !manager.pending_dag_snapshot(&root).unwrap().omitted_links,
        "both known links fit the window"
    );

    // The arrival reveals two lower CIDs, but only one free slot. Discovery
    // order, not CID order, decides which takes that slot.
    manager
        .pending_dags
        .update(|p| p.advance_waiters(&arrival, &[indexed, skipped], false));
    let dag = manager.pending_dag_snapshot(&root).unwrap();
    assert_eq!(dag.missing.len(), 2);
    assert!(dag.missing.contains(&retained) && dag.missing.contains(&indexed));
    assert!(dag.omitted_links, "the skipped link is recorded");

    // A replacement that fits exactly ends the omission.
    manager.update_pending_dag_missing_if_current(
        &root,
        dag.inserted_at,
        [skipped, retained].into_iter().collect(),
    );
    assert!(
        !manager.pending_dag_snapshot(&root).unwrap().omitted_links,
        "everything fits again"
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
async fn at_global_cap_only_an_omitted_empty_window_needs_a_probe() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 2,
        max_pending_frontier_per_root: 1,
        ..Default::default()
    });
    let (leaf, data) = lww_leaf("field");
    let complete = pending_dag_from("complete", Some("other-peer"), Instant::now());
    assert!(manager.insert_pending_dag(test_cid(0), complete));
    // An expired deadline only matters if there is a candidate to read.
    assert!(matches!(
        manager
            .probe_pending(&leaf, "collection", crate::rt::time::Instant::now())
            .await,
        Ok(false)
    ));

    let (parent, parent_data) = composite_node("field", leaf, 1);
    let (root, root_data) = composite_node("parent", parent, 2);
    manager.blockstore.put(&root, &root_data).await.unwrap();
    let mut dag = pending_dag("incomplete", Instant::now());
    dag.missing.insert(parent);
    assert!(manager.insert_pending_dag(root, dag));

    // The parent arrived but its links could not be read. Offer its child
    // before the retry refills the now-empty window.
    manager.blockstore.put(&parent, &parent_data).await.unwrap();
    manager
        .pending_dags
        .update(|p| p.advance_waiters(&parent, &[], true));
    let dag = manager.pending_dag_snapshot(&root).unwrap();
    assert!(dag.missing.is_empty() && dag.omitted_links);
    manager
        .process_pushlog(&broadcast("incomplete", leaf, data), None, true, None)
        .await
        .expect("the omitted dependency is admitted");
    assert!(manager.blockstore.has(&leaf).await.unwrap());
}

#[nuclei::test(start_paused = true)]
async fn an_expired_probe_stops_before_the_first_root_and_inside_a_ready_walk() {
    use crate::sync::manager::links::MISSING_LINK_WALK_PAGE;
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 1,
        ..Default::default()
    });
    let (leaf, _) = lww_leaf("missing");
    let mut child = leaf;
    for priority in 1..=2 * MISSING_LINK_WALK_PAGE {
        let (cid, bytes) = composite_node("child", child, priority);
        manager.blockstore.put(&cid, &bytes).await.unwrap();
        child = cid;
    }
    let (root, data) = composite_node("child", child, 2 * MISSING_LINK_WALK_PAGE + 1);
    manager.blockstore.put(&root, &data).await.unwrap();
    let mut dag = pending_dag("doc123", Instant::now());
    dag.missing.insert(child);
    assert!(manager.insert_pending_dag(root, dag));
    let now = crate::rt::time::Instant::now();
    assert!(matches!(
        manager.probe_pending(&leaf, "collection", now).await,
        Err(Error::PendingDagLookupInconclusive)
    ));
    assert_eq!(
        manager.diagnostics().snapshot().missing_link_walks.blocks,
        0
    );

    // Let the ready walk yield on page one, then expire its deadline so
    // page two must defer the offer rather than report a miss.
    let budget = Duration::from_secs(1);
    let mut probe = std::pin::pin!(manager.probe_pending(&leaf, "collection", now + budget));
    assert!(futures::poll!(&mut probe).is_pending());
    nuclei::time::advance(budget).await;
    assert!(matches!(
        probe.await,
        Err(Error::PendingDagLookupInconclusive)
    ));
    let walks = manager.diagnostics().snapshot().missing_link_walks;
    assert_eq!(walks.preempted, 1);
    assert_eq!(walks.blocks, 2 * MISSING_LINK_WALK_PAGE);
}

#[nuclei::test]
async fn at_global_cap_a_cid_mismatch_does_not_walk_an_omitted_root() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 1,
        max_pending_frontier_per_root: 1,
        ..Default::default()
    });
    let (leaf, _) = lww_leaf("field");
    let (root, bytes) = composite_node("field", leaf, 1);
    manager.blockstore.put(&root, &bytes).await.unwrap();
    let mut dag = pending_dag("doc123", Instant::now());
    dag.missing.extend([leaf, test_cid(2)]);
    assert!(manager.insert_pending_dag(root, dag));
    assert!(manager.pending_dag_snapshot(&root).unwrap().omitted_links);
    let (cid, _) = lww_leaf("another");
    let (_, data) = lww_leaf("different");
    let result = manager
        .process_pushlog(&broadcast("doc123", cid, data), None, true, None)
        .await;
    assert!(matches!(result, Err(Error::BlockCidMismatch { .. })));
    let walks = manager.diagnostics().snapshot().missing_link_walks;
    assert_eq!((walks.completed, walks.blocks), (0, 0));
}

/// An undecidable dependency lookup is an error the caller retries, not the
/// answer "nothing waits on this block".
#[nuclei::test]
async fn an_unreadable_root_is_not_a_missing_dependency() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_frontier_per_root: 1,
        ..SyncConfig::default()
    });
    let root = test_cid(0);
    // A truncated root, so it is a candidate for an omitted link.
    let mut dag = pending_dag("unreadable", Instant::now());
    dag.missing.extend([test_cid(1), test_cid(2)]);
    assert!(manager.insert_pending_dag(root, dag));
    assert!(manager.pending_dag_snapshot(&root).unwrap().omitted_links);

    // The root's own block is not present, so the walk cannot answer.
    assert!(
        manager
            .awaits_block(&test_cid(9), "collection")
            .await
            .is_err(),
        "an unreadable root is an inconclusive lookup, not a negative answer"
    );
}

/// An arrival whose own links could not be established removes itself from the
/// window, and the root stays eligible for what that arrival links.
#[test]
fn an_inconclusive_advance_keeps_the_root_eligible() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_frontier_per_root: 4,
        ..SyncConfig::default()
    });
    let root = test_cid(0);
    let mut dag = pending_dag("inconclusive", Instant::now());
    dag.missing.insert(test_cid(1));
    dag.missing.insert(test_cid(2));
    assert!(manager.insert_pending_dag(root, dag));
    assert!(!manager.pending_dag_snapshot(&root).unwrap().omitted_links);

    // `test_cid(1)` arrives but its links could not be read. The window keeps
    // `test_cid(2)`, so no refill runs and nothing else records the omission.
    let emptied = manager
        .pending_dags
        .update(|p| p.advance_waiters(&test_cid(1), &[], true));
    assert!(emptied.is_empty(), "the window is not empty");
    let dag = manager.pending_dag_snapshot(&root).unwrap();
    assert_eq!(dag.missing.len(), 1, "the sibling stays resident");
    assert!(
        dag.omitted_links,
        "an unread arrival's links are unknown, not absent"
    );

    // A known-complete arrival does not raise the flag.
    let other = test_cid(10);
    let mut dag = pending_dag("complete", Instant::now());
    dag.missing.insert(test_cid(11));
    dag.missing.insert(test_cid(12));
    assert!(manager.insert_pending_dag(other, dag));
    manager
        .pending_dags
        .update(|p| p.advance_waiters(&test_cid(11), &[], false));
    assert!(
        !manager.pending_dag_snapshot(&other).unwrap().omitted_links,
        "a complete arrival says what it adds"
    );
}
