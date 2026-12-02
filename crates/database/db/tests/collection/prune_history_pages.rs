//! A history prune lists the collection's documents a page at a time and
//! still prunes every one, live and deleted, across the page boundaries.

use crate::common::schema::parsed;
use std::sync::Arc;

use db::{AutoCommitMutator, DB};
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use query::DocMutator;
use storage::RegolithStore;

const SDL: &str = "type U @retention(maxDepth: 1) { n: Int g: Int }";

/// More documents than one listing page holds, so the prune crosses pages.
const DOCS: i64 = 150;

async fn set_n(mutator: &AutoCommitMutator<RegolithStore>, doc_id: &DocID, n: i64) {
    let mut doc = Document::new(parsed(SDL));
    doc.set_id(doc_id.clone());
    doc.set("n", NormalValue::Int(n)).unwrap();
    let fields = ["n".to_string()].into_iter().collect();
    mutator.update("U", doc, fields).await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.retention.prune")]
fn a_prune_reaches_every_document_across_listing_pages() {
    workers::block_on(async {
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let mut deleted = 0;
        for g in 0..DOCS {
            let mut doc = Document::new(parsed(SDL));
            doc.set("n", NormalValue::Int(0)).unwrap();
            doc.set("g", NormalValue::Int(g)).unwrap();
            let doc_id = mutator.create("U", doc).await.unwrap().doc_id;
            set_n(&mutator, &doc_id, 1).await;
            set_n(&mutator, &doc_id, 2).await;
            if g % 10 == 0 {
                mutator.delete("U", &doc_id).await.unwrap();
                deleted += 1;
            }
        }

        // A live document has composites at heights 1 to 3 and keeps the top
        // one; a deleted one has a fourth, its deletion, and keeps that.
        let live = DOCS as usize - deleted;
        let pruned = db
            .prune_history_as(&RequestContext::ambient(), "U")
            .await
            .unwrap();
        assert_eq!(pruned, live * 2 + deleted * 3);
        assert_eq!(
            db.prune_history_as(&RequestContext::ambient(), "U")
                .await
                .unwrap(),
            0,
            "a second prune finds nothing left below the window"
        );
    })
    .unwrap()
}
