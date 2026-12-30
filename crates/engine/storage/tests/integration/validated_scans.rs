//! Prefix range dependencies include empty scans and work through namespaces.
use storage::corekv::{Error, IterOptions, Store};
use storage::RegolithStore;

async fn phantom_race(store: impl Store) {
    for reverse in [false, true] {
        let mut decision = store.new_txn(false).await.unwrap();
        let mut iter = decision
            .iterator(
                IterOptions::new()
                    .with_prefix(b"owners/".to_vec())
                    .with_reverse(reverse)
                    .with_validation(true),
            )
            .await
            .unwrap();
        while iter.next().await.unwrap().is_some() {}
        iter.close().await.unwrap();
        drop(iter);
        let mut concurrent = store.new_txn(false).await.unwrap();
        concurrent
            .set(if reverse { b"owners/b" } else { b"owners/a" }, b"owner")
            .await
            .unwrap();
        concurrent.commit().await.unwrap();
        decision.set(b"authorized", b"effect").await.unwrap();
        assert!(matches!(
            decision.commit().await,
            Err(Error::TxnConflictDetails(_))
        ));
    }
}

#[test]
fn exhausted_validated_ranges_detect_new_members() {
    workers::block_on(async {
        phantom_race(RegolithStore::in_memory().unwrap()).await;
        phantom_race(storage::stores::datastore::Datastore::new(
            std::sync::Arc::new(RegolithStore::in_memory().unwrap()),
        ))
        .await;
    })
    .unwrap()
}

async fn partial_scan_race(store: &dyn Store, reverse: bool, inserted: &str, conflicts: bool) {
    let mut seed = store.new_txn(false).await.unwrap();
    seed.set(b"owners/b", b"owner").await.unwrap();
    seed.set(b"owners/d", b"owner").await.unwrap();
    seed.commit().await.unwrap();

    let mut decision = store.new_txn(false).await.unwrap();
    let mut iter = decision
        .iterator(
            IterOptions::new()
                .with_prefix(b"owners/".to_vec())
                .with_reverse(reverse)
                .with_validation(true),
        )
        .await
        .unwrap();
    let first = iter.next().await.unwrap().unwrap();
    let expected = if reverse { b"owners/d" } else { b"owners/b" };
    assert_eq!(first.key.as_slice(), expected);
    iter.close().await.unwrap();
    drop(iter);

    let mut concurrent = store.new_txn(false).await.unwrap();
    concurrent.set(inserted.as_bytes(), b"new").await.unwrap();
    concurrent.commit().await.unwrap();
    decision.set(b"authorized", b"effect").await.unwrap();
    let result = decision.commit().await;
    if conflicts {
        let Err(Error::TxnConflictDetails(details)) = result else {
            panic!("expected a range conflict for {inserted}, reverse={reverse}: {result:?}");
        };
        assert_eq!(details.access, regolith::Access::ScannedRange);
        assert_eq!(details.winning_write, regolith::WriteKind::Put);
    } else {
        result.unwrap();
    }

    let fresh = store.new_txn(true).await.unwrap();
    assert_eq!(
        fresh.get(inserted.as_bytes()).await.unwrap().as_deref(),
        Some(b"new".as_slice())
    );
    assert_eq!(
        fresh.get(b"authorized").await.unwrap().as_deref(),
        (!conflicts).then_some(b"effect".as_slice())
    );
}

#[test]
#[mantra_macros::req_test("defra.txn.partial_scan")]
fn a_partial_scan_validates_the_initial_gap_but_not_the_unread_tail() {
    workers::block_on(async {
        for (reverse, inserted, conflicts) in [
            (false, "owners/a", true),
            (false, "owners/e", false),
            (true, "owners/e", true),
            (true, "owners/a", false),
        ] {
            let direct = RegolithStore::in_memory().unwrap();
            partial_scan_race(&direct, reverse, inserted, conflicts).await;
            let datastore = storage::stores::datastore::Datastore::new(std::sync::Arc::new(
                RegolithStore::in_memory().unwrap(),
            ));
            partial_scan_race(&datastore, reverse, inserted, conflicts).await;
        }
    })
    .unwrap()
}
