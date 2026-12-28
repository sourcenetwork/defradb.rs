use super::*;
use crate::DB;
use storage::RegolithStore;

#[test]
fn reversed_concurrent_commits_receive_cursors_in_commit_order() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let first = db.new_txn(false).await.unwrap();
        let second = db.new_txn(false).await.unwrap();
        record(&first.systemstore().unwrap(), 1, "first")
            .await
            .unwrap();
        record(&second.systemstore().unwrap(), 1, "second")
            .await
            .unwrap();
        assert_eq!(
            number(&first.systemstore().unwrap(), &head_key(1))
                .await
                .unwrap(),
            0
        );
        second.commit().await.unwrap();
        first.commit().await.unwrap();
        let reader = db.new_txn(true).await.unwrap();
        assert_eq!(
            number(&reader.systemstore().unwrap(), &doc_key(1, 0, "second"))
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            number(&reader.systemstore().unwrap(), &doc_key(1, 0, "first"))
                .await
                .unwrap(),
            2
        );
    })
    .unwrap()
}

#[test]
fn rollback_is_atomic_and_duplicate_arrivals_do_not_advance() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        record(&txn.systemstore().unwrap(), 1, "rolled-back")
            .await
            .unwrap();
        txn.discard().unwrap();
        let txn = db.new_txn(false).await.unwrap();
        record(&txn.systemstore().unwrap(), 1, "peer-doc")
            .await
            .unwrap();
        record(&txn.systemstore().unwrap(), 1, "peer-doc")
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let txn = db.new_txn(false).await.unwrap();
        record(&txn.systemstore().unwrap(), 1, "peer-doc")
            .await
            .unwrap();
        assert_eq!(
            number(&txn.systemstore().unwrap(), &doc_key(1, 0, "rolled-back"))
                .await
                .unwrap(),
            0
        );
        record(&txn.systemstore().unwrap(), 2, "other-collection")
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let reader = db.new_txn(true).await.unwrap();
        let store = reader.systemstore().unwrap();
        assert_eq!(number(&store, &head_key(1)).await.unwrap(), 1);
        assert_eq!(number(&store, &doc_key(1, 0, "peer-doc")).await.unwrap(), 1);
        assert_eq!(number(&store, &head_key(2)).await.unwrap(), 1);
    })
    .unwrap()
}

#[test]
fn cursor_survives_database_reopen() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            record(&txn.systemstore().unwrap(), 1, "before-restart")
                .await
                .unwrap();
            txn.commit().await.unwrap();
        }
        let db = DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        record(&txn.systemstore().unwrap(), 1, "before-restart")
            .await
            .unwrap();
        record(&txn.systemstore().unwrap(), 1, "after-restart")
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let reader = db.new_txn(true).await.unwrap();
        let store = reader.systemstore().unwrap();
        assert_eq!(number(&store, &head_key(1)).await.unwrap(), 2);
        assert_eq!(
            number(&store, &doc_key(1, 0, "before-restart"))
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            number(&store, &doc_key(1, 0, "after-restart"))
                .await
                .unwrap(),
            2
        );
    })
    .unwrap()
}

#[test]
fn duplicate_appends_across_transactions_share_one_position() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let first = db.new_txn(false).await.unwrap();
        let second = db.new_txn(false).await.unwrap();
        record(&first.systemstore().unwrap(), 1, "same")
            .await
            .unwrap();
        record(&second.systemstore().unwrap(), 1, "same")
            .await
            .unwrap();
        first.commit().await.unwrap();
        second.commit().await.unwrap();
        let reader = db.new_txn(true).await.unwrap();
        assert_eq!(
            number(&reader.systemstore().unwrap(), &head_key(1))
                .await
                .unwrap(),
            1
        );
    })
    .unwrap()
}

