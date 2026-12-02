//! A write reuses only its own parent's chunks.

use std::sync::Arc;

use document::{Document, NormalValue};
use query::mutator::DocMutator;

use super::sync::{article, body_of, book, setup, update_body, CHUNKS};

#[test]
fn an_update_creates_a_chunk_another_parent_already_has() {
    workers::block_on(async {
        let (mutator, _db, _bus) = setup().await;
        let paragraphs = book();
        let shared = paragraphs[0].clone();
        let other = mutator
            .create("Article", article("other", &shared))
            .await
            .unwrap();
        let mine = mutator
            .create("Article", article("mine", &paragraphs[1]))
            .await
            .unwrap();

        let updated = update_body(
            &mutator,
            &mine.doc_id,
            &format!("{shared}\n\n{}", paragraphs[1]),
        )
        .await;

        assert_eq!(updated.derived.len(), 1);
        let chunk = updated.derived[0].document.as_ref().unwrap();
        assert_eq!(updated.derived[0].collection_name, CHUNKS);
        assert_eq!(
            chunk.get("_sourceID").and_then(NormalValue::as_str),
            Some(mine.doc_id.to_string().as_str())
        );
        assert_eq!(
            chunk.get("text").and_then(NormalValue::as_str),
            Some(format!("{shared}\n\n").as_str())
        );
        assert_ne!(other.doc_id, mine.doc_id);
    })
    .unwrap()
}

/// The chunk documents `db` stores, read after every commit.
async fn stored_chunks(db: &db::DB<storage::RegolithStore>) -> Vec<Document> {
    let read = db.new_txn(true).await.unwrap();
    let chunks = db.get_collection(CHUNKS).unwrap().unwrap();
    chunks
        .get_all_with_datastore(&read.datastore().unwrap(), &read.systemstore().unwrap())
        .await
        .unwrap()
}

#[test]
fn many_edits_leave_only_the_current_chunk_and_a_revert_makes_it_again() {
    workers::block_on(async {
        let (mutator, db, _bus) = setup().await;
        let first = "The first text of the article.";
        let created = mutator
            .create("Article", article("t", first))
            .await
            .unwrap();
        for edit in 0..20 {
            let text = format!("Edit {edit} of the article.");
            let edited = update_body(&mutator, &created.doc_id, &text).await;
            assert_eq!(edited.derived.len(), 2, "one delete and one create");
        }

        let back = update_body(&mutator, &created.doc_id, first).await;

        assert_eq!(back.derived.len(), 2);
        let made = back.derived.iter().find(|write| write.document.is_some());
        assert_ne!(made.unwrap().doc_id, created.derived[0].doc_id);
        let stored = stored_chunks(&db).await;
        assert_eq!(stored.len(), 1);
        assert_eq!(
            stored[0].get("text").and_then(NormalValue::as_str),
            Some(first)
        );
    })
    .unwrap()
}

#[test]
fn an_explicit_transaction_sees_its_own_chunk_writes_after_many_edits() {
    workers::block_on(async {
        let (mutator, db, _bus) = setup().await;
        let first = "The first text of the article.";
        let created = mutator
            .create("Article", article("t", first))
            .await
            .unwrap();
        let txn = db::DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let staged = "The first text staged in the transaction.";
        update_body(&txn, &created.doc_id, staged).await;
        for edit in 0..20 {
            let text = format!("Edit {edit} of the article.");
            update_body(&txn, &created.doc_id, &text).await;
        }
        update_body(&txn, &created.doc_id, staged).await;
        txn.take_txn().await.unwrap().commit().await.unwrap();
        assert_eq!(
            body_of(&mutator, &created.doc_id).await.as_deref(),
            Some(staged)
        );

        let stored = stored_chunks(&db).await;
        assert_eq!(stored.len(), 1);
        assert_eq!(
            stored[0].get("text").and_then(NormalValue::as_str),
            Some(staged)
        );
    })
    .unwrap()
}
