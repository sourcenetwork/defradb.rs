//! A transaction's view stamp moves with every change to the collections its
//! provider answers, and only then: writing documents keeps it, staging a
//! migration or rolling a statement back moves it, and a change to any key
//! outside the counted ones changes nothing the provider answers.

use std::sync::Arc;

use document::{Document, NormalValue};
use lens::{LensConfig, LensModule};
use query::fetcher::CollectionProvider;
use query::mutator::DocMutator;
use schema::CollectionVersion;
use storage::corekv::IterOptions;
use storage::RegolithStore;

use super::TxnCollectionProvider;
use crate::database::DB;
use crate::txn::{reclaim, LentTxn};
use crate::write::doc::DbDocMutator;

const SDL: &str = "type Users { name: String @index age: Int } \
                   type Books { title: String @index author: Users }";

async fn db() -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    db
}

fn empty_module() -> LensModule {
    LensModule::from_bytes(vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00])
}

async fn create_user(db: &Arc<DB>, txn: &LentTxn, name: &str) {
    let users = query::parse_sdl(SDL)
        .unwrap()
        .into_iter()
        .find(|collection| collection.name == "Users")
        .unwrap();
    let mut doc = Document::new(users);
    doc.set("name", NormalValue::String(name.into())).unwrap();
    DbDocMutator::lent_with_broadcaster(db.clone(), txn, None)
        .create("Users", doc)
        .await
        .unwrap();
}

/// Every collection the provider lists, as it answers them.
async fn view(provider: &TxnCollectionProvider) -> Vec<Arc<CollectionVersion>> {
    let mut names = provider.list_collections().await.unwrap();
    names.sort_unstable();
    let mut collections = Vec::new();
    for name in names {
        collections.push(provider.get_collection(&name).await.unwrap().unwrap());
    }
    collections
}

#[test]
fn writing_documents_keeps_the_stamp() {
    workers::block_on(async {
        let db = db().await;
        let txn: LentTxn = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(db.clone(), &txn);
        create_user(&db, &txn, "first").await;

        let stamp = provider.view_stamp().unwrap();
        for name in ["second", "third"] {
            create_user(&db, &txn, name).await;
        }
        assert_eq!(provider.view_stamp(), Some(stamp));
        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

/// Staging a migration rewrites definitions and owes a reindex, and drops the
/// collections the transaction had cached so each is read again from what it
/// wrote: its writes and its catalog move the stamp, and it stays the same
/// transaction.
#[test]
fn staging_a_migration_moves_the_stamp_through_its_writes() {
    workers::block_on(async {
        let db = db().await;
        let txn: LentTxn = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(db.clone(), &txn);
        let users = provider.get_collection("Users").await.unwrap().unwrap();

        let [serial, generation, writes] = txn.view_stamp().unwrap();
        let stamp = provider.view_stamp();
        let config = LensConfig::new(&users.version_id, "users-next", empty_module());
        db.set_migration_in_txn(&txn, config, None).await.unwrap();

        let [moved_serial, moved_generation, moved_writes] = txn.view_stamp().unwrap();
        assert_eq!(moved_serial, serial);
        assert_ne!(moved_generation, generation);
        assert!(moved_writes > writes);
        assert_ne!(provider.view_stamp(), stamp);
        assert!(provider
            .get_collection_by_version_id("users-next")
            .await
            .unwrap()
            .is_some());
        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

#[test]
fn rolling_a_statement_back_moves_the_stamp() {
    workers::block_on(async {
        let db = db().await;
        let mut txn = db.new_txn(false).await.unwrap();
        txn.make_explicit();
        let before = txn.view_stamp().unwrap();
        txn.set_statement_savepoint().unwrap();
        txn.rollback_statement_savepoint().unwrap();
        assert_ne!(txn.view_stamp().unwrap(), before);
        txn.force_discard().unwrap();
    })
    .unwrap()
}

/// The guard for every writer: removing every systemstore key outside the
/// counted ones, the way a writer the stamp does not see would change them,
/// leaves the stamp in place, so it must leave the view in place too. The
/// view holds a definition, a migration's placeholder, an index being built
/// on one collection and a reindex owed on another, each of which changes
/// what the provider answers. A
/// provider that starts reading another key fails here.
#[test]
fn keys_outside_the_counted_ones_change_nothing_the_provider_answers() {
    workers::block_on(async {
        let db = db().await;
        let users = db.query_schema("Users").unwrap();
        let books = db.query_schema("Books").unwrap();
        let config = LensConfig::new(&users.version_id, "users-next", empty_module());
        db.set_migration(config, None).await.unwrap();

        let txn: LentTxn = Arc::new(db.new_txn(false).await.unwrap());
        create_user(&db, &txn, "first").await;
        let index = users.indexes.first().unwrap().id.to_string();
        let system = txn.systemstore().unwrap();
        crate::database::action::stage_action_start(
            &system,
            &users.collection_id,
            defra_core::Action::BACKFILL_INDEX,
            &index,
        )
        .await
        .unwrap();
        system
            .set(
                &[
                    storage::keys::systemstore::REINDEX_OWED_PREFIX,
                    books.collection_id.as_bytes(),
                ]
                .concat(),
                br#"{"token":17,"migration_destination":null}"#,
            )
            .await
            .unwrap();
        drop(system);
        let provider = TxnCollectionProvider::new(db.clone(), &txn);
        let before = view(&provider).await;
        let stamp = provider.view_stamp();

        let system = txn.systemstore().unwrap();
        let mut iter = system.iterator(IterOptions::new()).await.unwrap();
        let mut uncounted = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            if !storage::keys::systemstore::is_catalog_key(&pair.key) {
                uncounted.push(pair.key.to_vec());
            }
        }
        iter.close().await.unwrap();
        assert!(!uncounted.is_empty());
        for key in &uncounted {
            system.delete(key).await.unwrap();
        }
        drop(system);

        assert_eq!(provider.view_stamp(), stamp);
        assert_eq!(view(&provider).await, before);
        drop(provider);
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}
