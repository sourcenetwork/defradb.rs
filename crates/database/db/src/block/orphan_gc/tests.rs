//! The orphan sweep's decision overtaken by an import taking its turn
//! (`defra.orphan_gc.import`).

use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use storage::corekv::Key;
use storage::keys::blockstore::ToMergeIndexKey;
use storage::stores::blockstore::import_marker_value;
use storage::RegolithStore;

use crate::DB;

/// A decision that counted no import and reclaims a block a refused import
/// left does not commit once an import took its turn: the block stays, and
/// decided again with the import running it is left, then reclaimed once
/// the import ended.
#[test]
#[mantra_macros::req_test("defra.orphan_gc.import")]
fn a_decision_an_import_began_under_does_not_commit() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let database = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
        let blockstore = DefraBlockstore::new(store, true);
        let bytes = b"a block a refused import left";
        let block = defra_core::block::generate_cid_from_bytes(bytes).unwrap();
        blockstore.put(&block, bytes).await.unwrap();
        let txn = database.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(
                &ToMergeIndexKey::new(block).bytes(),
                &import_marker_value(0),
            )
            .await
            .unwrap();
        txn.commit().await.unwrap();

        let decision = database.new_txn(false).await.unwrap();
        assert_eq!(
            database
                .decide_in(&decision, u64::MAX, &[block])
                .await
                .unwrap(),
            (1, 0)
        );
        let turn = crate::backup::ImportTurn::take(&database).await.unwrap();
        assert!(decision.commit().await.is_err());
        assert!(blockstore.has(&block).await.unwrap());

        let report = database
            .decide_orphans(u64::MAX, vec![block])
            .await
            .unwrap();
        assert_eq!(report.reclaimed, 0);
        drop(turn);
        let report = database
            .decide_orphans(u64::MAX, vec![block])
            .await
            .unwrap();
        assert_eq!(report.reclaimed, 1);
        assert!(!blockstore.has(&block).await.unwrap());
    })
    .unwrap();
}
