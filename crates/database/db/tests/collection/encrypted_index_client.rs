//! The core's encrypted index operations, which every client calls: one in
//! a transaction lands on its commit, one outside commits on its own, and a
//! missing collection or transaction is reported in Go's words.

use std::sync::Arc;

use db::{DbTransactionRegistry, EncryptedIndexError, DB};
use defra_core::{RequestContext, TxnId};
use query::txn::TransactionRegistry;
use storage::corekv::Key;
use storage::keys::DatastoreSE;
use storage::RegolithStore;

async fn registry_with(sdl: &str) -> (Arc<DB>, DbTransactionRegistry) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&RequestContext::default(), sdl)
        .await
        .unwrap();
    let registry = DbTransactionRegistry::new(Arc::clone(&db));
    (db, registry)
}

fn encrypted_on_user(db: &DB) -> usize {
    db.get_collection("User")
        .unwrap()
        .unwrap()
        .schema()
        .encrypted_indexes
        .len()
}

#[test]
fn an_encrypted_index_added_in_a_transaction_lands_on_its_commit() {
    workers::block_on(async {
        let (db, registry) = registry_with("type User { name: String }").await;
        let outside = RequestContext::default();
        let handle = registry.begin_as(&outside, false).await.unwrap();
        let in_txn = outside
            .clone()
            .with_txn(Some(handle.as_str().parse::<TxnId>().unwrap()));

        registry
            .add_encrypted_index_as(&in_txn, "User", "name")
            .await
            .unwrap();
        assert_eq!(encrypted_on_user(&db), 0, "not committed yet");
        let listed = registry
            .encrypted_indexes_as(&in_txn, "User")
            .await
            .unwrap();
        assert_eq!(listed, ["name"], "the transaction sees its own index");
        let all = registry.all_encrypted_indexes_as(&in_txn).await.unwrap();
        assert_eq!(all, [("User".to_owned(), vec!["name".to_owned()])]);
        let committed = registry.all_encrypted_indexes_as(&outside).await.unwrap();
        assert!(
            committed.is_empty(),
            "nobody else sees it before the commit"
        );

        registry.commit(&handle).await.unwrap();
        assert_eq!(encrypted_on_user(&db), 1, "the commit lands it");
        let all = registry.all_encrypted_indexes_as(&outside).await.unwrap();
        assert_eq!(all.len(), 1, "everyone sees it once committed");
    })
    .unwrap();
}

