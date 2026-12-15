use super::replace_cache_rows;
use crate::DB;
use datastore::BasicTxn;
use std::sync::Arc;
use storage::corekv::{
    transact, Key, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryOptions, RetryTxn,
};
use storage::keys::datastore::ViewCacheKey;
use storage::RegolithStore;

/// One cache replacement as its own retried transaction.
struct ReplaceViewCache {
    collection_id: u32,
    rows: Vec<Vec<u8>>,
    crdts: storage::Crdts,
}

impl RetryAttemptFn for ReplaceViewCache {
    fn run<'attempt>(
        &'attempt mut self,
        retry: &'attempt mut dyn RetryTxn,
    ) -> RetryAttemptFuture<'attempt> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            let txn = BasicTxn::from_retry_attempt_io(io, 0, self.crdts.clone());
            replace_cache_rows(&txn.datastore(), self.collection_id, &self.rows)
                .await
                .map_err(|error| crate::error::retry_io_error(crate::Error::Datastore(error)))?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(|error| crate::error::retry_io_error(crate::Error::Datastore(error)))?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

struct OverlappingRefresh {
    store: Arc<storage::DynStore>,
    shorter: ReplaceViewCache,
    longer: Option<ReplaceViewCache>,
}

impl RetryAttemptFn for OverlappingRefresh {
    fn run<'attempt>(
        &'attempt mut self,
        txn: &'attempt mut dyn RetryTxn,
    ) -> RetryAttemptFuture<'attempt> {
        Box::pin(async move {
            let result = self.shorter.run(txn).await?;
            // Publish the larger result after the short refresh has scanned,
            // so only a fresh scan can discover and remove the trailing row.
            if let Some(longer) = self.longer.take() {
                transact::<_, ()>(&*self.store, RetryOptions::new(1), None, Box::new(longer))
                    .await?;
            } else {
                assert_eq!(
                    txn.previous_conflict().unwrap().access,
                    regolith::Access::ScannedRange,
                );
            }
            Ok(result)
        })
    }
}

#[test]
fn concurrent_cache_replacement_removes_rows_inserted_after_its_scan() {
    workers::block_on(async {
        let db = DB::open(RegolithStore::in_memory().unwrap()).await.unwrap();
        let collection_id = 1;
        let first = br#"{"value":1}"#;
        let trailing = br#"{"value":2}"#;
        transact::<_, ()>(
            &**db.store(),
            RetryOptions::new(1),
            None,
            Box::new(ReplaceViewCache {
                collection_id,
                rows: vec![first.to_vec()],
                crdts: db.crdts().clone(),
            }),
        )
        .await
        .unwrap();
        let attempt = OverlappingRefresh {
            store: db.store().clone(),
            shorter: ReplaceViewCache {
                collection_id,
                rows: vec![first.to_vec()],
                crdts: db.crdts().clone(),
            },
            longer: Some(ReplaceViewCache {
                collection_id,
                rows: vec![first.to_vec(), trailing.to_vec()],
                crdts: db.crdts().clone(),
            }),
        };

        transact::<_, ()>(&**db.store(), RetryOptions::new(2), None, Box::new(attempt))
            .await
            .unwrap();

        let txn = db.new_txn(true).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let first_key = ViewCacheKey::new(collection_id, 0).bytes();
        let trailing_key = ViewCacheKey::new(collection_id, 1).bytes();
        assert_eq!(
            datastore.get(&first_key).await.unwrap().as_deref(),
            Some(first.as_slice())
        );
        assert!(
            !datastore.has(&trailing_key).await.unwrap(),
            "the shorter refresh left a row from the longer refresh"
        );
    })
    .unwrap();
}
