//! A malformed ID between hits is a miss, not the end of a batch.

use std::sync::Arc;

use db::{
    AutoCommitFetcher, AutoCommitMutator, DbDocFetcher, LensedAutoCommitFetcher, LensedDocFetcher,
    DB,
};
use document::{DocID, Document};
use query::{DocFetcher, DocMutator, FetchByIdsResult};
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("go.query.simple.doc-id.argument")]
fn mixed_ids_keep_both_hits_and_report_each_missing_spelling() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Users { name: String }",
        )
        .await
        .unwrap();
        let writer = AutoCommitMutator::new(db.clone());
        let schema = db.get_collection("Users").unwrap().unwrap().schema_arc();
        let mut valid = Vec::new();
        for name in ["Alice", "Bob"] {
            let mut doc = Document::new(schema.clone());
            doc.set("name", name).unwrap();
            valid.push(
                writer
                    .create("Users", doc)
                    .await
                    .unwrap()
                    .doc_id
                    .to_string(),
            );
        }
        let missing = [
            "not-a-valid-docid".to_string(),
            DocID::new_v0_from_seed("ghost-user").to_string(),
        ];
        let mixed = [
            valid[0].clone(),
            missing[0].clone(),
            valid[1].clone(),
            missing[1].clone(),
        ];
        let auto = AutoCommitFetcher::new(db.clone());
        let plain = DbDocFetcher::new(db.new_txn(true).await.unwrap());
        let lensed_auto = LensedAutoCommitFetcher::new(db.clone());
        let lensed = LensedDocFetcher::new(
            db.clone(),
            db.new_txn(true).await.unwrap(),
            db.lens_store().clone(),
        );
        let fields = ["name".to_string()].into_iter().collect();
        for (ids, misses) in [(&mixed[..], &missing[..]), (&valid[..], &[][..])] {
            let check = |path: &str, result: FetchByIdsResult| {
                assert_eq!(result.missing_ids(), misses, "{path}: {ids:?}");
                assert_eq!(result.docs().len(), 2, "{path}: {ids:?}");
                for (doc, (id, name)) in
                    result.docs().iter().zip(valid.iter().zip(["Alice", "Bob"]))
                {
                    assert_eq!(doc.id().unwrap().to_string(), *id, "{path}");
                    assert_eq!(doc.get("name").unwrap().as_str(), Some(name), "{path}");
                }
            };
            for (path, fetcher) in [
                ("autocommit", &auto as &dyn DocFetcher),
                ("transaction", &plain),
                ("lensed autocommit", &lensed_auto),
                ("lensed transaction", &lensed),
            ] {
                check(path, fetcher.get_by_ids("Users", ids).await.unwrap());
            }
            check(
                "projection",
                lensed
                    .get_by_ids_projected("Users", ids, &fields)
                    .await
                    .unwrap()
                    .expect("current-schema documents must not need a full-read fallback"),
            );
        }
        plain.take_txn().await.unwrap().discard().unwrap();
        lensed.take_txn().await.unwrap().discard().unwrap();
    })
    .unwrap();
}
