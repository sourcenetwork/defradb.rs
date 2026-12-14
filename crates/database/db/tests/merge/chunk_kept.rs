//! A local write that keeps a chunk another node wrote owes it a vector when
//! it has none, and a merge owes nothing (`defra.chunk.embed.deferred.kept`).

use std::sync::Arc;

use db::chunk::hash::text_hash;
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;

use super::chunk_forged::{
    chunks_of, development_node_with, merge, node_with, sourced_chunk, stored, write_sourced_chunk,
    write_update, Node, EMBEDDED_SDL,
};

const TEXT: &str = "One paragraph of the story.";
const CHUNKS: &str = "Article__body_chunk";

fn article(node: &Node, body: Option<&str>) -> Document {
    let mut doc = Document::new(
        node.db
            .get_collection("Article")
            .unwrap()
            .unwrap()
            .schema_arc(),
    );
    doc.set("title", NormalValue::String("t".into())).unwrap();
    if let Some(body) = body {
        doc.set("body", NormalValue::String(body.into())).unwrap();
    }
    doc
}

async fn create(node: &Node, body: Option<&str>) -> (DocID, String) {
    let created = db::AutoCommitMutator::new(Arc::clone(&node.db))
        .create("Article", article(node, body))
        .await
        .unwrap();
    let commit = created.commit_cid.expect("a create commits").to_string();
    (created.doc_id, commit)
}

async fn set_body(node: &Node, id: &DocID, body: &str) {
    let mut doc = article(node, Some(body));
    doc.set_id(id.clone());
    let changed = ["body".to_string()].into_iter().collect();
    db::AutoCommitMutator::new(Arc::clone(&node.db))
        .update("Article", doc, changed)
        .await
        .unwrap();
}

/// How many notes the chunk collection's log holds.
async fn notes(node: &Node) -> usize {
    let log = storage::keys::chunk_embed_log(chunks_of(node).resolved_root_id());
    let options = storage::corekv::IterOptions::default().with_prefix(log.entry_prefix().to_vec());
    let txn = node.db.new_txn(true).await.unwrap();
    let mut entries = txn.datastore().unwrap().iterator(options).await.unwrap();
    let notes = entries.collect_all().await.unwrap().len();
    entries.close().await.unwrap();
    drop(entries);
    txn.force_discard().unwrap();
    notes
}

async fn owed(node: &Node) -> u64 {
    node.db.embedding_status(CHUNKS).await.unwrap().pending
}

/// A chunk of `parent` made on another node and merged here, with no vector.
/// `source` names the commit it was cut from, as a node's own write does.
async fn arrives(author: &Node, node: &Node, parent: &DocID, source: &str) -> (DocID, u64) {
    let collection = chunks_of(author);
    let mut doc = sourced_chunk(&collection, parent, TEXT, &text_hash(TEXT), source);
    let (id, short_id, first) = write_sourced_chunk(author, &collection, &mut doc).await;
    let outcome = merge(author, node, &collection, &first, &id.to_string())
        .await
        .unwrap();
    assert!(outcome.is_merged(), "{outcome:?}");
    (id, short_id)
}

async fn vector_arrives(author: &Node, node: &Node, id: &DocID, short_id: u64) {
    let collection = chunks_of(author);
    let mut doc = Document::new(collection.schema_arc());
    doc.set_id(id.clone());
    doc.set("body_v", NormalValue::Float64Array(vec![1.0, 0.0]))
        .unwrap();
    let update = write_update(author, &collection, short_id, &doc, &["body_v"]).await;
    let outcome = merge(author, node, &collection, &update, &id.to_string())
        .await
        .unwrap();
    assert!(outcome.is_merged(), "{outcome:?}");
}

async fn nodes() -> (Node, Node) {
    (
        node_with(EMBEDDED_SDL, None).await,
        node_with(EMBEDDED_SDL, None).await,
    )
}

