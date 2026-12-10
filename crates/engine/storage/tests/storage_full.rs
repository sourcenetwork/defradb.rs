use std::sync::Arc;

use storage::backends::regolith::{RegolithStore, RegolithStoreOptions};
use storage::corekv::{Error, Store};
use storage::testing::{Fault, FaultEnv};

async fn write(store: &RegolithStore, key: &[u8], value: &[u8]) -> storage::Result<()> {
    let mut txn = store.new_txn(false).await?;
    txn.set(key, value).await?;
    txn.commit().await
}

fn full(error: Error) {
    assert!(
        !error.is_retriable(),
        "a failed WAL is not a transaction conflict"
    );
    let Error::Io(cause) = error else {
        panic!("typed storage failure lost")
    };
    assert_eq!(cause.kind(), std::io::ErrorKind::StorageFull);
}

fn latched(error: Error) {
    assert!(
        !error.is_retriable(),
        "a failed WAL is not a transaction conflict"
    );
    let Error::WalLatched(cause) = error else {
        panic!("typed latch failure lost")
    };
    assert_eq!(cause.kind(), std::io::ErrorKind::StorageFull);
    assert!(
        cause.to_string().contains("injected full storage"),
        "{cause}"
    );
}

#[test]
fn disk_full_and_latch_remain_typed_until_reopen_and_keep_committed_data() {
    let dir = tempfile::tempdir().unwrap();
    let env = Arc::new(FaultEnv::default());
    let mut options = RegolithStoreOptions::default();
    options.engine = regolith::Options::embedded()
        .env(env.clone())
        .durability(regolith::DurabilityMode::Immediate)
        .max_background_compactions(0);
    workers::block_on(async {
        let store = RegolithStore::open_with_options(dir.path(), options.clone()).unwrap();
        write(&store, b"retained", b"committed before the fault")
            .await
            .unwrap();
        env.arm(Fault::StorageFull);
        full(
            write(&store, b"uncertain", b"may already be in the WAL")
                .await
                .unwrap_err(),
        );
        env.disarm();
        let latched_error = write(&store, b"later", b"must not bypass the latch")
            .await
            .unwrap_err();
        assert_eq!(
            latched_error.commit_outcome(),
            Some(defra_core::CommitOutcome::NotCommitted)
        );
        latched(latched_error);
        let reader = store.new_txn(true).await.unwrap();
        assert_eq!(
            reader.get(b"retained").await.unwrap().unwrap().as_ref(),
            b"committed before the fault"
        );
        reader.commit().await.unwrap();
        drop(store);
        let reopened = RegolithStore::open_with_options(dir.path(), options).unwrap();
        let reader = reopened.new_txn(true).await.unwrap();
        assert_eq!(
            reader.get(b"retained").await.unwrap().unwrap().as_ref(),
            b"committed before the fault"
        );
        assert!(reader.get(b"later").await.unwrap().is_none());
        drop(reader);
        write(&reopened, b"recovered", b"new work").await.unwrap();
        reopened.close().await.unwrap();
    })
    .unwrap();
}
