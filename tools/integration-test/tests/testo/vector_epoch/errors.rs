use storage::backends::regolith::RegolithStoreOptions;
use storage::testing::{Fault, FaultEnv};

use super::*;

pub(super) async fn check() {
    let dir = tempfile::tempdir().unwrap();
    let env = Arc::new(FaultEnv::default());
    let mut options = RegolithStoreOptions::default();
    options.engine = regolith::Options::embedded()
        .env(env.clone())
        .durability(regolith::DurabilityMode::Immediate)
        .max_background_compactions(0);
    let fixture = Fixture::open(
        RegolithStore::open_with_options(dir.path(), options).unwrap(),
        Some(SDL),
    )
    .await;
    fixture.seed_old().await;
    fixture.switch().await;
    let txn = fixture.db.new_txn(false).await.unwrap();
    assert!(!fixture
        .index
        .cleanup_page(&mut txn.datastore().unwrap(), 3)
        .await
        .unwrap());
    env.arm(Fault::StorageFull);
    let error = txn.commit().await.unwrap_err();
    assert!(error.is_storage_full(), "{error:?}");
    env.disarm();
    let error = fixture
        .db
        .truncate_collection_as(&RequestContext::ambient(), "Item", None)
        .await
        .unwrap_err();
    assert!(error.is_wal_latched(), "{error:?}");
    assert!(error.is_storage_full(), "{error:?}");
    // Closing a latched store can report the same durable failure.
    let _ = fixture.db.close().await;
}
