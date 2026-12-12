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
    Expiry,
    Repush,
}

impl Action for QuarantineAction {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            match self {
                Self::Bounds => check_bounds().await,
                Self::LegacyOversize => check_legacy_oversize().await,
                Self::Expiry => check_expiry().await,
                Self::Repush => check_repush().await,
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
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds")]
fn installation_keeps_the_newest_evidence_within_both_bounds() {
    QuarantineAction::Bounds.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds")]
fn installation_discards_oversized_legacy_evidence_between_eligible_rows() {
    QuarantineAction::LegacyOversize.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
fn expiry_preserves_recent_evidence_and_returns_the_expired_admission() {
    QuarantineAction::Expiry.run();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush")]
fn a_repush_holds_its_admission_until_both_claims_are_removed() {
    QuarantineAction::Repush.run();
}

const REGISTERED: Admission = Admission::Registered { retired: None };

struct QuarantineFixture {
    engine: Arc<RegolithStore>,
    store: Arc<PendingDagStore<RegolithStore>>,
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
