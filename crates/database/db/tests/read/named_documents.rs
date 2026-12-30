//! `stream_by_doc_ids` resolves the ids and reads them on one snapshot.

use crate::common::schema::{test_schema, USERS_SDL};
use db::{AutoCommitFetcher, AutoCommitMutator, DB};
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use query::runner::DocFetcher;
use std::sync::Arc;
use storage::RegolithStore;

async fn populated_db() -> (Arc<DB>, Vec<DocID>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&RequestContext::ambient(), USERS_SDL)
        .await
        .unwrap();
    let mutator = AutoCommitMutator::new(db.clone());
    let mut doc_ids = Vec::new();
    for n in 0..5 {
        let mut doc = Document::new(test_schema());
        doc.set("name", NormalValue::String(format!("user-{n}")))
            .unwrap();
        doc_ids.push(mutator.create("Users", doc).await.unwrap().doc_id);
    }
    (db, doc_ids)
}

fn name_of(doc: &Document) -> String {
    doc.get("name")
        .and_then(|value| value.as_str())
        .unwrap()
        .to_string()
}

async fn drained(fetcher: &dyn DocFetcher, doc_ids: &[DocID]) -> Vec<String> {
    let ids: Vec<String> = doc_ids.iter().map(|id| id.to_string()).collect();
    let mut stream = fetcher
        .stream_by_doc_ids("Users", &ids)
        .await
        .unwrap()
        .expect("the autocommit fetcher serves documents by id");
    let mut names = Vec::new();
    while let Some((doc, is_deleted)) = stream.next().await.unwrap() {
        assert!(!is_deleted, "a deleted document must not be named");
        names.push(name_of(&doc));
    }
    names
}

/// Each existing document once, in the order a full scan gives them, with
/// unknown and deleted ids skipped.
#[test]
fn a_named_document_is_read_once_in_scan_order() {
    workers::block_on(async {
        let (db, doc_ids) = populated_db().await;
        let deleted = doc_ids[2].clone();
        AutoCommitMutator::new(db.clone())
            .delete("Users", &deleted)
            .await
            .unwrap();
        let fetcher = AutoCommitFetcher::new(db);

        let named = vec![
            doc_ids[4].clone(),
            doc_ids[0].clone(),
            doc_ids[4].clone(),
            deleted,
        ];
        let found = drained(&fetcher, &named).await;
        assert_eq!(found.len(), 2, "{found:?}");
        for expected in ["user-0", "user-4"] {
            assert!(found.iter().any(|name| name == expected), "{found:?}");
        }

        let scanned: Vec<String> = fetcher
            .get_all("Users")
            .await
            .unwrap()
            .iter()
            .map(name_of)
            .filter(|name| found.contains(name))
            .collect();
        assert_eq!(found, scanned);

        let unknown = vec![DocID::new_v0_from_seed("absent")];
        assert!(drained(&fetcher, &unknown).await.is_empty());
    })
    .unwrap()
}

#[test]
fn an_empty_list_names_no_documents() {
    workers::block_on(async {
        let (db, _) = populated_db().await;
        let fetcher = AutoCommitFetcher::new(db);
        assert!(drained(&fetcher, &[]).await.is_empty());
    })
    .unwrap()
}
