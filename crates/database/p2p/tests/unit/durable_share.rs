use super::*;
use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};
use regolith::sync::Event;
use storage::corekv::{OnCommit, Store, Writer};

fn head(field: &str) -> (Cid, Vec<u8>) {
    let (leaf, _) = lww_leaf(field);
    composite_node(field, leaf, 1)
}

async fn offer(
    manager: &SyncManager<DefraBlockstore>,
    field: &str,
    peer: &str,
) -> (Cid, crate::error::Result<()>) {
    let (root, bytes) = head(field);
    let outcome = manager
        .process_pushlog(&broadcast(field, root, bytes), Some(peer), false, None)
        .await;
    (root, outcome)
}

/// A peer at its in-memory quota still has its heads acknowledged, each on a
/// durable record alone, until it holds its share of the durable records; the
/// next head is nacked so the sender keeps its marker, while another peer is
/// still admitted. Once one of the peer's roots merges, it is admitted again.
#[nuclei::test]
async fn a_peer_past_its_durable_share_is_nacked_while_others_are_admitted() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 4,
        ..Default::default()
    });
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    manager
        .install_pending_dag_store(pending_store.clone())
        .await;
    assert_eq!(manager.max_pending_dags_per_peer(), 1);
    assert_eq!(manager.max_persisted_pending_per_peer(), 4);

    let mut held = Vec::new();
    for field in ["a", "b", "c", "d"] {
        let (root, outcome) = offer(&manager, field, "peer-1").await;
        outcome
            .unwrap_or_else(|error| panic!("head {field} within the share was refused: {error}"));
        held.push(root);
    }
    assert_eq!(manager.pending_dag_cids(), vec![held[0]]);
    assert_eq!(manager.persisted_pending_count(), 4);

    let (past_share, refused) = offer(&manager, "e", "peer-1").await;
    assert!(
        matches!(refused, Err(Error::PendingDagCapacity { max: 4 })),
        "a head past the peer's durable share must be nacked: {refused:?}"
    );

    let (other, outcome) = offer(&manager, "f", "peer-2").await;
    outcome.expect("another peer is admitted");
    let mut resident = manager.pending_dag_cids();
    resident.sort_unstable_by_key(Cid::to_string);
    let mut expected = vec![held[0], other];
    expected.sort_unstable_by_key(Cid::to_string);
    assert_eq!(resident, expected);
    assert_eq!(pending_store.load_all().await.unwrap().len(), 5);

    manager.mark_as_merged(&held[1]).await.unwrap();
    let (_, outcome) = offer(&manager, "e", "peer-1").await;
    outcome.expect("the peer is within its share again");
    assert!(manager.persisted.contains(&past_share));
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
async fn a_repush_keeps_the_original_payer_across_a_sweep() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 1,
        ..Default::default()
    });
    let store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    manager.install_pending_dag_store(store.clone()).await;
    let (root, result) = offer(&manager, "retained", "owner").await;
    result.unwrap();
    manager.quarantine_pending_dag(&root, "rejected").await;
    offer(&manager, "retained", "alternate").await.1.unwrap();
    let check = || {
        assert_eq!(manager.persisted.source_count(Some("owner")), 1);
        assert_eq!(manager.persisted.source_count(Some("alternate")), 0);
        assert_eq!(
            manager.persisted.source(&root),
            Some(Some("alternate".into()))
        );
    };
    check();
    store.sweep(&manager.persisted).await.unwrap();
    check();
    offer(&manager, "fresh", "alternate").await.1.unwrap();
    assert!(matches!(
        offer(&manager, "another", "owner").await.1,
        Err(Error::PendingDagCapacity { .. })
    ));
}

