//! An update that writes a field's current value adds no block for it, and an
//! update that changes nothing writes nothing at all (#1986).

use crate::common::schema::parsed;
use db::AutoCommitMutator;
use db::DbDocMutator;
use db::DB;
use document::Document;
use document::NormalValue;
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use std::sync::Arc;
use storage::corekv::IterOptions;
use storage::RegolithStore;

const STATUS_SDL: &str = "type Status { state: String detail: String }";
const TAGGED_SDL: &str = "type Tagged { name: String tags: [String!] @crdt(type: set) }";

fn status_collection() -> CollectionVersion {
    parsed(STATUS_SDL)
}

fn tagged_collection() -> CollectionVersion {
    parsed(TAGGED_SDL)
}

fn fields(names: &[&str]) -> RapidHashSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

async fn block_count(db: &DB<RegolithStore>) -> usize {
    let txn = db.new_txn(true).await.unwrap();
    let blockstore = txn.blockstore().unwrap();
    let mut iter = blockstore.iterator(IterOptions::new()).await.unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    iter.close().await.unwrap();
    count
}

async fn setup() -> (Arc<DB<RegolithStore>>, document::DocID) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), STATUS_SDL)
        .await
        .unwrap();
    let created = AutoCommitMutator::new(Arc::clone(&db))
        .create(
            "Status",
            Document::from_json_str(
                r#"{"state": "idle", "detail": "boot"}"#,
                status_collection(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    (db, created.doc_id)
}

#[test]
fn autocommit_update_with_current_values_writes_nothing() {
    workers::block_on(async {
        let (db, doc_id) = setup().await;
        let auto = AutoCommitMutator::new(Arc::clone(&db));
        let before = block_count(&db).await;

        let doc = auto
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let result = auto
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();

        assert_eq!(result.fields_modified, 0);
        assert!(result.commit_cid.is_none());
        assert_eq!(block_count(&db).await, before);
    })
    .unwrap()
}

#[test]
fn autocommit_update_writes_only_the_changed_field() {
    workers::block_on(async {
        let (db, doc_id) = setup().await;
        let auto = AutoCommitMutator::new(Arc::clone(&db));
        let before = block_count(&db).await;

        let mut doc = auto
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("state", NormalValue::String("busy".to_string()))
            .unwrap();
        let result = auto
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();

        assert!(result.commit_cid.is_some());
        // One field block for `state` and one composite.
        assert_eq!(block_count(&db).await, before + 2);
        assert_eq!(
            result.document.get("detail"),
            Some(&NormalValue::String("boot".to_string()))
        );
    })
    .unwrap()
}

#[test]
fn autocommit_set_replacement_with_current_value_writes_a_block() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), TAGGED_SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(Arc::clone(&db));
        let created = auto
            .create(
                "Tagged",
                Document::from_json_str(
                    r#"{"name": "one", "tags": ["a", "b"]}"#,
                    tagged_collection(),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let before = block_count(&db).await;
        let expected = auto
            .get_for_update("Tagged", &created.doc_id)
            .await
            .unwrap()
            .unwrap();
        let result = auto
            .update_if_unchanged("Tagged", expected.clone(), expected, fields(&["tags"]))
            .await
            .unwrap();

        assert!(result.commit_cid.is_some());
        assert_eq!(block_count(&db).await, before + 2);
        assert_eq!(
            result.document.get("tags"),
            Some(&NormalValue::StringArray(vec!["a".into(), "b".into()]))
        );
    })
    .unwrap();
}

#[test]
fn transaction_update_with_current_values_writes_nothing() {
    workers::block_on(async {
        let (db, doc_id) = setup().await;
        let before = block_count(&db).await;

        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let doc = mutator
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let result = mutator
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(result.fields_modified, 0);
        assert_eq!(block_count(&db).await, before);
    })
    .unwrap()
}

#[test]
fn transaction_update_writes_only_the_changed_field() {
    workers::block_on(async {
        let (db, doc_id) = setup().await;
        let before = block_count(&db).await;

        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let mut doc = mutator
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("state", NormalValue::String("busy".to_string()))
            .unwrap();
        let result = mutator
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(result.fields_modified, 1);
        assert_eq!(block_count(&db).await, before + 2);
    })
    .unwrap()
}

#[test]
fn batch_update_with_current_values_writes_nothing() {
    workers::block_on(async {
        use db::write::autocommit::batch::BatchMutator;
        use query::mutator::MutationBatchController;

        let (db, doc_id) = setup().await;
        let before = block_count(&db).await;
        let mutator =
            BatchMutator::new(Arc::clone(&db), Arc::new(db.new_txn(false).await.unwrap())).await;
        let mut doc = mutator
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set_write_preparation(Arc::new(document::WritePreparation::new(1, 1)));
        let result = mutator
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();
        mutator.commit().await.unwrap();

        assert_eq!(result.fields_modified, 0);
        assert!(result.commit_cid.is_none());
        assert!(result.document.write_preparation().is_none());
        assert_eq!(block_count(&db).await, before);
    })
    .unwrap()
}

#[test]
fn batch_update_writes_only_the_changed_field() {
    workers::block_on(async {
        use db::write::autocommit::batch::BatchMutator;
        use query::mutator::MutationBatchController;

        let (db, doc_id) = setup().await;
        let before = block_count(&db).await;
        let mutator =
            BatchMutator::new(Arc::clone(&db), Arc::new(db.new_txn(false).await.unwrap())).await;
        let mut doc = mutator
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("state", NormalValue::String("busy".into()))
            .unwrap();
        let result = mutator
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();
        mutator.commit().await.unwrap();

        assert_eq!(result.fields_modified, 1);
        assert_eq!(block_count(&db).await, before + 2);
        assert_eq!(
            result.document.get("detail"),
            Some(&NormalValue::String("boot".into()))
        );
    })
    .unwrap()
}
