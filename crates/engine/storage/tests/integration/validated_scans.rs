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

async fn pre_seek_race<S>(store: S, inserted: &[u8], expect_conflict: bool)
where
    S: Store,
{
    let mut seed = store.new_txn(false).await.unwrap();
    seed.set(b"owners/b", b"bob").await.unwrap();
    seed.set(b"owners/d", b"dan").await.unwrap();
    seed.commit().await.unwrap();

    let mut decision = store.new_txn(false).await.unwrap();
    let mut iter = decision
        .iterator(
            IterOptions::new()
                .with_prefix(b"owners/".to_vec())
                .with_validation(true),
        )
        .await
        .unwrap();
    let first = iter.next().await.unwrap().unwrap();
    assert_eq!(first.key, b"owners/b");
    assert_eq!(first.value.as_ref(), b"bob");
    assert!(iter.seek(b"owners/d").await.unwrap());
    let positioned = iter.next().await.unwrap().unwrap();
    assert_eq!(positioned.key, b"owners/d");
    assert_eq!(positioned.value.as_ref(), b"dan");
    iter.close().await.unwrap();
    drop(iter);

    let mut concurrent = store.new_txn(false).await.unwrap();
    concurrent.set(inserted, b"alice").await.unwrap();
    concurrent.commit().await.unwrap();
    decision.set(b"authorized", b"effect").await.unwrap();
    let expected = if expect_conflict {
        assert!(matches!(
            decision.commit().await,
            Err(Error::TxnConflictDetails(_))
        ));
        None
    } else {
        decision.commit().await.unwrap();
        Some(b"effect".as_slice())
    };

    let fresh = store.new_txn(true).await.unwrap();
    assert_eq!(
        fresh.get(inserted).await.unwrap().as_deref(),
        Some(b"alice".as_slice())
    );
    assert_eq!(fresh.get(b"authorized").await.unwrap().as_deref(), expected);
}

#[test]
#[mantra_macros::req_test("defra.txn.validated_range_before_seek")]
fn a_seek_keeps_the_previously_consumed_range_validated() {
    workers::block_on(async {
        for (inserted, expect_conflict) in [(b"owners/a", true), (b"owners.a", false)] {
            pre_seek_race(
                RegolithStore::in_memory().unwrap(),
                inserted,
                expect_conflict,
            )
            .await;
            pre_seek_race(
                storage::stores::datastore::Datastore::new(std::sync::Arc::new(
                    RegolithStore::in_memory().unwrap(),
                )),
                inserted,
                expect_conflict,
            )
            .await;
        }
    })
    .unwrap()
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
