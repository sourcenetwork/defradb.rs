//! The collection DocID bitmap survives a missing index by rebuilding it at
//! open from the documents and deletion markers already in the store.

use crate::common::schema::{test_schema, USERS_SDL};
use db::{AutoCommitMutator, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use std::sync::Arc;
use storage::corekv::Key;
use storage::keys::DocIDBitmapKey;
use storage::merge::docid_bitmap::live_documents;
use storage::RegolithStore;

async fn create_user(mutator: &AutoCommitMutator<RegolithStore>, name: &str) -> document::DocID {
    let mut doc = Document::new(test_schema());
    doc.set("name", NormalValue::String(name.to_owned()))
        .unwrap();
    mutator.create("Users", doc).await.unwrap().doc_id
}

async fn live_count(db: &Arc<DB<RegolithStore>>, collection_short_id: u32) -> u64 {
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let value = datastore
        .get_parts(&DocIDBitmapKey::new(collection_short_id).bytes(), &[])
        .await
        .unwrap();
    live_documents(value.as_deref()).unwrap().len()
}

#[test]
fn missing_bitmap_is_backfilled_after_open_migrations() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let short_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .resolved_root_id();

        let mutator = AutoCommitMutator::new(db.clone());
        create_user(&mutator, "alice").await;
        let bob = create_user(&mutator, "bob").await;
        mutator.delete("Users", &bob).await.unwrap();
        assert_eq!(live_count(&db, short_id).await, 1);

        let txn = db.new_txn(false).await.unwrap();
        txn.datastore()
            .unwrap()
            .delete(&DocIDBitmapKey::new(short_id).bytes())
            .await
            .unwrap();
        txn.commit().await.unwrap();
        drop(db);

        let reopened = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        assert_eq!(live_count(&reopened, short_id).await, 1);
        drop(reopened);

        let reopened_again = Arc::new(DB::open_from_arc(store).await.unwrap());
        assert_eq!(live_count(&reopened_again, short_id).await, 1);
    })
    .unwrap();
}

#[test]
fn a_document_created_through_the_datastore_is_counted_live() {
    workers::block_on(async {
        let db = Arc::new(
            DB::open_from_arc(Arc::new(RegolithStore::in_memory().unwrap()))
                .await
                .unwrap(),
        );
        db.add_collection(&RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let short_id = collection.resolved_root_id();
        create_user(&AutoCommitMutator::new(db.clone()), "alice").await;

        let txn = db.new_txn(false).await.unwrap();
        {
            let datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();
            let mut doc = Document::new(test_schema());
            doc.set("name", NormalValue::String("bob".to_owned()))
                .unwrap();
            let mh = multihash::Multihash::<64>::wrap(
                defra_core::SHA2_256_CODE,
                &<sha2::Sha256 as sha2::Digest>::digest(b"created-through-the-datastore"),
            )
            .unwrap();
            doc.set_id(document::DocID::new_v0(cid::Cid::new_v1(0x55, mh)));
            let doc_short_id = db::docid::map::next_doc_short_id(&systemstore)
                .await
                .unwrap();
            collection
                .create_with_datastore(&datastore, &doc, doc_short_id)
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        assert_eq!(live_count(&db, short_id).await, 2);
    })
    .unwrap();
}
