//! A write-back races the delete of a chunk it decided on.

use std::sync::Arc;

use document::{Document, NormalValue};
use query::DocMutator;
use storage::RegolithStore;

use super::apply::apply;
use super::kind::{ChunkEmbedding, Work};
use super::plan::{plan, Plan};
use crate::database::DB;
use crate::owed::{Kind, Page, PageSize, Planned};
use crate::AutoCommitMutator;

const SDL: &str = r#"type Article {
    body: String @chunk(maxChars: 64)
    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://127.0.0.1:9")
}"#;
const CHUNKS: &str = "Article__body_chunk";

async fn article(db: &Arc<DB<RegolithStore>>) -> document::DocID {
    let mut doc = Document::new(db.require_collection("Article").unwrap().schema_arc());
    doc.set("body", NormalValue::String("One paragraph.".into()))
        .unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .create("Article", doc)
        .await
        .unwrap()
        .doc_id
}

/// The page of the one chunk, with the vector a model would have given it.
async fn answered(db: &DB<RegolithStore>) -> Plan {
    let page = Page {
        size: PageSize::default(),
        skip: Default::default(),
        retried: Default::default(),
    };
    let Planned::Apply(mut plan) = plan(db, CHUNKS, &page).await.unwrap() else {
        panic!("a chunk is owed");
    };
    for waiting in plan.waiting.values_mut() {
        for wanted in &mut waiting.vectors {
            wanted.vector = Some(Arc::from([1.0, 0.0]));
        }
    }
    plan
}

async fn db() -> Arc<DB<RegolithStore>> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    db
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.deleted")]
fn a_delete_that_commits_first_aborts_the_write_back() {
    workers::block_on(async {
        let db = db().await;
        let id = article(&db).await;
        let plan = answered(&db).await;
        let mut txn = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
            .await
            .unwrap();
        let worked = apply(&mut txn, &plan).await.unwrap();
        assert_eq!((worked.moved.len(), worked.failed.len()), (1, 0));

        AutoCommitMutator::new(Arc::clone(&db))
            .delete("Article", &id)
            .await
            .unwrap();

        assert!(txn.commit().await.is_err());
        // Run again, it finds the chunk gone and only drops the note.
        let mut again = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
            .await
            .unwrap();
        let worked = apply(&mut again, &plan).await.unwrap();
        again.commit().await.unwrap();
        assert_eq!(worked.moved.len(), 1);
        let read = db.new_txn(true).await.unwrap();
        let chunks = db.require_collection(CHUNKS).unwrap();
        let (chunk, deleted) = chunks
            .get_with_datastore_include_deleted(
                &read.datastore().unwrap(),
                plan.waiting.keys().copied().next().unwrap(),
                &id,
                true,
            )
            .await
            .unwrap()
            .unwrap();
        read.force_discard().unwrap();
        assert!(deleted && chunk.get("body_v").is_none(), "{chunk:?}");
        let page = Page {
            size: PageSize::default(),
            skip: Default::default(),
            retried: Default::default(),
        };
        assert!(matches!(
            super::plan::plan(&db, CHUNKS, &page).await.unwrap(),
            Planned::Nothing
        ));
    })
    .unwrap();
}

/// The heads of the chunk `short_id`'s vector field, deleted or not.
async fn vector_heads(db: &DB<RegolithStore>, short_id: u64) -> usize {
    let read = db.new_txn(true).await.unwrap();
    let heads = crate::block::builder::DocHeadsSnapshot::load(&read.headstore().unwrap(), short_id)
        .await
        .unwrap();
    read.force_discard().unwrap();
    heads.field_heads("body_v").len()
}

async fn applied(db: &DB<RegolithStore>, plan: &Plan) -> crate::owed::Worked<super::Error> {
    let mut txn = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
        .await
        .unwrap();
    let worked = apply(&mut txn, plan).await.unwrap();
    txn.commit().await.unwrap();
    worked
}

