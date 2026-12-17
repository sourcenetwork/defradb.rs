use super::*;

/// Both rows are due for expiry. Between planning and deletion a re-push
/// produces the same rejection, down to the stamp, diagnostic and held slot.
/// Only the unchanged row belongs to this pass; the next can take the rewrite.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
async fn retention_keeps_identical_rewrites() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let before = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let root = cid(b"rewritten");
    let entry = quarantined("doc", "terminal");
    let now = entry.quarantined_at_unix_secs + QUARANTINE_RETENTION_SECS + 1;
    assert_eq!(
        register(&before, &view, root, &entry.record, 1).await,
        Admission::Registered { retired: None }
    );
    before.quarantine(&root, &entry, &view).await.unwrap();
    let original = before.load_quarantined().await.unwrap();
    before
        .quarantine(&cid(b"unchanged"), &quarantined("other", "terminal"), &view)
        .await
        .unwrap();
    let store = PendingDagStore::new(Arc::new(RefreshesBefore {
        inner,
        root,
        replacement: entry,
        view: Arc::clone(&view),
        owed: std::sync::atomic::AtomicBool::new(true),
    }));

    assert_eq!(store.expire_quarantined(now, &view).await.unwrap(), 1);
    assert_eq!(store.load_quarantined().await.unwrap(), original);
    assert_eq!(view.quarantined(), 1);
    let probe = cid(b"probe");
    assert_eq!(
        register(&before, &view, probe, &record("probe"), 1).await,
        Admission::AtCapacity,
        "the rewrite still owns the only slot"
    );

    assert_eq!(store.expire_quarantined(now, &view).await.unwrap(), 1);
    assert_eq!(view.quarantined(), 0);
    assert_eq!(
        register_within(&before, &view, probe, &[], &record("probe"), 1, 1).await,
        Admission::Registered { retired: None },
        "the next pass returns the slot and charge"
    );
}
