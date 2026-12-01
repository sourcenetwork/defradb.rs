//! What becomes of the notes of chunks that go before they get their vectors
//! (`defra.chunk.embed.deferred.truncated`).

use defra_core::RequestContext;
use storage::keys::chunk_embed_log;
use storage::RegolithStore;

use super::embedding::{run, setup, Provider};

const CHUNKS: &str = "Article__body_chunk";
const ADD: &str = r#"mutation { add_Article(input: {body: "One paragraph of it.\n\nAnother paragraph, with more words in it than the first."}) { _docID } }"#;

/// How many entries the log of the chunk collection `short_id` holds.
async fn notes(db: &db::DB<RegolithStore>, short_id: u32) -> usize {
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let log = chunk_embed_log(short_id);
    let mut iter = datastore
        .iterator(storage::corekv::IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
        .await
        .unwrap();
    let mut notes = 0;
    while iter.next().await.unwrap().is_some() {
        notes += 1;
    }
    iter.close().await.unwrap();
    drop(iter);
    drop(datastore);
    txn.force_discard().unwrap();
    notes
}

fn short_id(db: &db::DB<RegolithStore>) -> u32 {
    db.get_collection(CHUNKS)
        .unwrap()
        .unwrap()
        .resolved_root_id()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn a_truncated_parents_notes_drain_without_the_model() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        run(&runner, ADD).await;
        let id = short_id(&db);
        assert_eq!(notes(&db, id).await, 2);

        db.truncate_collection_as(&RequestContext::ambient(), "Article", None)
            .await
            .unwrap();

        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 0);
        db.drain_chunk_embeddings().await.unwrap();
        assert_eq!(notes(&db, id).await, 0);
        assert_eq!(provider.requests(), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn a_deleted_collections_notes_drain_without_the_model() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        run(&runner, ADD).await;
        let id = short_id(&db);
        db.truncate_collection_as(&RequestContext::ambient(), "Article", None)
            .await
            .unwrap();

        db.delete_collection("Article").await.unwrap();

        assert_eq!(notes(&db, id).await, 0);
        assert_eq!(provider.requests(), 0);
    })
    .unwrap()
}
