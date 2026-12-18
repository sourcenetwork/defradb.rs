use super::*;

async fn defer(
    store: &PendingDagStore,
    view: &Arc<PersistedView>,
    root: Cid,
    record: &PersistedPendingDag,
) -> Admission {
    store
        .register(
            Registration {
                root,
                parents: &[],
                record,
                capacity: None,
                peer_capacity: 0,
            },
            view,
        )
        .await
        .unwrap()
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
async fn slotless_evidence_cannot_defer_an_unpaid_repush() {
    let store = memory_store();
    let view = view();
    let busy = cid(b"occupied");
    let root = cid(b"deferred");
    let entry = quarantined("doc", "terminal");
    let registered = Admission::Registered { retired: None };
    assert_eq!(
        register_within(&store, &view, busy, &[], &record("busy"), 1, 1).await,
        registered
    );

    // An ordinary deferral still fits on bytes alone, even with both paid limits full.
    assert_eq!(defer(&store, &view, root, &entry.record).await, registered);
    store.sweep(&view).await.unwrap();
    assert!(view.contains(&root));
    assert_eq!(view.source_count(Some("peer-1")), 1);
    store.quarantine(&root, &entry, &view).await.unwrap();

    // The capacity fallback must not turn the first refusal into Covered,
    // either immediately or when the next sweep rebuilds the durable view.
    assert_eq!(
        register_within(&store, &view, root, &[], &entry.record, 1, 1).await,
        Admission::AtPeerCapacity
    );
    assert_eq!(
        defer(&store, &view, root, &entry.record).await,
        Admission::AtCapacity
    );
    assert!(!view.contains(&root));
    assert_eq!(sorted_roots(store.load_all().await.unwrap()), vec![busy]);
    store.sweep(&view).await.unwrap();
    assert!(!view.contains(&root));
    assert!(store.is_quarantined(&root).await.unwrap());
    assert_eq!(
        register_within(&store, &view, root, &[], &entry.record, 1, 2).await,
        Admission::AtCapacity
    );
    assert_eq!(
        register_within(&store, &view, root, &[], &entry.record, 2, 1).await,
        Admission::AtPeerCapacity
    );
    store.remove(&busy, &view).await.unwrap();
    assert_eq!(
        register_within(&store, &view, root, &[], &entry.record, 1, 1).await,
        registered
    );
    assert_eq!(view.source_count(Some("peer-1")), 1);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
async fn gossip_reuses_a_paid_admission_without_releasing_it() {
    for legacy_live in [false, true] {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let store = PendingDagStore::new(Arc::clone(&inner));
        let view = view();
        let root = cid(b"paid");
        let entry = quarantined("doc", "terminal");
        let registered = Admission::Registered { retired: None };
        assert_eq!(
            register_within(&store, &view, root, &[], &entry.record, 1, 1).await,
            registered
        );
        if legacy_live {
            // Only the unmarked live record names the paid slot.
            write_raw_evidence(&inner, &root, &entry).await;
        } else {
            // Only the evidence names it, and its ownership marker needs repair.
            store.quarantine(&root, &entry, &view).await.unwrap();
            let mut txn = Systemstore::new(inner).new_txn(false).await.unwrap();
            txn.delete(b"/p2p/pending_dag_slot/0").await.unwrap();
            txn.commit().await.unwrap();
        }
        assert_eq!(defer(&store, &view, root, &entry.record).await, registered);
        assert_eq!(sorted_roots(store.sweep(&view).await.unwrap()), vec![root]);
        store.remove_quarantined(&root, &view).await.unwrap();
        assert_eq!(store.restorable(&root).await.unwrap(), Some(entry.record));

        let next = cid(b"fresh");
        let fresh = record("next");
        assert_eq!(
            register(&store, &view, next, &fresh, 1).await,
            Admission::AtCapacity
        );
        assert_eq!(
            register_within(&store, &view, next, &[], &fresh, 2, 1).await,
            Admission::AtPeerCapacity
        );
        store.remove(&root, &view).await.unwrap();
        assert_eq!(
            register_within(&store, &view, next, &[], &fresh, 1, 1).await,
            registered
        );
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
async fn a_slotless_repush_mark_cannot_cover_a_root() {
    #[derive(serde::Serialize)]
    struct Marked<'a> {
        #[serde(flatten)]
        record: &'a PersistedPendingDag,
        repush: bool,
    }

    for expire_first in [false, true] {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let store = PendingDagStore::new(Arc::clone(&inner));
        let view = view();
        let root = cid(b"old deferral");
        let entry = quarantined("doc", "terminal");
        store.quarantine(&root, &entry, &view).await.unwrap();
        let mut txn = Systemstore::new(inner).new_txn(false).await.unwrap();
        let value = defra_core::cbor::to_vec(&Marked {
            record: &entry.record,
            repush: true,
        })
        .unwrap();
        txn.set(&P2PPendingDagKey::new(root.to_string()).bytes(), &value)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        assert!(store.restorable(&root).await.unwrap().is_none());
        assert!(!store.upgrade_head_priority(&root, 1, &view).await.unwrap());
        assert_eq!(
            defer(&store, &view, root, &entry.record).await,
            Admission::AtCapacity
        );
        if expire_first {
            let now = entry.quarantined_at_unix_secs + QUARANTINE_RETENTION_SECS + 1;
            assert_eq!(store.expire_quarantined(now, &view).await.unwrap(), 1);
        }
        assert!(store.sweep(&view).await.unwrap().is_empty());
        assert!(!view.contains(&root));
        assert!(store.load_all().await.unwrap().is_empty());
    }
}
