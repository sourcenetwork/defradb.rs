//! The capped document-count probe a prediction reads stops after a budget
//! of keys per counted row, so deleted documents cannot make it read without
//! bound.

use crate::common::schema::{test_schema, USERS_SDL};
use db::read::autocommit::AutoCommitFetcher;
use db::{AutoCommitMutator, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::runner::DocFetcher;
use std::sync::Arc;
use storage::RegolithStore;

#[test]
fn deleted_keys_past_the_budget_report_the_cap() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let mut docs = Vec::new();
        for n in 0..9 {
            let mut doc = Document::new(test_schema());
            doc.set("name", NormalValue::String(format!("user-{n}")))
                .unwrap();
            docs.push(mutator.create("Users", doc).await.unwrap().doc_id);
        }
        for doc_id in &docs[..8] {
            mutator.delete("Users", doc_id).await.unwrap();
        }
        let fetcher = AutoCommitFetcher::new(db);

        // A cap of 2 allows 8 keys: the probe meets only deleted ones and
        // reports the cap, though one document is live.
        assert_eq!(
            fetcher
                .estimate_document_scan("Users", false, 2)
                .await
                .unwrap(),
            Some(2)
        );
        // A cap of 4 allows 16 keys, past all 9: the count is exact.
        assert_eq!(
            fetcher
                .estimate_document_scan("Users", false, 4)
                .await
                .unwrap(),
            Some(1)
        );
    })
    .unwrap()
}
