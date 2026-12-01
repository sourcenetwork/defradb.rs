use crate::DB;
use storage::RegolithStore;

#[test]
fn reindex_is_requested_only_after_commit_and_never_after_discard() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        db.queue_reindex_after_commit(&txn.systemstore().unwrap(), "Users")
            .await
            .unwrap();
        assert!(db.deferred_drains.take_reindexes().is_empty());
        txn.discard().unwrap();
        assert!(db.deferred_drains.take_reindexes().is_empty());

        let txn = db.new_txn(false).await.unwrap();
        db.queue_reindex_after_commit(&txn.systemstore().unwrap(), "Users")
            .await
            .unwrap();
        assert!(db.deferred_drains.take_reindexes().is_empty());
        txn.commit().await.unwrap();
        assert_eq!(db.deferred_drains.take_reindexes(), ["Users"]);
    })
    .unwrap();
}
