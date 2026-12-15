use storage::keys::datastore::{vector_epoch_cleanup_key, vector_live_epoch_key};

use super::*;

pub(super) async fn reopen() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::open(RegolithStore::open(root.path()).unwrap(), Some(SDL)).await;
    fixture.seed_old().await;
    fixture.switch().await;
    fixture.save(1000, [1.0, 0.0, 0.0, 0.0]).await;
    let before = fixture.graph(0).await.len() + fixture.pending(0).await.len();
    assert!(!fixture.page(3).await);
    let after_page = fixture.graph(0).await.len() + fixture.pending(0).await.len();
    assert_eq!(before - after_page, 3, "the interrupted page stays bounded");
    assert!(!fixture.graph(0).await.is_empty());
    let marker = vector_epoch_cleanup_key(fixture.collection, fixture.id);
    assert!(fixture.get(&marker).await.is_some());
    fixture.db.close().await.unwrap();
    drop(fixture);

    let reopened = Fixture::open(RegolithStore::open(root.path()).unwrap(), None).await;
    assert!(
        reopened.graph(0).await.is_empty(),
        "open must finish the recorded graph cleanup"
    );
    assert!(
        reopened.pending(0).await.is_empty(),
        "open must finish the recorded log cleanup"
    );
    assert!(reopened.get(&marker).await.is_none());
    eprintln!("retired keys: {before} -> {after_page} after a 3-entry page -> 0 on reopen");
    assert_eq!(reopened.nearest([1.0, 0.0, 0.0, 0.0]).await, 1000);
    assert_eq!(
        reopened
            .get(&vector_live_epoch_key(reopened.collection, reopened.id))
            .await,
        Some(1u32.to_be_bytes().to_vec())
    );
    reopened.db.close().await.unwrap();
}

pub(super) async fn drop_index() {
    let fixture = Fixture::memory(SDL).await;
    fixture.seed_old().await;
    let old_log = vector_pending_log(fixture.collection, fixture.id, 0);
    let head = fixture.get(old_log.head_key()).await;
    fixture.switch().await;
    assert!(!fixture.page(3).await);
    fixture.save(1000, [1.0, 0.0, 0.0, 0.0]).await;
    assert!(!fixture.graph(1).await.is_empty());
    fixture.db.drop_index("Item", "target_idx").await.unwrap();
    for epoch in [0, 1] {
        assert!(
            fixture.graph(epoch).await.is_empty(),
            "epoch {epoch} leaked"
        );
        assert!(
            fixture.pending(epoch).await.is_empty(),
            "epoch {epoch} log leaked"
        );
    }
    assert!(fixture
        .get(&vector_live_epoch_key(fixture.collection, fixture.id))
        .await
        .is_none());
    assert!(fixture
        .get(&vector_epoch_cleanup_key(fixture.collection, fixture.id))
        .await
        .is_none());
    assert_eq!(
        fixture.get(old_log.head_key()).await,
        head,
        "a drop cannot rewind the append head"
    );
}

pub(super) async fn reindex_clear() {
    let fixture = Fixture::memory(SDL).await;
    fixture.seed_old().await;
    fixture.switch().await;
    fixture.save(1000, [1.0, 0.0, 0.0, 0.0]).await;
    let mut after = None;
    let mut pages = 0;
    loop {
        let before = fixture.graph(0).await.len()
            + fixture.pending(0).await.len()
            + fixture.graph(1).await.len()
            + fixture.pending(1).await.len();
        let txn = fixture.db.new_txn(false).await.unwrap();
        let (removed, last) = fixture
            .index
            .remove_page(&mut txn.datastore().unwrap(), after.as_deref(), 3)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let left = fixture.graph(0).await.len()
            + fixture.pending(0).await.len()
            + fixture.graph(1).await.len()
            + fixture.pending(1).await.len();
        assert_eq!(removed, before - left, "pages report actual removals");
        assert!(removed <= 3);
        pages += 1;
        if removed < 3 {
            break;
        }
        after = last;
    }
    assert_eq!(
        fixture
            .get(&vector_live_epoch_key(fixture.collection, fixture.id))
            .await,
        Some(1u32.to_be_bytes().to_vec()),
        "a retained index cannot rewind its epoch"
    );
    assert!(fixture
        .get(&vector_epoch_cleanup_key(fixture.collection, fixture.id))
        .await
        .is_none());
    eprintln!("reindex clear: {pages} pages, at most 3 graph/log entries per page");
}