async fn check_page(txn: &DbTxn, head: u64, present: bool) {
    for doc_ids in [None, Some(vec!["ann".into()])] {
        let options = DocumentArrivalOptions {
            collection: "Users".into(),
            after: 0,
            limit: 1,
            doc_ids,
        };
        let page = rows(txn, 1, &options).await.unwrap();
        assert_eq!((page.head, page.next), (head, head));
        if present {
            assert_eq!(
                page.entries,
                [DocumentArrival {
                    cursor: head,
                    doc_id: "ann".into(),
                }]
            );
        } else {
            assert!(page.entries.is_empty());
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.retention")]
fn legacy_arrivals_survive_reopen_until_retired() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            let legacy = AppendLog::new(b"/arrival/1/head".to_vec(), b"/arrival/1/row/".to_vec());
            txn.systemstore()
                .unwrap()
                .append(&legacy, b"ann", Some(b"/arrival/1/doc/ann"))
                .await
                .unwrap();
            txn.commit().await.unwrap();
        }
        {
            let db = DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            record(&txn.systemstore().unwrap(), 1, "ann").await.unwrap();
            txn.commit().await.unwrap();
            let before = db.new_txn(true).await.unwrap();
            let txn = db.new_txn(false).await.unwrap();
            retire(&txn.systemstore().unwrap(), 1, 1).await.unwrap();
            txn.commit().await.unwrap();
            check_page(&before, 1, true).await;
        }

        // A restart between the cut and physical cleanup cannot reveal old rows.
        let db = DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap();
        check_page(&db.new_txn(true).await.unwrap(), 1, false).await;
        let txn = db.new_txn(false).await.unwrap();
        for _ in 0..2 {
            record(&txn.systemstore().unwrap(), 1, "ann").await.unwrap();
        }
        txn.commit().await.unwrap();
        check_page(&db.new_txn(true).await.unwrap(), 2, true).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.retention")]
fn retirement_and_append_validate_each_other() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let first = db.new_txn(false).await.unwrap();
        record(&first.systemstore().unwrap(), 1, "ann")
            .await
            .unwrap();
        first.commit().await.unwrap();

        // A fresh append can commit between collection and publication.
        let cut = db.new_txn(false).await.unwrap();
        retire(&cut.systemstore().unwrap(), 1, 1).await.unwrap();
        let writer = db.new_txn(false).await.unwrap();
        record(&writer.systemstore().unwrap(), 1, "bob")
            .await
            .unwrap();
        writer.commit().await.unwrap();
        cut.commit().await.unwrap();
        let reader = db.new_txn(true).await.unwrap();
        assert_eq!(
            number(&reader.systemstore().unwrap(), &floor_key(1))
                .await
                .unwrap(),
            1
        );

        // Reusing a retired ticket requires a retry. A new DocID staged
        // before the cut must still commit and appear on both read paths.
        let fresh = db.new_txn(false).await.unwrap();
        record(&fresh.systemstore().unwrap(), 1, "cy")
            .await
            .unwrap();
        let writer = db.new_txn(false).await.unwrap();
        record(&writer.systemstore().unwrap(), 1, "ann")
            .await
            .unwrap();
        let cut = db.new_txn(false).await.unwrap();
        retire(&cut.systemstore().unwrap(), 1, 2).await.unwrap();
        cut.commit().await.unwrap();
        let error = writer.commit().await.unwrap_err();
        assert!(error.is_txn_conflict(), "{error}");
        check_page(&db.new_txn(true).await.unwrap(), 2, false).await;
        fresh.commit().await.unwrap();
        let repeat = db.new_txn(false).await.unwrap();
        record(&repeat.systemstore().unwrap(), 1, "cy")
            .await
            .unwrap();
        repeat.commit().await.unwrap();
        let reader = db.new_txn(true).await.unwrap();
        for doc_ids in [None, Some(vec!["cy".into()])] {
            let page = rows(
                &reader,
                1,
                &DocumentArrivalOptions {
                    collection: "Users".into(),
                    after: 0,
                    limit: 1,
                    doc_ids,
                },
            )
            .await
            .unwrap();
            assert_eq!((page.head, page.next), (3, 3));
            assert_eq!(
                page.entries,
                [DocumentArrival {
                    cursor: 3,
                    doc_id: "cy".into()
                }]
            );
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.retention")]
fn a_returning_doc_during_marking_keeps_its_ticket_across_the_cut() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        for (name, cut) in [("ann", 0), ("bob", 1), ("ann", 0), ("ann", 2), ("ann", 1)] {
            let txn = db.new_txn(false).await.unwrap();
            if cut != 0 {
                retire(&txn.systemstore().unwrap(), 1, cut).await.unwrap();
            }
            record(&txn.systemstore().unwrap(), 1, name).await.unwrap();
            txn.commit().await.unwrap();
        }
        let reader = db.new_txn(true).await.unwrap();
        assert_eq!(
            number(&reader.systemstore().unwrap(), &floor_key(1))
                .await
                .unwrap(),
            2
        );
        check_page(&reader, 3, true).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.retention")]
fn reading_a_retired_doc_by_id_does_not_conflict_with_its_return() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        for name in ["ann", "bob"] {
            let txn = db.new_txn(false).await.unwrap();
            record(&txn.systemstore().unwrap(), 1, name).await.unwrap();
            txn.commit().await.unwrap();
        }
        let cut = db.new_txn(false).await.unwrap();
        retire(&cut.systemstore().unwrap(), 1, 1).await.unwrap();
        cut.commit().await.unwrap();

        let reader = db.new_txn(false).await.unwrap();
        let options = DocumentArrivalOptions {
            collection: "Users".into(),
            after: 0,
            limit: 1,
            doc_ids: Some(vec!["ann".into()]),
        };
        let before = rows(&reader, 1, &options).await.unwrap();
        assert_eq!((before.head, before.next), (2, 2));
        assert!(before.entries.is_empty());
        reader
            .systemstore()
            .unwrap()
            .set(b"/other", b"kept")
            .await
            .unwrap();

        let writer = db.new_txn(false).await.unwrap();
        record(&writer.systemstore().unwrap(), 1, "ann")
            .await
            .unwrap();
        writer.commit().await.unwrap();
        reader.commit().await.unwrap();
        let after = rows(&db.new_txn(true).await.unwrap(), 1, &options)
            .await
            .unwrap();
        assert_eq!(
            after.entries,
            [DocumentArrival {
                cursor: 3,
                doc_id: "ann".into()
            }]
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.retention")]
fn cleanup_stops_at_the_retired_head() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let first = db.new_txn(false).await.unwrap();
        record(&first.systemstore().unwrap(), 1, "ann")
            .await
            .unwrap();
        first.commit().await.unwrap();

        for head in 1..=2 {
            let cut = db.new_txn(false).await.unwrap();
            retire(&cut.systemstore().unwrap(), 1, head).await.unwrap();
            cut.commit().await.unwrap();
            let writer = db.new_txn(false).await.unwrap();
            record(&writer.systemstore().unwrap(), 1, "ann")
                .await
                .unwrap();
            writer.commit().await.unwrap();
            drop_rows(&db, 1, head).await.unwrap();

            let txn = db.new_txn(true).await.unwrap();
            let store = txn.systemstore().unwrap();
            assert!(!store.has(&row_key(1, head)).await.unwrap());
            check_page(&txn, head + 1, true).await;
        }
    })
    .unwrap()
}