#[test]
fn encrypted_index_changes_outside_a_transaction_keep_each_other() {
    workers::block_on(async {
        let (db, registry) = registry_with("type User { name: String age: Int }").await;
        let context = RequestContext::default();

        registry
            .add_encrypted_index_as(&context, "User", "name")
            .await
            .unwrap();
        registry
            .add_encrypted_index_as(&context, "User", "age")
            .await
            .unwrap();
        assert_eq!(encrypted_on_user(&db), 2, "the second add keeps the first");
        let again = registry
            .add_encrypted_index_as(&context, "User", "name")
            .await
            .unwrap_err();
        assert!(matches!(
            &again,
            db::Error::EncryptedIndexExists(field) if field == "name"
        ));
        assert_eq!(
            again.to_string(),
            "encrypted index already exists on this field. Field: name"
        );

        registry
            .delete_encrypted_index_as(&context, "User", "name")
            .await
            .unwrap();
        let listed = registry
            .encrypted_indexes_as(&context, "User")
            .await
            .unwrap();
        assert_eq!(listed, ["age"]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.searchable_encryption.index.lifecycle")]
fn encrypted_index_sweeps_only_its_own_records_in_the_callers_transaction() {
    workers::block_on(async {
        let (db, _) = registry_with(
            "type User { name: String @encryptedIndex nameLong: String @encryptedIndex }",
        )
        .await;
        let user = db.get_collection("User").unwrap().unwrap();
        let id = user.collection_id();
        let first = DatastoreSE::new(id, "name", vec![1], "doc1").bytes();
        let second = DatastoreSE::new(id, "name", vec![2], "doc2").bytes();
        let sibling = DatastoreSE::new(id, "nameLong", vec![1], "doc1").bytes();
        let other = DatastoreSE::new("other", "name", vec![1], "doc1").bytes();
        let txn = db.new_txn(false).await.unwrap();
        for key in [&first, &second, &sibling, &other] {
            txn.datastore().unwrap().set(key, &[]).await.unwrap();
        }
        txn.commit().await.unwrap();

        let txn = db.new_txn(false).await.unwrap();
        db.delete_encrypted_index_in(&txn, "User", "name")
            .await
            .unwrap();
        let store = txn.datastore().unwrap();
        assert!(store.get(&first).await.unwrap().is_none());
        assert!(store.get(&second).await.unwrap().is_none());
        assert!(store.get(&sibling).await.unwrap().is_some());
        assert!(store.get(&other).await.unwrap().is_some());
        drop(store);
        txn.discard().unwrap();

        let txn = db.new_txn(true).await.unwrap();
        assert!(txn
            .datastore()
            .unwrap()
            .get(&first)
            .await
            .unwrap()
            .is_some());
        txn.discard().unwrap();

        db.delete_encrypted_index("User", "name").await.unwrap();
        // A replicator can receive a delayed record without holding its document.
        let late = DatastoreSE::new(id, "name", vec![3], "doc3").bytes();
        let txn = db.new_txn(false).await.unwrap();
        let store = txn.datastore().unwrap();
        assert!(store.get(&first).await.unwrap().is_none());
        store.set(&late, &[]).await.unwrap();
        drop(store);
        txn.commit().await.unwrap();

        db.add_encrypted_index("User", "name").await.unwrap();
        let txn = db.new_txn(true).await.unwrap();
        let store = txn.datastore().unwrap();
        assert!(store.get(&late).await.unwrap().is_none());
        assert!(store.get(&sibling).await.unwrap().is_some());
        assert!(store.get(&other).await.unwrap().is_some());
    })
    .unwrap();
}

#[test]
fn a_missing_collection_is_reported_alike_in_and_outside_a_transaction() {
    workers::block_on(async {
        let (_db, registry) = registry_with("type User { name: String }").await;
        let outside = RequestContext::default();
        let handle = registry.begin_as(&outside, false).await.unwrap();
        let in_txn = outside
            .clone()
            .with_txn(Some(handle.as_str().parse::<TxnId>().unwrap()));

        for context in [&outside, &in_txn] {
            let added = registry.add_encrypted_index_as(context, "Nope", "name").await;
            let listed = registry.encrypted_indexes_as(context, "Nope").await;
            let deleted = registry
                .delete_encrypted_index_as(context, "Nope", "name")
                .await;
            for error in [added.unwrap_err(), listed.unwrap_err(), deleted.unwrap_err()] {
                let db::Error::EncryptedIndex(source) = &error else {
                    panic!("{error:?}");
                };
                assert!(
                    matches!(source.as_ref(), EncryptedIndexError::CollectionMissing(name) if name == "Nope"),
                    "{error:?}"
                );
                assert_eq!(error.to_string(), "collection not found. Name: Nope");
            }
        }
    })
    .unwrap();
}

#[test]
fn a_transaction_that_is_not_open_is_reported_in_gos_words() {
    workers::block_on(async {
        let (_db, registry) = registry_with("type User { name: String }").await;
        let outside = RequestContext::default();
        let handle = registry.begin_as(&outside, false).await.unwrap();
        let in_txn = outside
            .clone()
            .with_txn(Some(handle.as_str().parse::<TxnId>().unwrap()));
        registry.discard(&handle).await.unwrap();

        let added = registry
            .add_encrypted_index_as(&in_txn, "User", "name")
            .await;
        assert!(
            matches!(&added, Err(db::Error::EncryptedIndex(source))
                if matches!(source.as_ref(), EncryptedIndexError::TransactionNotFound)),
            "{added:?}"
        );
        let all = registry.all_encrypted_indexes_as(&in_txn).await;
        assert_eq!(all.unwrap_err().to_string(), "transaction not found");
    })
    .unwrap();
}
