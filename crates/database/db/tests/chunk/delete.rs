use std::sync::Arc;

use db::DB;

const SDL: &str = "type Article { title: String body: String @chunk(maxChars: 64) }";
const CHUNKS: &str = "Article__body_chunk";

async fn fresh() -> Arc<DB> {
    let (db, _bus) = crate::common::fixture::make_test_db_with_bus().await;
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    db
}

async fn version_id(db: &Arc<DB>, name: &str) -> String {
    db.get_all_collection_versions()
        .await
        .unwrap()
        .into_iter()
        .find(|v| v.name == name && v.is_active)
        .expect("active version")
        .version_id
}

#[test]
fn a_chunk_version_is_refused_while_its_parent_lives() {
    workers::block_on(async {
        let db = fresh().await;
        let chunks = version_id(&db, CHUNKS).await;

        let err = db
            .delete_collection_versions_batch(vec![chunks.clone()])
            .await
            .unwrap_err();
        assert!(matches!(err, db::Error::ChunkCollection { .. }), "{err}");

        let err = db
            .delete_collection_version(&chunks, &[])
            .await
            .unwrap_err();
        assert!(matches!(err, db::Error::ChunkCollection { .. }), "{err}");
        assert!(db.get_collection(CHUNKS).unwrap().is_some());
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn a_stored_chunk_blocks_removal_of_its_empty_parent() {
    workers::block_on(async {
        let db = fresh().await;
        let chunks = db.get_collection(CHUNKS).unwrap().unwrap();
        // A peer can deliver a chunk before the parent document.
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore()
            .unwrap()
            .set(&chunks.doc_key(7), b"{}")
            .await
            .unwrap();
        txn.commit().await.unwrap();

        for error in [
            db.delete_collection("Article").await.unwrap_err(),
            db.delete_collections(vec!["Article".into()], false)
                .await
                .unwrap_err(),
        ] {
            assert!(
                error
                    .to_string()
                    .contains("cannot delete a collection that has documents"),
                "{error}"
            );
        }
        let reader = db.new_txn(true).await.unwrap();
        assert!(reader.get_collection("Article").await.unwrap().is_some());
        assert!(reader.get_collection(CHUNKS).await.unwrap().is_some());
    })
    .unwrap()
}

#[test]
fn deleting_the_parent_version_removes_its_chunk_collection() {
    workers::block_on(async {
        let db = fresh().await;
        let article = version_id(&db, "Article").await;

        db.delete_collection_versions_batch(vec![article])
            .await
            .unwrap();
        assert!(db.get_collection("Article").unwrap().is_none());
        assert!(db.get_collection(CHUNKS).unwrap().is_none());

        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        assert!(db.get_collection(CHUNKS).unwrap().is_some());
    })
    .unwrap()
}

#[test]
fn deleting_a_single_parent_version_removes_its_chunk_collection() {
    workers::block_on(async {
        let db = fresh().await;
        let article = version_id(&db, "Article").await;

        db.delete_collection_version(&article, &[]).await.unwrap();
        assert!(db.get_collection(CHUNKS).unwrap().is_none());
    })
    .unwrap()
}
