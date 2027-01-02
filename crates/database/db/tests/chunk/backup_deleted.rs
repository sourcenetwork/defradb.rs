//! A backup of a deleted chunked article restores, past the chunks it no
//! longer holds (`defra.backup.car.import`).

use std::sync::Arc;

use db::backup::ExportOptions;
use db::{AutoCommitMutator, DbOptions, DB};
use defra_core::RequestContext;
use document::DocID;
use query::mutator::DocMutator;
use storage::RegolithStore;

use super::sync::{article, book, create_encrypted, text_of, update_body, CHUNKS};

const SDL: &str = r#"
    type Article {
        title: String
        body: String @chunk(maxChars: 64)
    }
"#;

/// A node in development mode, the one that exports and imports without node
/// access control, holding the collections `sdl` adds.
async fn node(sdl: &str) -> (Arc<DB>, AutoCommitMutator) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(
        DB::open_from_arc_with_options(store, DbOptions::new().with_development(true))
            .await
            .unwrap(),
    );
    database
        .add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let mutator = AutoCommitMutator::new(Arc::clone(&database));
    (database, mutator)
}

async fn export(database: &Arc<DB>, include_keys: bool) -> Vec<u8> {
    let options = ExportOptions {
        collections: Vec::new(),
        include_keys,
        ..Default::default()
    };
    let mut stream = db::backup::export_backup(database, options).await.unwrap();
    let mut file = Vec::new();
    while let Some(chunk) = stream.next().await.unwrap() {
        file.extend_from_slice(&chunk);
    }
    file
}

async fn import(target: &Arc<DB>, file: Vec<u8>) -> db::Result<()> {
    let mut upload = db::backup::import_backup(target).await?;
    upload.push(file).await?;
    upload.finish().await?;
    Ok(())
}

/// Writes and commits a delete block for the chunk `chunk_id`, as an older
/// node's delete of its parent did.
async fn write_chunk_delete(database: &Arc<DB>, chunk_id: &str) {
    let chunks = database.get_collection(CHUNKS).unwrap().unwrap();
    let txn = database.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let doc_ref = db::docid::map::get_doc_ref(&systemstore, chunk_id)
        .await
        .unwrap()
        .unwrap();
    let deleted = db::block::builder::write_delete_block(
        &txn.blockstore().unwrap(),
        &txn.headstore().unwrap(),
        chunk_id,
        doc_ref,
        chunks.version_id(),
        None,
    )
    .await
    .unwrap();
    db::docid::map::set_block_doc_id_mapping(&systemstore, &deleted.cid.to_string(), chunk_id)
        .await
        .unwrap();
    drop(systemstore);
    txn.force_commit().await.unwrap();
}

/// The DocIDs of the chunks a write made or deleted.
fn chunks_of(derived: &[query::mutator::DerivedWrite]) -> Vec<DocID> {
    derived
        .iter()
        .filter(|write| write.collection_name == CHUNKS)
        .map(|write| write.doc_id.clone())
        .collect()
}

/// An encrypted article that was edited and then deleted: its chunks' parent
/// is gone, so there is nothing of them left to restore.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.chunk_deleted")]
fn an_encrypted_article_edited_and_deleted_restores_past_its_chunks() {
    workers::block_on(async {
        let (source, mutator) = node(SDL).await;
        let mut paras = book();
        let created = create_encrypted(&mutator, &text_of(&paras)).await;
        let mut chunks = chunks_of(&created.derived);
        assert!(!chunks.is_empty());
        paras[6] = "Paragraph 6 tells a small story of its owm.".into();
        let updated = update_body(&mutator, &created.doc_id, &text_of(&paras)).await;
        chunks.extend(chunks_of(&updated.derived));
        mutator.delete("Article", &created.doc_id).await.unwrap();

        let file = export(&source, true).await;

        let (target, target_mutator) = node("type Other { x: Int }").await;
        import(&target, file).await.unwrap();
        assert!(!target_mutator
            .exists("Article", &created.doc_id)
            .await
            .unwrap());
        for chunk in &chunks {
            assert!(
                !target_mutator.exists(CHUNKS, chunk).await.unwrap(),
                "{chunk} came back"
            );
        }
    })
    .unwrap();
}

/// A backup an older node made of a deleted chunked article: it holds a
/// delete block for each of its chunks.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.chunk_deleted")]
fn a_backup_with_a_delete_block_for_each_chunk_restores() {
    workers::block_on(async {
        let (source, mutator) = node(SDL).await;
        let created = mutator
            .create("Article", article("t", &text_of(&book())))
            .await
            .unwrap();
        let chunks = chunks_of(&created.derived);
        assert!(!chunks.is_empty());
        mutator.delete("Article", &created.doc_id).await.unwrap();
        for chunk in &chunks {
            write_chunk_delete(&source, &chunk.to_string()).await;
        }

        let file = export(&source, false).await;

        let (target, target_mutator) = node("type Other { x: Int }").await;
        import(&target, file).await.unwrap();
        assert!(!target_mutator
            .exists("Article", &created.doc_id)
            .await
            .unwrap());
    })
    .unwrap();
}

/// The same kind of chunk delete block, of an article still alive and of a
/// chunk the file does not hold: nothing of that chunk is the backup's, so
/// the import still stops.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.chunk_deleted")]
fn a_chunk_delete_of_a_live_articles_missing_chunk_still_stops_the_import() {
    workers::block_on(async {
        let (source, mutator) = node(SDL).await;
        let mut paras = book();
        let created = mutator
            .create("Article", article("t", &text_of(&paras)))
            .await
            .unwrap();
        paras[6] = "Paragraph 6 was rewritten before the delete.".into();
        let updated = update_body(&mutator, &created.doc_id, &text_of(&paras)).await;
        let gone: Vec<DocID> = updated
            .derived
            .iter()
            .filter(|write| write.document.is_none())
            .map(|write| write.doc_id.clone())
            .collect();
        assert_eq!(gone.len(), 1, "the edit deleted the chunk it replaced");
        write_chunk_delete(&source, &gone[0].to_string()).await;

        let file = export(&source, false).await;

        let (target, _) = node("type Other { x: Int }").await;
        let error = import(&target, file).await.unwrap_err().to_string();
        assert!(error.contains("the chunk is not stored here"), "{error}");
    })
    .unwrap();
}