/// The commit of a text no node here merged, as a chunk that waits names it.
const ELSEWHERE: &str = "bafyreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn an_update_owes_the_lone_chunk_it_reuses() {
    workers::block_on(async {
        for arrived in [true, false] {
            let (author, node) = nodes().await;
            let (parent, commit) = create(&node, None).await;
            let source = if arrived {
                commit
            } else {
                ELSEWHERE.to_string()
            };
            arrives(&author, &node, &parent, &source).await;
            assert_eq!(owed(&node).await, 0, "a merge owes nothing");

            set_body(&node, &parent, TEXT).await;

            assert_eq!(owed(&node).await, 1, "arrived: {arrived}");
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn an_update_owes_every_copy_it_keeps() {
    workers::block_on(async {
        // One that could go, one whose commit is on its way: both stay.
        let (author, node) = nodes().await;
        let (parent, commit) = create(&node, None).await;
        arrives(&author, &node, &parent, &commit).await;
        arrives(&author, &node, &parent, ELSEWHERE).await;

        set_body(&node, &parent, TEXT).await;

        assert_eq!(owed(&node).await, 2);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn an_update_owes_a_kept_chunk_that_holds_its_vector_nothing() {
    workers::block_on(async {
        let (author, node) = nodes().await;
        let (parent, commit) = create(&node, None).await;
        let (id, short_id) = arrives(&author, &node, &parent, &commit).await;
        vector_arrives(&author, &node, &id, short_id).await;

        set_body(&node, &parent, TEXT).await;

        assert_eq!((owed(&node).await, notes(&node).await), (0, 0));
        let chunk = stored(&node, &chunks_of(&node), &id).await.unwrap();
        assert!(chunk.get("body_v").is_some());
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn a_create_owes_the_chunks_that_arrived_before_it() {
    workers::block_on(async {
        let (author, node) = nodes().await;
        let created = db::AutoCommitMutator::new(Arc::clone(&author.db))
            .create("Article", article(&author, Some(TEXT)))
            .await
            .unwrap();
        for chunk in &created.derived {
            merge(
                &author,
                &node,
                &chunks_of(&author),
                &chunk.commit_cid,
                &chunk.doc_id.to_string(),
            )
            .await
            .unwrap();
        }
        assert_eq!(owed(&node).await, 0);

        assert_eq!(create(&node, Some(TEXT)).await.0, created.doc_id);

        assert_eq!(owed(&node).await, 1);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn a_backup_import_owes_the_chunks_that_arrived_before_it() {
    workers::block_on(async {
        let author = node_with(EMBEDDED_SDL, None).await;
        let node = development_node_with(EMBEDDED_SDL).await;
        let created = db::AutoCommitMutator::new(Arc::clone(&author.db))
            .create("Article", article(&author, Some(TEXT)))
            .await
            .unwrap();
        for chunk in &created.derived {
            merge(
                &author,
                &node,
                &chunks_of(&author),
                &chunk.commit_cid,
                &chunk.doc_id.to_string(),
            )
            .await
            .unwrap();
        }
        let runner: Arc<dyn query::QueryExecutor> = Arc::new(runner(&node));

        db::backup::import_database(
            &node.db,
            &runner,
            &serde_json::json!({ "Article": [{ "title": "t", "body": TEXT }] }).to_string(),
        )
        .await
        .unwrap();

        assert!(
            stored(
                &node,
                &node.db.get_collection("Article").unwrap().unwrap(),
                &created.doc_id
            )
            .await
            .is_some(),
            "the import made the same article"
        );
        assert_eq!(owed(&node).await, 1);
    })
    .unwrap()
}

fn runner(
    node: &Node,
) -> query::QueryRunner<
    db::LensedAutoCommitFetcher<storage::RegolithStore>,
    db::DbTransactionRegistry<storage::RegolithStore>,
> {
    query::QueryRunner::with_arc_registry_and_provider(
        db::LensedAutoCommitFetcher::new(Arc::clone(&node.db)),
        db::DbCollectionProvider::new_arc(Arc::clone(&node.db)),
        Arc::new(db::DbTransactionRegistry::new(Arc::clone(&node.db))),
    )
    .with_mutator(Arc::new(db::AutoCommitMutator::new(Arc::clone(&node.db))))
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn an_update_in_a_transaction_owes_the_chunk_it_reuses() {
    workers::block_on(async {
        use query::QueryExecutor;
        let (author, node) = nodes().await;
        let (parent, commit) = create(&node, None).await;
        arrives(&author, &node, &parent, &commit).await;
        let runner = runner(&node);
        let txn = runner.begin_txn(false).await.unwrap();

        let response = runner
            .execute_in_txn(
                query::QueryRequest::new(format!(
                    r#"mutation {{ update_Article(docID: "{parent}", input: {{body: "{TEXT}"}}) {{ _docID }} }}"#
                )),
                &txn,
            )
            .await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(owed(&node).await, 0);
        runner.commit_txn(&txn).await.unwrap();

        assert_eq!(owed(&node).await, 1);
    })
    .unwrap()
}
