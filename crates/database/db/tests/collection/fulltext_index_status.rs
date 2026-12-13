//! BM25 must distinguish unavailable and missing indexes in the posting snapshot.

use std::sync::Arc;

use db::{
    AutoCommitMutator, Collection, DbCollectionProvider, DbDocFetcher, LensedAutoCommitFetcher,
    LensedDocFetcher, DB,
};
use defra_core::RequestContext;
use document::Document;
use query::error::QueryError;
use query::fetcher::CollectionProvider;
use query::{DocFetcher, DocMutator};
use schema::{FullTextIndexDescription, IndexKind, IndexedFieldDescription};
use storage::keys::systemstore::REINDEX_OWED_PREFIX;
use storage::RegolithStore;

async fn seeded(sdl: &str) -> Arc<DB<RegolithStore>> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let mut doc = Document::new(db.require_collection("Notes").unwrap().schema().clone());
    doc.set("body", "Ada writes compilers").unwrap();
    AutoCommitMutator::new(db.clone())
        .create("Notes", doc)
        .await
        .unwrap();
    db
}

async fn index(db: &Arc<DB<RegolithStore>>, field: &str) {
    db.create_index(
        "Notes",
        None,
        vec![IndexedFieldDescription {
            name: field.into(),
            descending: false,
        }],
        IndexKind::FullText(FullTextIndexDescription::new(field)),
    )
    .await
    .unwrap();
}

async fn set_owed(db: &DB<RegolithStore>, owed: bool) {
    let collection = db.require_collection("Notes").unwrap();
    let txn = db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let key = [REINDEX_OWED_PREFIX, collection.collection_id().as_bytes()].concat();
    if owed {
        systemstore
            .set(&key, br#"{"token":7,"migration_destination":null}"#)
            .await
            .unwrap();
    } else {
        systemstore.delete(&key).await.unwrap();
    }
    drop(systemstore);
    txn.commit().await.unwrap();
}

async fn assert_owed(fetcher: &dyn DocFetcher) {
    let error = fetcher
        .search_fulltext_scored("Notes", "body", "ada")
        .await
        .unwrap_err();
    assert!(
        matches!(&error, QueryError::FullTextIndexNotReady { field, collection } if field == "body" && collection == "Notes"),
        "{error}"
    );
    let error = fetcher
        .search_fulltext_scored("Notes", "title", "ada")
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "fulltext index for field 'title' not found on collection 'Notes'"
    );
}

async fn assert_hit(fetcher: &dyn DocFetcher) {
    let scores = fetcher
        .search_fulltext_scored("Notes", "body", "ada")
        .await
        .unwrap();
    assert_eq!(scores.len(), 1);
    assert!(scores.values().next().unwrap() > &0.0);
}

#[test]
fn a_fulltext_only_collection_uses_the_posting_snapshot() {
    workers::block_on(async {
        let db = seeded("type Notes { body: String @fulltext title: String }").await;
        assert!(db
            .require_collection("Notes")
            .unwrap()
            .get_indexes()
            .is_empty());
        let before = DbDocFetcher::new(db.new_txn(true).await.unwrap());
        set_owed(&db, true).await;
        let current = LensedAutoCommitFetcher::new(db.clone());
        assert_owed(&current).await;
        assert_hit(&before).await;

        // A transaction may already have cached a handle with no statuses.
        let txn = db.new_txn(true).await.unwrap();
        txn.get_collection("Notes").await.unwrap().unwrap();
        let during = DbDocFetcher::new(txn);
        set_owed(&db, false).await;
        assert_owed(&during).await;
        assert_hit(&current).await;
    })
    .unwrap()
}

#[test]
fn a_pinned_version_uses_its_own_dynamic_fulltext_declarations() {
    workers::block_on(async {
        let db = seeded("type Notes { body: String title: String }").await;
        index(&db, "body").await;
        let version = db
            .require_collection("Notes")
            .unwrap()
            .version_id()
            .to_owned();
        let current = LensedAutoCommitFetcher::new(db.clone());
        set_owed(&db, true).await;
        assert_owed(&current).await;
        set_owed(&db, false).await;
        assert_hit(&current).await;

        // Only the newer version has an index on title. Looking up the active
        // definition by name instead of the pin would refuse both fields.
        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Notes/Fields/-","value":{"Name":"level","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        index(&db, "title").await;
        let schema = DbCollectionProvider::new(db.clone())
            .get_collection_by_version_id(&version)
            .await
            .unwrap()
            .unwrap();
        assert!(!schema.is_active);
        assert!(schema.indexes.is_empty());
        let pin = Collection::new((*schema).clone(), db.crdts().clone());
        set_owed(&db, true).await;
        let txn = db.new_txn(true).await.unwrap();
        txn.pin_collection(pin.clone());
        let pinned = LensedDocFetcher::new(db.clone(), txn, db.lens_store().clone());
        assert_owed(&pinned).await;

        set_owed(&db, false).await;
        let txn = db.new_txn(true).await.unwrap();
        txn.pin_collection(pin);
        assert_hit(&DbDocFetcher::new(txn)).await;
    })
    .unwrap()
}
