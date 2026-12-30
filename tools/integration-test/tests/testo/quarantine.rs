use std::sync::Arc;

use blockstore::DefraBlockstore;
use cid::Cid;
use defra_core::block::generate_cid_from_bytes;
use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, AdmissionSpec, HoldMerges, NewNode, ReleaseMerges,
    SyncCounters, WaitForPeersEvents,
};
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::{State, TestCase};
use integration_test::ClientType;
use p2p::sync::{
    Admission, PeerStateTracker, PendingDagStorage, PendingDagStore, PersistedPendingDag,
    PersistedQuarantinedDag, PersistedView, Registration, SyncConfig, SyncManager,
};
use serde::Serialize;
use serde_json::json;
use storage::corekv::{IterOptions, Key, Reader, Store};
use storage::keys::systemstore::P2PQuarantinedDagKey;
use storage::stores::Systemstore;
use storage::RegolithStore;
use testo::prelude::{Action, ActionInstance};

const SENDER: &str = "sender";
const RECEIVER: &str = "receiver";
const SDL: &str = "type Rejected { value: Int } type Accepted { value: Int }";
const REJECTION: &str = "replicated documents of Rejected are not valid";
const CAPACITY_REPLY: &str = "at capacity: receiver is saturated, back off";
const BYTE_LIMIT: usize = 4 * 1024 * 1024;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn eventually_on_receiver() -> Common {
    Common {
        eventually: Some(Eventually::default()),
        ..on(RECEIVER)
    }
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.admission")]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
fn a_quarantined_root_still_uses_its_peers_share() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on(SENDER),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                admission: Some(Box::new(AdmissionSpec {
                    max_pending_dags: 1,
                    rate_limit_burst: 500,
                    rate_limit_rate: 50.0,
                    max_active_car_serves: None,
                    deferral_peer_bytes: None,
                    max_doc_sync_request_doc_ids: None,
                })),
                hold_merges: Some(Box::new(HoldMerges("Rejected".into()))),
                common: on(RECEIVER),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: SDL.into(),
                common: on(SENDER),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: SDL.into(),
                common: on(RECEIVER),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on(SENDER),
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: RECEIVER.into(),
                common: on(SENDER),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Rejected".into(),
                doc_map: Some(json!({ "value": 1 })),
                common: on(SENDER),
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_least: [("persisted_pending_dags".into(), 1)].into(),
                common: eventually_on_receiver(),
                ..Default::default()
            }
            .into(),
            ReleaseMerges {
                reject_with: Some(REJECTION.into()),
                common: on(RECEIVER),
                ..Default::default()
            }
            .into(),
            ReleaseMerges {
                reject_with: Some(REJECTION.into()),
                common: on(RECEIVER),
                ..Default::default()
            }
            .into(),
            ReleaseMerges {
                expected_error: Some(
                    "merge hold was already released with a different verdict".into(),
                ),
                common: on(RECEIVER),
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_least: [("quarantined_pending_dags".into(), 1)].into(),
                at_most: [
                    ("quarantined_pending_dags".into(), 1),
                    ("persisted_pending_dags".into(), 0),
                    ("pending_dags".into(), 0),
                    ("pending_dag_capacity_shed".into(), 0),
                ]
                .into(),
                common: eventually_on_receiver(),
                ..Default::default()
            }
            .into(),
            // This root has no rejection rule of its own. The receiver has
            // an empty live queue, but the peer still holds its only place.
            AddDoc {
                collection: "Accepted".into(),
                doc_map: Some(json!({ "value": 2 })),
                common: on(SENDER),
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_least: [("pending_dag_capacity_shed".into(), 1)].into(),
                at_most: [("persisted_pending_dags".into(), 0)].into(),
                common: eventually_on_receiver(),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[derive(Clone, Copy, Debug, Serialize)]
enum QuarantineAction {
    Bounds,
    LegacyOversize,
    OversizedWrite,
    OversizedRepush,
    WriteBounds,
    UnreadableEviction,
    UnpaidSlot,
    UnpaidSlotReply,
    UnpaidParent,
    CorruptCharge,
    IncomingKey,
    SlotStamp,
    ResyncExpiry,
    Expiry,
    Repush,
    GossipRepush,
    RecoveryProvider,
    CapacityReply,
}

impl Action for QuarantineAction {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            match self {
                Self::Bounds => check_bounds().await,
                Self::LegacyOversize => check_legacy_oversize().await,
                Self::OversizedWrite => check_oversized_write().await,
                Self::OversizedRepush => check_oversized_repush().await,
                Self::WriteBounds => check_write_bounds().await,
                Self::UnreadableEviction => check_unreadable_eviction().await,
                Self::UnpaidSlot => check_unpaid_slot().await,
                Self::UnpaidSlotReply => check_unpaid_slot_reply().await,
                Self::UnpaidParent => check_unpaid_parent().await,
                Self::CorruptCharge => check_corrupt_charge().await,
                Self::IncomingKey => check_incoming_key().await,
                Self::SlotStamp => check_slot_stamp().await,
                Self::ResyncExpiry => check_resync_expiry().await,
                Self::Expiry => check_expiry().await,
                Self::Repush => check_repush().await,
                Self::GossipRepush => check_gossip_repush().await,
                Self::RecoveryProvider => check_recovery_provider().await,
                Self::CapacityReply => check_capacity_reply().await,
            }
        });
    }
}

