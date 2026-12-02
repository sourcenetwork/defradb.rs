//! An update that sends a chunked text back unchanged next to a changed field.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::Block;
use defra_core::merge::{BlockMetadata, MergeHandler};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use storage::RegolithStore;

use super::embedding::{run, setup, Provider};
use super::sync::{modified, CHUNKS};

const BODY: &str = "First paragraph of the story.\n\nSecond paragraph, a little longer.";

/// A peer that merged an article with an embedded chunked body, and the
/// article's DocID. A merge never makes an embedded chunk, so it has none.
async fn peer_without_chunks() -> (Arc<db::DB<RegolithStore>>, String) {
    let provider = Provider::start();
    let sdl = provider.sdl("title: String");
    let (author, runner) = setup(&sdl).await;
    let body = BODY.replace('\n', "\\n");
    let add = format!(
        r#"mutation {{ add_Article(input: {{title: "t", body: "{body}"}}) {{ _docID }} }}"#
    );
    let created = run(&runner, &add).await;
    let doc_id = created["add_Article"][0]["_docID"].as_str().unwrap();
    let commits = format!(
        r#"query {{ _commits(docID: "{doc_id}", filter: {{fieldName: {{_eq: "_C"}}}}) {{ cid }} }}"#
    );
    let commits = run(&runner, &commits).await;
    let cid: cid::Cid = commits["_commits"][0]["cid"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let (peer, _peer_runner) = setup(&sdl).await;
    let from = DefraBlockstore::new(author.store().clone(), false);
    let to = Arc::new(DefraBlockstore::new(peer.store().clone(), false));
    let bytes = from.get(&cid).await.unwrap().unwrap();
    for link in Block::from_dag_cbor(&bytes).unwrap().links.iter().flatten() {
        let data = from.get(&link.link).await.unwrap().unwrap();
        to.put(&link.link, &data).await.unwrap();
    }
    to.put(&cid, &bytes).await.unwrap();
    let articles = peer.get_collection("Article").unwrap().unwrap();
    let metadata = BlockMetadata::normal(
        doc_id,
        articles.collection_id(),
        "did:key:z6MkAuthor",
        Some("peer"),
        false,
    );
    let outcome = DbMergeHandler::new(peer.clone(), to)
        .handle_block(&cid, &bytes, metadata)
        .await
        .unwrap();
    assert!(outcome.is_merged(), "{outcome:?}");

    let read = peer.new_txn(true).await.unwrap();
    let chunks = peer.get_collection(CHUNKS).unwrap().unwrap();
    let stored = chunks
        .get_all_with_datastore(&read.datastore().unwrap(), &read.systemstore().unwrap())
        .await
        .unwrap();
    assert!(stored.is_empty());
    (peer, doc_id.to_string())
}

/// An update of the title that sends the same body back.
fn new_title_same_body(peer: &db::DB<RegolithStore>, doc_id: &str) -> Document {
    let articles = peer.get_collection("Article").unwrap().unwrap();
    let mut doc = Document::new(articles.schema_arc());
    doc.set_id(DocID::from_string(doc_id).unwrap());
    doc.set("title", NormalValue::String("new title".into()))
        .unwrap();
    doc.set("body", NormalValue::String(BODY.into())).unwrap();
    doc
}

#[test]
fn a_peer_without_the_texts_chunks_takes_an_update_that_resends_it() {
    workers::block_on(async {
        let (peer, doc_id) = peer_without_chunks().await;

        let updated = db::AutoCommitMutator::new(Arc::clone(&peer))
            .update(
                "Article",
                new_title_same_body(&peer, &doc_id),
                modified(&["title", "body"]),
            )
            .await
            .unwrap();

        assert_eq!(updated.fields_modified, 1);
        assert!(updated.derived.is_empty());
    })
    .unwrap()
}

#[test]
fn a_peer_without_the_texts_chunks_takes_the_update_in_a_transaction() {
    workers::block_on(async {
        let (peer, doc_id) = peer_without_chunks().await;
        let txn = db::DbDocMutator::new(Arc::clone(&peer), peer.new_txn(false).await.unwrap());

        let updated = txn
            .update(
                "Article",
                new_title_same_body(&peer, &doc_id),
                modified(&["title", "body"]),
            )
            .await
            .unwrap();
        txn.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(updated.fields_modified, 1);
        assert!(updated.derived.is_empty());
    })
    .unwrap()
}