/// A recovery provider is not necessarily the peer charged for the slot.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
async fn a_peer_at_share_can_repush_another_peers_paid_root() {
    for capacity in [1, 2] {
        let manager = test_manager_with_config(SyncConfig {
            max_pending_dags: capacity,
            ..Default::default()
        });
        let store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        manager.install_pending_dag_store(store.clone()).await;
        let (root, result) = offer(&manager, "retained", "owner").await;
        result.unwrap();
        manager.quarantine_pending_dag(&root, "rejected").await;
        assert!(store.is_quarantined(&root).await.unwrap());

        for field in ["a", "b"].into_iter().take(capacity) {
            offer(&manager, field, "alternate").await.1.unwrap();
        }
        // At one slot the map is full; at two only the peer share is full.
        assert_eq!(manager.pending_dag_count(), 1);
        let (_, result) = offer(&manager, "retained", "alternate").await;
        result.expect("the retained slot is already paid for");
        let restored = store.restorable(&root).await.unwrap().unwrap();
        assert_eq!(restored.source_peer.as_deref(), Some("alternate"));
        assert!(matches!(
            offer(&manager, "fresh", "alternate").await.1,
            Err(Error::PendingDagCapacity { .. })
        ));
        if capacity == 1 {
            assert!(matches!(
                offer(&manager, "new-owner", "owner").await.1,
                Err(Error::PendingDagCapacity { .. })
            ));
        }
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
async fn an_unreadable_resident_does_not_block_a_paid_repush() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 1,
        max_pending_frontier_per_root: 1,
        ..Default::default()
    });
    let store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    manager.install_pending_dag_store(store.clone()).await;
    let (root, result) = offer(&manager, "retained", "owner").await;
    result.unwrap();
    manager.quarantine_pending_dag(&root, "rejected").await;

    // The only resident needs a walk, but its block is unavailable.
    let mut resident = pending_dag("unreadable", Instant::now());
    resident.missing.extend([test_cid(1), test_cid(2)]);
    assert!(manager.insert_pending_dag(test_cid(0), resident));
    offer(&manager, "other", "alternate").await.1.unwrap();
    assert!(matches!(
        offer(&manager, "fresh", "alternate").await.1,
        Err(Error::PendingDagLookupInconclusive)
    ));

    offer(&manager, "retained", "alternate").await.1.unwrap();
    // Only the fresh head was deferred, not the paid re-push.
    assert_eq!(
        manager
            .diagnostics()
            .snapshot()
            .pending_dag_lookup_inconclusive,
        1
    );
    let restored = store.restorable(&root).await.unwrap().unwrap();
    assert_eq!(restored.source_peer.as_deref(), Some("alternate"));
    assert_eq!(manager.persisted.source_count(Some("alternate")), 1);
    assert_eq!(manager.persisted.source_count(Some("owner")), 1);
    assert_eq!(manager.pending_dag_cids(), vec![test_cid(0)]);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
async fn a_failed_evidence_read_preserves_gossip_deferral_only_for_an_uncertain_probe() {
    for uncertain in [false, true] {
        let manager = test_manager_with_config(SyncConfig {
            max_pending_dags: 1,
            max_pending_frontier_per_root: 1,
            ..Default::default()
        });
        let mut store = BlockingRemoveStore::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        store.unreadable_evidence = Some(head("fresh").0);
        manager.install_pending_dag_store(Arc::new(store)).await;
        let mut resident = pending_dag("resident", Instant::now());
        resident.missing.insert(test_cid(1));
        if uncertain {
            resident.missing.insert(test_cid(2));
        }
        assert!(manager.insert_pending_dag(test_cid(0), resident));
        offer(&manager, "other", "alternate").await.1.unwrap();
        let (_, result) = offer(&manager, "fresh", "alternate").await;
        if uncertain {
            assert!(matches!(result, Err(Error::PendingDagLookupInconclusive)));
        } else {
            assert!(
                matches!(result, Err(Error::Storage(reason)) if reason == "unreadable evidence")
            );
        }
        assert_eq!(
            manager
                .diagnostics()
                .snapshot()
                .pending_dag_lookup_inconclusive,
            u64::from(uncertain)
        );
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
async fn an_off_window_waiter_needs_no_quarantine_read() {
    use std::sync::atomic::Ordering;

    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 1,
        max_pending_frontier_per_root: 1,
        ..Default::default()
    });
    let store = Arc::new(BlockingRemoveStore::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    ))));
    manager.install_pending_dag_store(store.clone()).await;

    // An indexed waiter takes the cheap path. Make the walk discover
    // the dependency instead, while neither store has a free slot.
    let (wanted, _) = head("fresh");
    let (root, data) = composite_node("child", wanted, 2);
    manager.blockstore.put(&root, &data).await.unwrap();
    let mut resident = pending_dag("resident", Instant::now());
    resident.missing.extend([test_cid(1), test_cid(2)]);
    assert!(manager.insert_pending_dag(root, resident));
    let capacity = manager.persisted_pending_capacity();
    for i in 0..capacity {
        let peer = format!("peer-{i}");
        offer(&manager, &peer, &peer).await.1.unwrap();
    }
    assert_eq!(manager.persisted_pending_count(), capacity);
    assert!(!manager.can_process_pushlog(&wanted));
    assert!(!manager.admits_durable_only(
        wanted,
        &[],
        Some("new-peer"),
        "collection",
        "fresh",
        Some(1),
    ));
    let reads = store.evidence_reads.load(Ordering::Relaxed);
    let (_, outcome) = offer(&manager, "fresh", "new-peer").await;
    // Stored as a dependency, but no new durable registration fits.
    assert!(matches!(outcome, Err(Error::PendingDagCapacity { max }) if max == capacity));
    assert!(manager.blockstore.has(&wanted).await.unwrap());
    assert_eq!(store.evidence_reads.load(Ordering::Relaxed), reads);
}

