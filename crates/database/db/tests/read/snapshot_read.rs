use crate::common::counting_store::CountingStore;
use db::{AutoCommitMutator, DbDocFetcher, DB};
use defra_core::RequestContext;
use document::Document;
use query::{DocFetcher, DocMutator};
use std::sync::Arc;
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.query.cid.snapshot_read")]
fn a_failed_snapshot_read_never_looks_like_a_membership_filter() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = Arc::new(DB::new(store.clone()).unwrap());
        let ctx = RequestContext::ambient();
        db.add_collection(&ctx, "type City @branchable { city:String rank:Int }")
            .await
            .unwrap();
        let schema = db.require_collection("City").unwrap().schema_arc();
        let writer = AutoCommitMutator::new(Arc::clone(&db));
        let a = writer
            .create(
                "City",
                Document::from_json_str(r#"{"city":"Oslo","rank":3}"#, schema.clone()).unwrap(),
            )
            .await
            .unwrap();
        let b = writer
            .create(
                "City",
                Document::from_json_str(r#"{"city":"Rome","rank":4}"#, schema.clone()).unwrap(),
            )
            .await
            .unwrap();
        let tip = b.broadcast_cid.unwrap().to_string();
        let parent = a.broadcast_cid.unwrap();
        let bid = b.doc_id.to_string();
        let values = |rows: Vec<Document>| {
            let mut got = rows
                .into_iter()
                .map(|row| {
                    (
                        row.id().unwrap().to_string(),
                        row.get("city").unwrap().as_str().unwrap().to_string(),
                        row.get("rank").unwrap().as_int().unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            got.sort_by_key(|row| row.2);
            got
        };
        let both = vec![
            (a.doc_id.to_string(), "Oslo".to_string(), 3),
            (bid.clone(), "Rome".to_string(), 4),
        ];
        let member = a.commit_cid.unwrap();
        for (block, nth) in [(parent, 1), (member, 1), (member, 2)] {
            let key = [b"b".as_slice(), &block.to_bytes()].concat();
            let faulty = DB::new(CountingStore::failing_get(store.clone(), key, nth)).unwrap();
            let fetcher = DbDocFetcher::new(faulty.new_txn(true).await.unwrap());
            let error = fetcher
                .get_documents_at_cid(&schema, &tip, None, None)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("block read interrupted"),
                "{block} read {nth}: {error}"
            );
            let reader = DbDocFetcher::new(faulty.new_txn(true).await.unwrap());
            assert_eq!(
                values(
                    reader
                        .get_documents_at_cid(&schema, &tip, None, None)
                        .await
                        .unwrap()
                ),
                both
            );
            assert_eq!(
                values(
                    reader
                        .get_documents_at_cid(&schema, &tip, Some(&bid), None)
                        .await
                        .unwrap()
                ),
                both[1..]
            );
        }
    })
    .unwrap();
}
