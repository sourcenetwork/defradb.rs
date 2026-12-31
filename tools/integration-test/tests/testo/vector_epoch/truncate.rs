use storage::keys::datastore::{vector_epoch_cleanup_key, vector_live_epoch_key};

use super::*;

pub(super) async fn check() {
    let fixture = Fixture::memory(SDL).await;
    fixture.seed_old().await;
    let old_graph = fixture.graph(0).await;
    let old_pending = fixture.pending(0).await;
    let pointer = vector_live_epoch_key(fixture.collection, fixture.id);
    let previous = fixture.get(&pointer).await;
    let aborted = fixture.db.new_txn(false).await.unwrap();
    assert!(fixture
        .index
        .begin_epoch_cleanup(&mut aborted.datastore().unwrap())
        .await
        .unwrap());
    aborted.discard().unwrap();
    assert_eq!(fixture.get(&pointer).await, previous);
    assert_eq!(fixture.graph(0).await, old_graph);
    assert_eq!(fixture.pending(0).await, old_pending);
    assert!(fixture
        .get(&vector_epoch_cleanup_key(fixture.collection, fixture.id))
        .await
        .is_none());
    fixture
        .db
        .truncate_collection_as(&RequestContext::ambient(), "Item", None)
        .await
        .unwrap();
    assert!(fixture.graph(0).await.is_empty());
    assert!(fixture.pending(0).await.is_empty());
    assert_eq!(
        fixture
            .get(&vector_live_epoch_key(fixture.collection, fixture.id))
            .await,
        Some(1u32.to_be_bytes().to_vec())
    );
    assert!(fixture
        .get(&vector_epoch_cleanup_key(fixture.collection, fixture.id))
        .await
        .is_none());
    fixture.save(1000, [1.0, 0.0, 0.0, 0.0]).await;
    assert_eq!(fixture.nearest([1.0, 0.0, 0.0, 0.0]).await, 1000);
    assert!(!fixture.graph(1).await.is_empty());
    fixture
        .db
        .truncate_collection_as(&RequestContext::ambient(), "Item", None)
        .await
        .unwrap();
    assert!(fixture.graph(1).await.is_empty());
    assert_eq!(
        fixture.get(&pointer).await,
        Some(2u32.to_be_bytes().to_vec())
    );
    fixture.save(2000, [0.0, 0.0, 1.0, 0.0]).await;
    assert_eq!(fixture.nearest([0.0, 0.0, 1.0, 0.0]).await, 2000);
    assert!(!fixture.graph(2).await.is_empty());
}