/// One peer's roots that never resolve cannot fill the durable store, even
/// while the view of the durable records learns of none of them: the store
/// counts the peer's records in each registration's own transaction, so the
/// peer is nacked past its share and another peer is still admitted. The
/// view learns of a commit in commit-receipt order, and a hook of an earlier
/// commit on the same store holds it back here, as one on the database's
/// store holds it while a merge's hook runs.
#[nuclei::test(threads = 2)]
async fn poison_peer_cannot_fill_durable_cap() {
    let manager = test_manager_with_config(SyncConfig {
        max_pending_dags: 4,
        ..Default::default()
    });
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let pending_store = Arc::new(PendingDagStore::new(Arc::clone(&store)));
    manager
        .install_pending_dag_store(pending_store.clone())
        .await;
    assert_eq!(manager.persisted_pending_capacity(), 16);
    assert_eq!(manager.max_persisted_pending_per_peer(), 4);

    let entered = Arc::new(Event::new());
    let release = Arc::new(Event::new());
    let holder = {
        let (store, entered, release) = (
            Arc::clone(&store),
            Arc::clone(&entered),
            Arc::clone(&release),
        );
        crate::rt::spawn(async move {
            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(b"held", b"v").await.unwrap();
            txn.on_commit(OnCommit::OrderedAsync(Box::new(move || {
                Box::pin(async move {
                    entered.set();
                    release.wait().await;
                    Ok(())
                })
            })))
            .unwrap();
            txn.commit().await.unwrap();
        })
    };
    entered.wait().await;

    let mut acknowledged = 0;
    for index in 0..16 {
        let (_, outcome) = offer(&manager, &format!("poison-{index}"), "poison").await;
        match outcome {
            Ok(()) => acknowledged += 1,
            Err(Error::PendingDagCapacity { max: 4 }) => {}
            Err(error) => panic!("a head past the share is nacked at it: {error}"),
        }
    }
    let (other, admitted) = offer(&manager, "other", "peer-2").await;
    let view_lagged = manager.persisted_pending_count() == 0;
    release.set();
    holder.join().await.unwrap();

    assert!(
        view_lagged,
        "the held hook must keep the view from learning of the records"
    );
    assert_eq!(
        (
            acknowledged,
            admitted.as_ref().err().map(ToString::to_string)
        ),
        (4, None),
        "the poison peer holds its share and the other peer is admitted"
    );
    let records = pending_store.load_all().await.unwrap();
    assert_eq!(records.len(), 5);
    assert_eq!(
        records
            .iter()
            .filter(|(_, record)| record.source_peer.as_deref() == Some("poison"))
            .count(),
        4
    );
    assert!(records.iter().any(|(root, _)| *root == other));
}