/// The write-back reads each chunk again: one deleted after the plan, by an
/// edit of its article or with it, gets no vector and no update.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.deleted")]
fn a_chunk_deleted_after_the_plan_gets_no_vector() {
    workers::block_on(async {
        for edit in [true, false] {
            let db = db().await;
            let id = article(&db).await;
            let plan = answered(&db).await;
            let chunk = plan.waiting.keys().copied().next().unwrap();
            let mutator = AutoCommitMutator::new(Arc::clone(&db));
            match edit {
                true => {
                    let schema = db.require_collection("Article").unwrap().schema_arc();
                    let mut doc = Document::new(schema);
                    doc.set_id(id.clone());
                    doc.set("body", NormalValue::String("Another one.".into()))
                        .unwrap();
                    let changed = ["body".to_string()].into_iter().collect();
                    mutator.update("Article", doc, changed).await.unwrap();
                }
                false => {
                    mutator.delete("Article", &id).await.unwrap();
                }
            }

            let worked = applied(&db, &plan).await;

            assert_eq!((worked.moved.len(), worked.failed.len()), (1, 0));
            assert_eq!(vector_heads(&db, chunk).await, 0);
        }
    })
    .unwrap();
}

/// A chunk that got a vector after the plan, from another node that wrote the
/// same article, keeps it.
#[test]
fn a_chunk_that_holds_a_vector_is_left_alone() {
    workers::block_on(async {
        let db = db().await;
        article(&db).await;
        let plan = answered(&db).await;
        let chunk = plan.waiting.keys().copied().next().unwrap();
        assert_eq!(applied(&db, &plan).await.moved.len(), 1);
        let first = {
            let read = db.new_txn(true).await.unwrap();
            let heads =
                crate::block::builder::DocHeadsSnapshot::load(&read.headstore().unwrap(), chunk)
                    .await
                    .unwrap();
            read.force_discard().unwrap();
            heads.field_heads("body_v")
        };
        assert_eq!(first.len(), 1);

        assert_eq!(applied(&db, &plan).await.moved.len(), 1);

        let read = db.new_txn(true).await.unwrap();
        let heads =
            crate::block::builder::DocHeadsSnapshot::load(&read.headstore().unwrap(), chunk)
                .await
                .unwrap();
        read.force_discard().unwrap();
        assert_eq!(heads.field_heads("body_v"), first);
    })
    .unwrap();
}

/// A chunk written after the plan takes a later position, so it stays owed.
#[test]
fn a_chunk_written_after_the_plan_stays_owed() {
    workers::block_on(async {
        let db = db().await;
        article(&db).await;
        let plan = answered(&db).await;
        let mut doc = Document::new(db.require_collection("Article").unwrap().schema_arc());
        doc.set("body", NormalValue::String("Another one.".into()))
            .unwrap();
        AutoCommitMutator::new(Arc::clone(&db))
            .create("Article", doc)
            .await
            .unwrap();

        let mut txn = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
            .await
            .unwrap();
        apply(&mut txn, &plan).await.unwrap();
        txn.commit().await.unwrap();

        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 1);
    })
    .unwrap();
}

/// How many chunks the page after one `apply` writes, whether it commits or loses.
async fn writes_after(db: &DB<RegolithStore>, commits: bool) -> usize {
    let kind = ChunkEmbedding::default();
    let mut plan = answered(db).await;
    plan.writes = 64;
    let short_id = plan.short_id;
    let work = Work::Embed(Box::new(plan));
    let mut txn = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
        .await
        .unwrap();
    Kind::<RegolithStore>::apply(&kind, &mut txn, &work)
        .await
        .unwrap();
    match commits {
        true => txn.commit().await.unwrap(),
        false => drop(txn),
    }
    kind.pace(short_id).writes()
}

/// A node that never runs a transaction again has only the next page to shrink.
#[test]
fn a_page_that_lost_its_only_run_is_followed_by_a_shorter_one() {
    workers::block_on(async {
        let db = db().await;
        article(&db).await;
        assert_eq!(writes_after(&db, false).await, 32);
        assert_eq!(writes_after(&db, true).await, 128);
    })
    .unwrap();
}
