//! Opening a disk image from a newer node must not rewrite it, even if
//! the store does not contain a collection yet.
use db::definition::migration::document_parts::{CURRENT_DOCUMENT_FORMAT, DOCUMENT_FORMAT_KEY};
use db::DB;
use storage::corekv::Store;
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.storage.document_format")]
fn a_newer_document_stamp_survives_refused_startup() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let future = CURRENT_DOCUMENT_FORMAT + 1;
        let key = [b"s", DOCUMENT_FORMAT_KEY].concat();
        let store = RegolithStore::open(dir.path()).unwrap();
        {
            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(&key, &future.to_be_bytes()).await.unwrap();
            txn.commit().await.unwrap();
        }
        store.close().await.unwrap();
        drop(store);
        for _ in 0..2 {
            let store = RegolithStore::open(dir.path()).unwrap();
            let Err(error) = DB::open(store.clone()).await else { panic!("future store accepted") };
            assert_eq!(error.to_string(), format!("store document format {future} is not readable by this node's format {CURRENT_DOCUMENT_FORMAT}: open it with the node version that wrote it"));
            {
                let txn = store.new_txn(true).await.unwrap();
                assert_eq!(&txn.get(&key).await.unwrap().unwrap()[..], &future.to_be_bytes());
            }
            store.close().await.unwrap();
        }
    }).unwrap();
}