impl QuarantineAction {
    fn run(self) {
        testo::action::execute::<State, Self, Self>(
            State::default(),
            &[ActionInstance::Sync(self)],
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.count")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
fn installation_keeps_the_newest_evidence_within_both_bounds() {
    QuarantineAction::Bounds.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.legacy")]
fn installation_discards_oversized_legacy_evidence_between_eligible_rows() {
    QuarantineAction::LegacyOversize.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.oversized")]
fn oversized_rejection_preserves_other_evidence() {
    QuarantineAction::OversizedWrite.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.oversized")]
fn oversized_repush_keeps_the_retained_evidence_charge() {
    QuarantineAction::OversizedRepush.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.count")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.replacement")]
fn writes_evict_oldest_eligible_evidence_and_protect_replacements() {
    QuarantineAction::WriteBounds.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
fn incoming_key_decides_eviction_at_the_byte_limit() {
    QuarantineAction::IncomingKey.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
fn stamping_a_slot_decides_eviction_at_the_byte_limit() {
    QuarantineAction::SlotStamp.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
fn steady_state_resync_expires_evidence_aged_after_installation() {
    QuarantineAction::ResyncExpiry.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
fn expiry_preserves_recent_evidence_and_returns_the_expired_admission() {
    QuarantineAction::Expiry.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.recovery")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
fn a_repush_holds_its_admission_until_both_claims_are_removed() {
    QuarantineAction::Repush.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
#[mantra_macros::req_test("defra.p2p.gossip_admission")]
fn gossip_drops_an_unpaid_repush_without_covering_the_root() {
    QuarantineAction::GossipRepush.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
fn another_provider_reuses_the_paid_slot_without_spending_its_own_share() {
    QuarantineAction::RecoveryProvider.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
fn writes_evict_unreadable_evidence_before_epoch_evidence() {
    QuarantineAction::UnreadableEviction.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
fn an_unpaid_slot_cannot_admit_a_repush() {
    QuarantineAction::UnpaidSlot.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
fn an_unpaid_slot_returns_the_capacity_reply_on_repush() {
    QuarantineAction::UnpaidSlotReply.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
fn a_live_child_needs_a_fresh_charge_for_an_unpaid_parent() {
    QuarantineAction::UnpaidParent.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
fn resync_counts_readable_payers_without_charging_corrupt_rows() {
    QuarantineAction::CorruptCharge.run();
}

const REGISTERED: Admission = Admission::Registered { retired: None };

struct QuarantineFixture {
    engine: Arc<RegolithStore>,
    store: Arc<PendingDagStore>,
    view: Arc<PersistedView>,
}

impl QuarantineFixture {
    fn new() -> Self {
        let engine = Arc::new(RegolithStore::in_memory().unwrap());
        Self {
            store: Arc::new(PendingDagStore::new(engine.clone())),
            engine,
            view: Arc::default(),
        }
    }

    async fn register(&self, id: u32, capacity: usize, peer_capacity: usize) -> Admission {
        self.store
            .register(
                Registration {
                    root: root(id),
                    parents: &[],
                    record: &record(id),
                    capacity: Some(capacity),
                    peer_capacity,
                },
                &self.view,
            )
            .await
            .unwrap()
    }

    async fn reject(&self, id: u32, stamp: u64) {
        self.store
            .quarantine(&root(id), &evidence(id, stamp), &self.view)
            .await
            .unwrap();
    }

    async fn assert_full(&self, probe: u32, held: usize) {
        // Relax each limit in turn so the other one accounts for the refusal.
        assert_eq!(
            self.register(probe, held, held + 1).await,
            Admission::AtCapacity
        );
        assert_eq!(
            self.register(probe, held + 1, held).await,
            Admission::AtPeerCapacity
        );
    }

    async fn seed_legacy(&self, entries: impl IntoIterator<Item = (Cid, PersistedQuarantinedDag)>) {
        let mut txn = Systemstore::new(self.engine.clone())
            .new_txn(false)
            .await
            .unwrap();
        for (root, entry) in entries {
            let key = P2PQuarantinedDagKey::new(root.to_string()).bytes();
            txn.set(&key, &entry.to_bytes().unwrap()).await.unwrap();
        }
        txn.commit().await.unwrap();
    }

    async fn seed_unpaid_slot(&self, cid: Cid) {
        let mut entry = evidence(0, PersistedQuarantinedDag::now_unix_secs());
        entry.slot = Some(0);
        self.seed_legacy([(cid, entry)]).await;
    }

    async fn stored_usage(&self) -> (usize, usize, usize) {
        let txn = Systemstore::new(self.engine.clone())
            .new_txn(true)
            .await
            .unwrap();
        let mut iter = txn
            .iterator(
                IterOptions::new().with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix()),
            )
            .await
            .unwrap();
        let (mut count, mut keys, mut values) = (0, 0, 0);
        while let Some(pair) = iter.next().await.unwrap() {
            count += 1;
            keys += pair.key.len();
            values += pair.value.len();
        }
        iter.close().await.unwrap();
        txn.discard();
        (count, keys, values)
    }

    async fn install_and_count(&self) -> usize {
        let blocks = Arc::new(DefraBlockstore::new(self.engine.clone(), true));
        let peers = Arc::new(PeerStateTracker::new());
        let (manager, _events) = SyncManager::new(blocks, peers, SyncConfig::default());
        manager.install_pending_dag_store(self.store.clone()).await;
        manager.quarantined_pending_count()
    }
}

fn root(id: u32) -> Cid {
    generate_cid_from_bytes(&id.to_be_bytes()).unwrap()
}

fn record(id: u32) -> PersistedPendingDag {
    PersistedPendingDag {
        doc_id: format!("document-{id}"),
        collection_id: "collection".into(),
        head_priority: None,
        creator: "creator".into(),
        source_peer: Some(SENDER.into()),
        alternate_providers: Vec::new(),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
    }
}

fn evidence(id: u32, quarantined_at_unix_secs: u64) -> PersistedQuarantinedDag {
    PersistedQuarantinedDag {
        record: record(id),
        reason: REJECTION.into(),
        quarantined_at_unix_secs,
        slot: None,
    }
}

async fn check_unpaid_slot() {
    let fixture = QuarantineFixture::new();
    fixture.seed_unpaid_slot(root(0)).await;
    assert_eq!(fixture.register(0, 2, 2).await, Admission::AtPeerCapacity);
    assert!(fixture.store.load_all().await.unwrap().is_empty());
    assert!(fixture.store.is_quarantined(&root(0)).await.unwrap());
}

async fn check_unpaid_slot_reply() {
    let fixture = QuarantineFixture::new();
    let (manager, _events) = SyncManager::new(
        Arc::new(DefraBlockstore::new(fixture.engine.clone(), true)),
        Arc::new(PeerStateTracker::new()),
        SyncConfig::default(),
    );
    manager
        .install_pending_dag_store(fixture.store.clone())
        .await;
    let (cid, head) = pending_head(0);
    fixture.seed_unpaid_slot(cid).await;
    let refused = manager
        .process_pushlog(&head, Some(SENDER), false, None)
        .await
        .unwrap_err();
    assert_eq!(refused.backpressure_reply_message(), Some(CAPACITY_REPLY));
    assert_eq!(manager.persisted_pending_count(), 0);
    assert!(fixture.store.is_quarantined(&cid).await.unwrap());
}

async fn check_corrupt_charge() {
    let fixture = QuarantineFixture::new();
    assert_eq!(fixture.register(0, 2, 2).await, REGISTERED);
    assert_eq!(fixture.register(1, 2, 2).await, REGISTERED);
    let systemstore = Systemstore::new(fixture.engine.clone());
    let mut txn = systemstore.new_txn(false).await.unwrap();
    let key = format!("/p2p/pending_dag_charge/{}", root(0));
    txn.set(key.as_bytes(), b"invalid").await.unwrap();
    txn.commit().await.unwrap();

    fixture.store.sweep(&fixture.view).await.unwrap();
    assert!(fixture.view.contains(&root(0)) && fixture.view.contains(&root(1)));
    assert_eq!(fixture.view.source_count(Some(SENDER)), 1);
    assert_eq!(fixture.view.source_count(None), 0);
}

async fn check_unpaid_parent() {
    let fixture = QuarantineFixture::new();
    let parent = PersistedPendingDag {
        head_priority: Some(1),
        ..record(0)
    };
    let child = PersistedPendingDag {
        head_priority: Some(2),
        ..record(0)
    };
    assert_eq!(
        fixture
            .store
            .register(
                Registration {
                    root: root(0),
                    parents: &[],
                    record: &parent,
                    capacity: Some(3),
                    peer_capacity: 1,
                },
                &fixture.view,
            )
            .await
            .unwrap(),
        REGISTERED
    );

    // Before peer shares, the live head held a slot but no charge or count.
    let systemstore = Systemstore::new(fixture.engine.clone());
    let mut txn = systemstore.new_txn(false).await.unwrap();
    let charge = format!("/p2p/pending_dag_charge/{}", root(0));
    txn.delete(charge.as_bytes()).await.unwrap();
    let count = format!("/p2p/pending_dag_peer/{SENDER}");
    txn.delete(count.as_bytes()).await.unwrap();
    txn.commit().await.unwrap();
    fixture.store.sweep(&fixture.view).await.unwrap();
    assert_eq!(fixture.register(2, 3, 1).await, REGISTERED);

    for peer_capacity in [1, 2] {
        let admission = fixture
            .store
            .register(
                Registration {
                    root: root(1),
                    parents: &[root(0)],
                    record: &child,
                    capacity: Some(3),
                    peer_capacity,
                },
                &fixture.view,
            )
            .await
            .unwrap();
        if peer_capacity == 1 {
            assert_eq!(admission, Admission::AtPeerCapacity);
            assert_eq!(
                fixture.store.restorable(&root(0)).await.unwrap().as_ref(),
                Some(&parent)
            );
            assert!(fixture.store.restorable(&root(1)).await.unwrap().is_none());
        } else {
            assert_eq!(
                admission,
                Admission::Registered {
                    retired: Some(root(0))
                }
            );
            assert!(fixture.store.restorable(&root(0)).await.unwrap().is_none());
            assert_eq!(
                fixture.store.restorable(&root(1)).await.unwrap().as_ref(),
                Some(&child)
            );
        }
        fixture.store.sweep(&fixture.view).await.unwrap();
        assert_eq!(fixture.view.source_count(Some(SENDER)), peer_capacity);
    }
    assert_eq!(fixture.register(3, 3, 2).await, Admission::AtPeerCapacity);
}

async fn check_bounds() {
    const COUNT_LIMIT: usize = 1_024;

    // Bypass today's admission limits to model evidence from an older node.
    let now = PersistedQuarantinedDag::now_unix_secs();
    let by_count = QuarantineFixture::new();
    by_count
        .seed_legacy((0..=COUNT_LIMIT as u32).map(|id| {
            let stamp = now - COUNT_LIMIT as u64 + u64::from(id);
            (root(id), evidence(id, stamp))
        }))
        .await;
    let (count, keys, values) = by_count.stored_usage().await;
    assert_eq!(count, COUNT_LIMIT + 1);
    assert!(keys + values < BYTE_LIMIT);
    assert_eq!(by_count.install_and_count().await, COUNT_LIMIT);
    let (count, keys, values) = by_count.stored_usage().await;
    assert_eq!(count, COUNT_LIMIT);
    assert!(keys + values <= BYTE_LIMIT);
    assert!(!by_count.store.is_quarantined(&root(0)).await.unwrap());

    // The three encoded values fit on their own, but the keys put them over.
    let by_bytes = QuarantineFixture::new();
    let mut ids = [0, 1, 2];
    ids.sort_by_cached_key(|&id| root(id).to_string());
    // The oldest row is neither the first nor the last iterator key.
    let [newest, oldest, middle] = ids;
    let stamps = [(newest, now), (middle, now - 1), (oldest, now - 2)];
    by_bytes
        .seed_legacy(stamps.map(|(id, stamp)| {
            let mut entry = evidence(id, stamp);
            // The prototype uses the same CBOR string length width as the final reason.
            entry.reason = "x".repeat(1 << 16);
            let overhead = entry.to_bytes().unwrap().len() - entry.reason.len();
            entry.reason = "x".repeat(BYTE_LIMIT / 3 - overhead);
            (root(id), entry)
        }))
        .await;
    let (count, keys, values) = by_bytes.stored_usage().await;
    assert_eq!(count, 3);
    assert!(values <= BYTE_LIMIT && keys + values > BYTE_LIMIT);
    assert_eq!(by_bytes.install_and_count().await, 2);
    let (count, keys, values) = by_bytes.stored_usage().await;
    assert_eq!(count, 2);
    assert_eq!(values, 2 * (BYTE_LIMIT / 3));
    assert!(keys + values <= BYTE_LIMIT);
    for id in ids {
        assert_eq!(
            by_bytes.store.is_quarantined(&root(id)).await.unwrap(),
            id != oldest
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.admission")]
fn retained_evidence_returns_the_capacity_reply() {
    QuarantineAction::CapacityReply.run();
}

async fn check_capacity_reply() {
    let fixture = QuarantineFixture::new();
    let (manager, _events) = SyncManager::new(
        Arc::new(DefraBlockstore::new(fixture.engine.clone(), true)),
        Arc::new(PeerStateTracker::new()),
        SyncConfig {
            max_pending_dags: 1,
            ..Default::default()
        },
    );
    manager
        .install_pending_dag_store(fixture.store.clone())
        .await;
    let (cid, paid) = pending_head(1);
    manager
        .process_pushlog(&paid, Some(SENDER), false, None)
        .await
        .unwrap();
    manager.quarantine_pending_dag(&cid, REJECTION).await;
    assert!(fixture.store.is_quarantined(&cid).await.unwrap());
    assert_eq!(manager.persisted_pending_count(), 0);
    let refused = manager
        .process_pushlog(&pending_head(2).1, Some(SENDER), false, None)
        .await
        .unwrap_err();
    assert_eq!(refused.backpressure_reply_message(), Some(CAPACITY_REPLY));
}

// Measure the stored key and the value's overhead, including the paid slot
// and write ID, with the same CBOR length width as the final diagnostic.
async fn paid_evidence_envelope(id: u32, stamp: u64) -> (usize, usize) {
    let sample = QuarantineFixture::new();
    assert_eq!(sample.register(id, 2, 2).await, REGISTERED);
    let mut entry = evidence(id, stamp);
    entry.reason = "x".repeat(1 << 16);
    sample
        .store
        .quarantine(&root(id), &entry, &sample.view)
        .await
        .unwrap();
    let (_, keys, values) = sample.stored_usage().await;
    (keys, values - entry.reason.len())
}

async fn check_incoming_key() {
    let (key, overhead) = paid_evidence_envelope(1, 2).await;
    for extra in [0, 1] {
        let fixture = QuarantineFixture::new();
        fixture.reject(0, 1).await;
        let (count, keys, values) = fixture.stored_usage().await;
        assert_eq!(count, 1);
        let remaining = BYTE_LIMIT - keys - values;
        // The value fits in both cases. With the key the pair either fits
        // exactly or exceeds the budget by one byte.
        let value = remaining - key + extra;
        assert!(value <= remaining);
        let mut incoming = evidence(1, 2);
        incoming.reason = "x".repeat(value - overhead);
        assert_eq!(fixture.register(1, 2, 2).await, REGISTERED);
        fixture
            .store
            .quarantine(&root(1), &incoming, &fixture.view)
            .await
            .unwrap();

        assert!(fixture.store.is_quarantined(&root(1)).await.unwrap());
        assert_eq!(
            fixture.store.is_quarantined(&root(0)).await.unwrap(),
            extra == 0
        );
        let expected = if extra == 0 {
            (2, keys + key, values + value)
        } else {
            (1, key, value)
        };
        let usage = fixture.stored_usage().await;
        assert_eq!(usage, expected);
        assert!(usage.1 + usage.2 <= BYTE_LIMIT);
    }
}

async fn check_slot_stamp() {
    let (key, overhead) = paid_evidence_envelope(0, 1).await;
    for spare in [0, 1] {
        let fixture = QuarantineFixture::new();
        fixture.reject(24, 2).await;
        let (_, keys, values) = fixture.stored_usage().await;

        // Slot 24 takes one more CBOR byte than an absent slot.
        for id in 0..24 {
            assert_eq!(fixture.register(id, 64, 64).await, REGISTERED);
        }
        let mut older = evidence(0, 1);
        older.reason = "x".repeat(BYTE_LIMIT - keys - values - key - overhead - spare);
        fixture
            .store
            .quarantine(&root(0), &older, &fixture.view)
            .await
            .unwrap();
        let (count, keys, values) = fixture.stored_usage().await;
        assert_eq!(count, 2);
        assert_eq!(keys + values, BYTE_LIMIT - spare);

        assert_eq!(fixture.register(24, 64, 64).await, REGISTERED);
        let rows = fixture.store.load_quarantined().await.unwrap();
        assert!(rows
            .iter()
            .any(|(cid, row)| *cid == root(24) && matches!(row.slot, Some(24..=63))));
        assert_eq!(rows.iter().any(|(cid, _)| *cid == root(0)), spare == 1);
        assert_eq!(fixture.view.quarantined(), 1 + spare);
        let (_, keys, values) = fixture.stored_usage().await;
        assert!(keys + values <= BYTE_LIMIT);
    }
}

async fn check_oversized_write() {
    let fixture = QuarantineFixture::new();
    assert_eq!(fixture.register(0, 2, 2).await, REGISTERED);
    fixture.reject(0, 1).await;
    assert_eq!(fixture.register(1, 2, 2).await, REGISTERED);
    assert!(fixture.view.contains(&root(1)));
    let mut big = evidence(1, 2);
    let (key, overhead) = paid_evidence_envelope(1, 2).await;
    big.reason = "x".repeat(BYTE_LIMIT - overhead - 1);
    let bytes = overhead + big.reason.len();
    assert!(bytes < BYTE_LIMIT);
    assert!(bytes + key > BYTE_LIMIT);
    fixture
        .store
        .quarantine(&root(1), &big, &fixture.view)
        .await
        .unwrap();
    assert!(fixture.store.is_quarantined(&root(0)).await.unwrap());
    assert!(!fixture.store.is_quarantined(&root(1)).await.unwrap());
    assert_eq!(fixture.store.restorable(&root(1)).await.unwrap(), None);
    assert!(!fixture.view.contains(&root(1)));
    assert_eq!(fixture.view.quarantined(), 1);
    assert_eq!(fixture.register(2, 2, 1).await, Admission::AtPeerCapacity);
    assert_eq!(fixture.register(2, 2, 2).await, REGISTERED);
    fixture.assert_full(3, 2).await;
}

async fn check_oversized_repush() {
    let fixture = QuarantineFixture::new();
    // Start with a single slot so both capacity probes include the owned slot.
    assert_eq!(fixture.register(0, 1, 1).await, REGISTERED);
    fixture.reject(0, 1).await;
    assert_eq!(fixture.register(0, 1, 1).await, REGISTERED);
    assert!(fixture.view.contains(&root(0)));
    assert!(fixture.store.restorable(&root(0)).await.unwrap().is_some());
    assert!(fixture.store.is_quarantined(&root(0)).await.unwrap());

    let mut big = evidence(0, 2);
    big.reason = "x".repeat(BYTE_LIMIT);
    fixture
        .store
        .quarantine(&root(0), &big, &fixture.view)
        .await
        .unwrap();
    assert!(fixture.store.is_quarantined(&root(0)).await.unwrap());
    assert_eq!(fixture.store.restorable(&root(0)).await.unwrap(), None);
    assert!(!fixture.view.contains(&root(0)));
    assert_eq!(fixture.view.quarantined(), 1);

    // Probe the global slot and the peer charge independently: the live
    // record is gone, but the old evidence must still claim both.
    fixture.assert_full(1, 1).await;
    fixture
        .store
        .remove_quarantined(&root(0), &fixture.view)
        .await
        .unwrap();
    assert_eq!(fixture.register(1, 1, 1).await, REGISTERED);
}

async fn check_unreadable_eviction() {
    let fixture = QuarantineFixture::new();
    // A timestamp tie would evict the readable row by key order.
    let mut ids = [0, 1];
    ids.sort_by_cached_key(|&id| root(id).to_string());
    let [epoch, unreadable] = ids;
    fixture
        .seed_legacy(
            std::iter::once((root(epoch), evidence(epoch, 0)))
                .chain((2..1024).map(|id| (root(id), evidence(id, 1)))),
        )
        .await;
    let systemstore = Systemstore::new(fixture.engine.clone());
    let mut txn = systemstore.new_txn(false).await.unwrap();
    let key = P2PQuarantinedDagKey::new(root(unreadable).to_string()).bytes();
    txn.set(&key, b"\xff").await.unwrap();
    txn.commit().await.unwrap();

    fixture.reject(1024, 2).await;
    assert_eq!(fixture.stored_usage().await.0, 1024);
    assert!(fixture.store.is_quarantined(&root(epoch)).await.unwrap());
    assert!(fixture.store.is_quarantined(&root(1024)).await.unwrap());
    assert!(!fixture
        .store
        .is_quarantined(&root(unreadable))
        .await
        .unwrap());
}

async fn check_write_bounds() {
    // Fill the count bound without repeatedly scanning the preceding rows.
    let count = QuarantineFixture::new();
    count
        .seed_legacy((0..1024).map(|id| (root(id), evidence(id, u64::from(id) + 1))))
        .await;
    count.reject(1024, 1025).await;
    assert_eq!(count.stored_usage().await.0, 1024);
    assert!(!count.store.is_quarantined(&root(0)).await.unwrap());
    assert!(count.store.is_quarantined(&root(1)).await.unwrap());
    assert!(count.store.is_quarantined(&root(1024)).await.unwrap());

    // Grow the oldest paid record, forcing eviction of the other one.
    let bytes = QuarantineFixture::new();
    for id in 0..2 {
        assert_eq!(bytes.register(id, 2, 2).await, REGISTERED);
        bytes.reject(id, u64::from(id) + 1).await;
    }
    let mut other = evidence(1, 2);
    other.reason = "x".repeat(BYTE_LIMIT / 2);
    bytes
        .store
        .quarantine(&root(1), &other, &bytes.view)
        .await
        .unwrap();
    bytes.assert_full(2, 2).await;
    let mut replacement = evidence(0, 1);
    replacement.reason = "y".repeat(BYTE_LIMIT / 2);
    bytes
        .store
        .quarantine(&root(0), &replacement, &bytes.view)
        .await
        .unwrap();
    let (count, keys, values) = bytes.stored_usage().await;
    assert_eq!(count, 1);
    assert!(values > BYTE_LIMIT / 2 && keys + values <= BYTE_LIMIT);
    assert!(bytes.store.is_quarantined(&root(0)).await.unwrap());
    assert!(!bytes.store.is_quarantined(&root(1)).await.unwrap());
    assert_eq!(bytes.view.quarantined(), 1);
    assert_eq!(bytes.register(2, 2, 1).await, Admission::AtPeerCapacity);
    assert_eq!(bytes.register(2, 2, 2).await, REGISTERED);
    bytes.assert_full(3, 2).await;
}

async fn check_resync_expiry() {
    let fixture = QuarantineFixture::new();
    let (manager, _events) = SyncManager::new(
        Arc::new(DefraBlockstore::new(fixture.engine.clone(), true)),
        Arc::new(PeerStateTracker::new()),
        SyncConfig::default(),
    );
    let now = PersistedQuarantinedDag::now_unix_secs();
    assert_eq!(fixture.register(2, 3, 3).await, REGISTERED);
    fixture
        .seed_legacy([(root(0), evidence(0, now)), (root(1), evidence(1, now))])
        .await;
    manager
        .install_pending_dag_store(fixture.store.clone())
        .await;
    assert_eq!(manager.quarantined_pending_count(), 2);
    // Consume the forced tick and leave an unrelated live registration
    // so the next tick can take the steady-state early exit.
    assert_eq!(manager.resync_persisted_pending_dags().await, 1);
    assert_eq!(manager.pending_dag_count(), 1);
    assert_eq!(manager.persisted_pending_count(), 1);
    // Age only the timestamp after startup has counted both records.
    let mut aged = fixture
        .store
        .load_quarantined()
        .await
        .unwrap()
        .into_iter()
        .find(|(cid, _)| *cid == root(0))
        .unwrap();
    aged.1.quarantined_at_unix_secs = 1;
    fixture.seed_legacy([aged]).await;
    assert_eq!(manager.resync_persisted_pending_dags().await, 0);
    assert!(!fixture.store.is_quarantined(&root(0)).await.unwrap());
    assert!(fixture.store.is_quarantined(&root(1)).await.unwrap());
    assert_eq!(manager.quarantined_pending_count(), 1);
}

async fn check_legacy_oversize() {
    let fixture = QuarantineFixture::new();
    let now = PersistedQuarantinedDag::now_unix_secs();
    // Visit the newest row first in key order, but give all three distinct
    // timestamps. The two eligible rows fit together across the oversized row.
    let mut rows = [0, 1, 2].map(|id| (root(id), evidence(id, now)));
    rows.sort_by_cached_key(|(root, _)| root.to_string());
    let [(newest_root, newest), (oversized_root, mut oversized), (oldest_root, mut oldest)] = rows;
    oversized.quarantined_at_unix_secs = now - 1;
    oldest.quarantined_at_unix_secs = now - 2;

    // A trusted local compatibility fixture: the serialized diagnostic uses
    // the full value budget, so the stored key makes this row ineligible.
    let diagnostic = format!("{REJECTION}\n");
    oversized.reason = diagnostic.repeat((1 << 16) / diagnostic.len() + 1);
    let overhead = oversized.to_bytes().unwrap().len() - oversized.reason.len();
    oversized.reason = diagnostic.repeat((BYTE_LIMIT - overhead).div_ceil(diagnostic.len()));
    oversized.reason.truncate(BYTE_LIMIT - overhead);

    let [(oldest_key, oldest_value), (newest_key, newest_value)] =
        [(&oldest_root, &oldest), (&newest_root, &newest)].map(|(root, row)| {
            (
                P2PQuarantinedDagKey::new(root.to_string()).bytes(),
                row.to_bytes().unwrap(),
            )
        });
    let oversized_key = P2PQuarantinedDagKey::new(oversized_root.to_string()).bytes();
    let surviving_keys = oldest_key.len() + newest_key.len();
    let surviving_values = oldest_value.len() + newest_value.len();
    assert!(surviving_keys + surviving_values <= BYTE_LIMIT);
    fixture
        .seed_legacy([
            (oldest_root, oldest),
            (oversized_root, oversized),
            (newest_root, newest),
        ])
        .await;
    assert_eq!(
        fixture.stored_usage().await,
        (
            3,
            surviving_keys + oversized_key.len(),
            surviving_values + BYTE_LIMIT
        )
    );

    assert_eq!(fixture.install_and_count().await, 2);
    assert_eq!(
        fixture.stored_usage().await,
        (2, surviving_keys, surviving_values)
    );
    let txn = Systemstore::new(fixture.engine.clone())
        .new_txn(true)
        .await
        .unwrap();
    assert!(txn.get(&oversized_key).await.unwrap().is_none());
    assert_eq!(
        txn.get(&oldest_key).await.unwrap().as_deref(),
        Some(oldest_value.as_slice())
    );
    assert_eq!(
        txn.get(&newest_key).await.unwrap().as_deref(),
        Some(newest_value.as_slice())
    );
    txn.discard();
}

async fn check_expiry() {
    const NOW: u64 = 1_000_000;
    const WEEK: u64 = 7 * 24 * 60 * 60;
    let fixture = QuarantineFixture::new();
    assert_eq!(fixture.register(0, 2, 2).await, REGISTERED);
    assert_eq!(fixture.register(1, 2, 2).await, REGISTERED);
    fixture.reject(0, NOW - WEEK - 1).await;
    fixture.reject(1, NOW - WEEK).await;
    assert_eq!(fixture.view.quarantined(), 2);
    fixture.assert_full(2, 2).await;

    assert_eq!(
        fixture
            .store
            .expire_quarantined(NOW, &fixture.view)
            .await
            .unwrap(),
        1
    );
    assert_eq!(fixture.view.quarantined(), 1);
    assert!(!fixture.store.is_quarantined(&root(0)).await.unwrap());
    assert!(fixture.store.is_quarantined(&root(1)).await.unwrap());
    assert_eq!(fixture.register(2, 2, 2).await, REGISTERED);
    fixture.assert_full(3, 2).await;
}

// Leave a linked block missing so the receiver must decide durable
// admission rather than completing a merge before the next push.
fn pending_head(id: u32) -> (Cid, p2p::PushLogBroadcast) {
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink};
    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema1".into(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new("value", root(id))],
    );
    let cid = block.generate_cid().unwrap();
    (
        cid,
        p2p::PushLogBroadcast::new(
            format!("document-{id}"),
            cid.to_bytes().into(),
            "collection".into(),
            "creator".into(),
            block.to_dag_cbor().unwrap().into(),
        ),
    )
}

async fn check_gossip_repush() {
    use defra_pinc::{spawn_endpoint, PeerSeeds, PincEndpointConfig};
    use p2p::sync::{SyncCoordinator, SyncEvent};
    use p2p::transport::{MessageId, P2PTransport, PeerId, TransportEvent};

    let fixture = QuarantineFixture::new();
    let edge = edge::testing::edge();
    let config =
        PincEndpointConfig::new(PeerSeeds::generate().unwrap(), ([127, 0, 0, 1], 0).into());
    let (transport, _ingress, _replicators, endpoint) =
        spawn_endpoint(config, edge.clone()).await.unwrap();
    let (receiver, mut events) = SyncCoordinator::new(
        transport,
        Arc::new(DefraBlockstore::new(fixture.engine.clone(), true)),
        p2p::network::Network::on(edge),
        SyncConfig {
            max_pending_dags: 1,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    receiver
        .install_pending_dag_store(fixture.store.clone())
        .await;
    receiver.peer_state().peer_connected(SENDER);
    let manager = receiver.manager();
    let capacity = manager.persisted_pending_capacity();
    let share = manager.max_persisted_pending_per_peer();
    for index in 0..capacity {
        let peer = if index < share {
            SENDER.to_owned()
        } else {
            format!("other-{index}")
        };
        let (_, busy) = pending_head(index as u32 + 1);
        manager
            .process_pushlog(&busy, Some(&peer), false, None)
            .await
            .unwrap();
    }
    assert_eq!(manager.persisted_pending_count(), capacity);

    let (cid, mut head) = pending_head(0);
    head.authenticate_source_peer(SENDER.into());
    head.authenticate_origin_peer(SENDER.into());
    let gossip = |id: &str| TransportEvent::GossipMessage {
        propagation_source: PeerId::new(SENDER.into()),
        message_id: MessageId::new(id.into()),
        topic: head.collection_id.clone(),
        message: head.clone(),
    };

    // Both paid limits are full, but the first announcement fits on bytes.
    receiver
        .handle_transport_event(gossip("first"))
        .await
        .unwrap();
    assert!(fixture.store.restorable(&cid).await.unwrap().is_some());
    manager.quarantine_pending_dag(&cid, REJECTION).await;
    let rows = fixture.store.load_quarantined().await.unwrap();
    assert!(matches!(rows.as_slice(), [(root, row)] if *root == cid && row.slot.is_none()));

    let result = receiver.handle_transport_event(gossip("repush")).await;
    assert!(matches!(result, Err(p2p::Error::GossipHeadDropped { .. })));
    assert!(matches!(
        events.try_recv(),
        Ok(SyncEvent::GossipHeadDropped { root_cid, peer_id, .. })
            if root_cid == cid && peer_id == SENDER
    ));
    assert!(fixture.store.is_quarantined(&cid).await.unwrap());
    assert_eq!(manager.persisted_pending_count(), capacity);
    assert!(!fixture
        .store
        .load_all()
        .await
        .unwrap()
        .iter()
        .any(|(root, _)| *root == cid));

    // A live claim published by the deferral would make this push succeed.
    let refused = manager
        .process_pushlog(&head, Some(SENDER), false, None)
        .await
        .unwrap_err();
    assert_eq!(refused.backpressure_reply_message(), Some(CAPACITY_REPLY));
    receiver.shutdown().await;
    receiver.transport().shutdown().await.unwrap();
    endpoint.await.unwrap();
}

async fn check_recovery_provider() {
    for fill_first in [false, true] {
        let fixture = QuarantineFixture::new();
        let (manager, _events) = SyncManager::new(
            Arc::new(DefraBlockstore::new(fixture.engine.clone(), true)),
            Arc::new(PeerStateTracker::new()),
            SyncConfig {
                max_pending_dags: 1,
                ..Default::default()
            },
        );
        manager
            .install_pending_dag_store(fixture.store.clone())
            .await;
        let (cid, paid) = pending_head(1);
        manager
            .process_pushlog(&paid, Some(SENDER), false, None)
            .await
            .unwrap();
        manager.quarantine_pending_dag(&cid, REJECTION).await;
        assert!(fixture.store.is_quarantined(&cid).await.unwrap());
        let (_, fresh) = pending_head(2);
        if fill_first {
            manager
                .process_pushlog(&fresh, Some("alternate"), false, None)
                .await
                .unwrap();
        }
        manager
            .process_pushlog(&paid, Some("alternate"), false, None)
            .await
            .unwrap();
        let restored = fixture.store.restorable(&cid).await.unwrap().unwrap();
        assert_eq!(restored.source_peer.as_deref(), Some("alternate"));
        // Rebuild a separate view from durable records, not the manager's live counters.
        fixture.store.sweep(&fixture.view).await.unwrap();
        assert_eq!(fixture.view.source_count(Some(SENDER)), 1);
        assert_eq!(
            fixture.view.source_count(Some("alternate")),
            usize::from(fill_first)
        );
        if !fill_first {
            manager
                .process_pushlog(&fresh, Some("alternate"), false, None)
                .await
                .unwrap();
        }
        assert_eq!(manager.persisted_pending_count(), 2);
        for peer in [SENDER, "alternate"] {
            assert!(matches!(
                manager
                    .process_pushlog(&pending_head(3).1, Some(peer), false, None)
                    .await,
                Err(p2p::Error::PendingDagCapacity { .. })
            ));
        }
    }
}

async fn check_repush() {
    for evidence_first in [false, true] {
        let fixture = QuarantineFixture::new();
        let repushed = root(0);
        assert_eq!(fixture.register(0, 1, 1).await, REGISTERED);
        fixture.reject(0, 1).await;
        fixture.assert_full(1, 1).await;
        assert_eq!(fixture.register(0, 1, 1).await, REGISTERED);
        assert_eq!(fixture.view.quarantined(), 1);
        assert_eq!(
            fixture.store.sweep(&fixture.view).await.unwrap(),
            vec![(repushed, record(0))]
        );

        if evidence_first {
            fixture
                .store
                .remove_quarantined(&repushed, &fixture.view)
                .await
                .unwrap();
            assert_eq!(fixture.view.quarantined(), 0);
            assert_eq!(
                fixture.store.restorable(&repushed).await.unwrap(),
                Some(record(0))
            );
            fixture.assert_full(1, 1).await;
            assert!(fixture
                .store
                .remove(&repushed, &fixture.view)
                .await
                .unwrap());
        } else {
            assert!(fixture
                .store
                .remove(&repushed, &fixture.view)
                .await
                .unwrap());
            assert!(fixture.store.is_quarantined(&repushed).await.unwrap());
            fixture.assert_full(1, 1).await;
            fixture
                .store
                .remove_quarantined(&repushed, &fixture.view)
                .await
                .unwrap();
        }

        assert_eq!(fixture.view.quarantined(), 0);
        assert_eq!(fixture.register(1, 1, 1).await, REGISTERED);
        fixture.assert_full(2, 1).await;
    }
}
