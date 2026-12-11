use db::{definition::loader::get_collection_version_ids, DB};
use schema::CollectionVersion;
use storage::corekv::Key;
use storage::keys::systemstore::{CollectionKey, CollectionVersionKey};
use storage::RegolithStore;

const INITIAL: &str = "z-initial";
const LATER: &str = "a-later";

async fn version_ids(indexed_initial: bool, stored_initial: bool) -> Vec<String> {
    let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    let txn = db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    systemstore
        .set(&CollectionVersionKey::new(INITIAL, LATER).bytes(), b"1")
        .await
        .unwrap();
    if indexed_initial {
        systemstore
            .set(&CollectionVersionKey::new(INITIAL, INITIAL).bytes(), b"1")
            .await
            .unwrap();
    }
    if stored_initial {
        let definition = CollectionVersion::new("Users", INITIAL, INITIAL, Vec::new());
        systemstore
            .set(
                &CollectionKey::new(INITIAL).bytes(),
                &serde_json::to_vec(&definition).unwrap(),
            )
            .await
            .unwrap();
    }
    drop(systemstore);
    txn.commit().await.unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let ids = get_collection_version_ids(&txn.systemstore().unwrap(), INITIAL)
        .await
        .unwrap();
    txn.discard().unwrap();
    ids
}

#[test]
fn an_indexed_initial_version_is_first_even_without_a_stored_definition() {
    workers::block_on(async {
        assert_eq!(version_ids(true, false).await, [INITIAL, LATER]);
    })
    .unwrap();
}

#[test]
fn a_stored_unindexed_initial_version_is_prepended() {
    workers::block_on(async {
        assert_eq!(version_ids(false, true).await, [INITIAL, LATER]);
    })
    .unwrap();
}

#[test]
fn an_absent_initial_version_is_not_invented() {
    workers::block_on(async {
        assert_eq!(version_ids(false, false).await, [LATER]);
    })
    .unwrap();
}
