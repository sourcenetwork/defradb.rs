use super::*;

const ACCEPTED: Admission = Admission::Registered { retired: None };

fn limited(peer: u64, total: u64) -> Arc<PersistedView> {
    Arc::new(PersistedView::with_byte_limits(peer, total))
}

// Measure what the store wrote, including its private slot and re-push fields.
async fn stored_bytes(inner: &Arc<RegolithStore>) -> u64 {
    let txn = Systemstore::new(Arc::clone(inner))
        .new_txn(true)
        .await
        .unwrap();
    let mut bytes = 0;
    for prefix in [
        P2PPendingDagKey::p2p_pending_dag_prefix(),
        b"/p2p/pending_dag_scope/".to_vec(),
        P2PQuarantinedDagKey::p2p_quarantined_dag_prefix(),
    ] {
        let mut rows = txn
            .iterator(storage::corekv::IterOptions::new().with_prefix(prefix))
            .await
            .unwrap();
        while let Some(row) = rows.next().await.unwrap() {
            bytes += (row.key.len() + row.value.len()) as u64;
        }
        rows.close().await.unwrap();
    }
    bytes
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_bytes")]
async fn a_replacement_spends_only_the_difference() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let (old, child) = (cid(b"old"), cid(b"child"));
    assert_eq!(register(&store, &view(), old, &head(1), 1).await, ACCEPTED);
    let one = stored_bytes(&inner).await;
    let exact = limited(one, one);
    store.sweep(&exact).await.unwrap();
    let mut larger = head(2);
    larger.creator.push('x');
    assert_eq!(
        register_over(&store, &exact, child, &[old], &larger, 1).await,
        Admission::AtPeerCapacity
    );
    assert_eq!(store.load_all().await.unwrap(), vec![(old, head(1))]);
    assert_eq!(exact.total_bytes(), one);
    assert_eq!(
        register_over(&store, &exact, child, &[old], &head(2), 1).await,
        Admission::Registered { retired: Some(old) }
    );
    assert_eq!(stored_bytes(&inner).await, one);
    assert_eq!(exact.source_bytes("peer-1"), one);
    store.remove(&child, &exact).await.unwrap();
    assert_eq!(exact.total_bytes(), 0);
    assert_eq!(register(&store, &exact, old, &head(1), 1).await, ACCEPTED);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_bytes")]
async fn retained_evidence_and_a_repush_both_count_until_removed() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let initial = view();
    let root = cid(b"held");
    let mut entry = quarantined("doc", "declined");
    assert_eq!(
        register(&store, &initial, root, &entry.record, 2).await,
        ACCEPTED
    );
    store.quarantine(&root, &entry, &initial).await.unwrap();
    let evidence = stored_bytes(&inner).await;
    assert_eq!(initial.source_bytes("peer-1"), evidence);
    assert!(initial.is_empty());
    assert_eq!(
        register(&store, &initial, root, &entry.record, 2).await,
        ACCEPTED
    );
    let both = stored_bytes(&inner).await;
    assert_eq!(initial.total_bytes(), both);
    store.remove(&root, &initial).await.unwrap();
    assert_eq!(initial.total_bytes(), evidence);

    let short = limited(both - 1, u64::MAX);
    store.sweep(&short).await.unwrap();
    assert_eq!(short.source_bytes("peer-1"), evidence);
    assert_eq!(
        register(&store, &short, root, &entry.record, 2).await,
        Admission::AtPeerCapacity
    );
    // The evidence belongs to the first source. A different provider has
    // its full allowance but cannot reclaim the evidence's global bytes.
    let mut other = entry.record.clone();
    other.source_peer = Some("peer-2".into());
    let total_short = limited(both, both - 1);
    assert_eq!(
        register(&store, &total_short, root, &other, 2).await,
        Admission::AtCapacity
    );
    assert_eq!(stored_bytes(&inner).await, evidence);
    let exact = limited(both, both);
    store.sweep(&exact).await.unwrap();
    assert_eq!(
        register(&store, &exact, root, &entry.record, 2).await,
        ACCEPTED
    );
    store.remove_quarantined(&root, &exact).await.unwrap();
    assert_eq!(exact.total_bytes(), both - evidence);
    assert_eq!(
        store.restorable(&root).await.unwrap(),
        Some(entry.record.clone())
    );
    entry.reason.push('!');
    store.quarantine(&root, &entry, &exact).await.unwrap();
    assert_eq!(exact.total_bytes(), stored_bytes(&inner).await);
    store
        .expire_quarantined(
            entry.quarantined_at_unix_secs + QUARANTINE_RETENTION_SECS + 1,
            &exact,
        )
        .await
        .unwrap();
    assert_eq!(exact.source_bytes("peer-1"), 0);
    assert_eq!(exact.total_bytes(), 0);
}

#[nuclei::test(threads = 2)]
#[mantra_macros::req_test("defra.net.sync.pending_bytes")]
async fn concurrent_sources_cannot_spend_the_same_remaining_bytes() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = Arc::new(PendingDagStore::new(Arc::clone(&inner)));
    let first = cid(b"one");
    let original = view();
    assert_eq!(
        register(&store, &original, first, &record("a"), 4).await,
        ACCEPTED
    );
    let one = stored_bytes(&inner).await;
    store.remove(&first, &original).await.unwrap();
    let mut tasks = Vec::new();
    for (root, peer) in [(first, "peer-1"), (cid(b"two"), "peer-2")] {
        let store = Arc::clone(&store);
        // Independent views cannot grant credit, even if neither has seen a commit.
        tasks.push(crate::rt::spawn(async move {
            let mut item = record("a");
            item.source_peer = Some(peer.into());
            register(&store, &limited(one, one), root, &item, 4).await
        }));
    }
    let mut admitted = 0;
    for task in tasks {
        match task.join().await.unwrap() {
            Admission::Registered { .. } => admitted += 1,
            Admission::AtCapacity => {}
            Admission::AtPeerCapacity => panic!("each source has room"),
        }
    }
    assert_eq!(admitted, 1);
    assert_eq!(stored_bytes(&inner).await, one);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_bytes")]
async fn an_upgrade_that_does_not_fit_still_restores_the_original() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let root = cid(b"legacy");
    store.put(&root, &record("doc")).await.unwrap();
    let one = stored_bytes(&inner).await;
    let exact = limited(one, one);
    store.sweep(&exact).await.unwrap();
    assert!(store.upgrade_head_priority(&root, 2, &exact).await.unwrap());
    assert_eq!(store.restorable(&root).await.unwrap(), Some(record("doc")));
    assert_eq!(stored_bytes(&inner).await, one);
    assert_eq!(exact.total_bytes(), one);
}
