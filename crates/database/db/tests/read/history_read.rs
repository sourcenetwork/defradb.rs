use crate::common::counting_store::CountingStore;
use db::{AutoCommitMutator, DbDocFetcher, DB};
use defra_core::{Block, RequestContext};
use document::Document;
use query::fetcher::{AnchoredDocument, HistoricalAnchor};
use query::{DocFetcher, DocMutator};
use std::sync::Arc;
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.query.cid.ancestor_read")]
fn a_failed_ancestor_read_is_not_a_pruned_or_missing_block() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = Arc::new(DB::new(store.clone()).unwrap());
        let ctx = RequestContext::ambient();
        db.add_collection(&ctx, "type City @retention(maxDepth: 1) { city:String rank:Int }").await.unwrap();
        let schema = db.require_collection("City").unwrap().schema_arc();
        let writer = AutoCommitMutator::new(Arc::clone(&db));
        let a = writer.create("City", Document::from_json_str(r#"{"city":"Oslo","rank":3}"#, schema.clone()).unwrap()).await.unwrap();
        let cid = a.commit_cid.unwrap().to_string();
        let city = Block::from_dag_cbor(a.commit_block.as_ref().unwrap()).unwrap().links.unwrap().into_iter().find(|link| link.name=="city").unwrap().link;
        let parent = writer.create("City", Document::from_json_str(r#"{"city":"Rome","rank":4}"#, schema.clone()).unwrap()).await.unwrap();
        let parent_cid = parent.commit_cid.unwrap().to_string();
        let parent_id = parent.doc_id.to_string();
        let anchor = HistoricalAnchor {cid: &parent_cid, doc_id: &parent_id};
        let id = a.doc_id.to_string();
        for related in [false,true] {
            let key = [b"b".as_slice(), &city.to_bytes()].concat();
            let faulty = DB::new(CountingStore::failing_get(store.clone(), key, 1)).unwrap();
            for fail in [true, false] {
                let fetcher = DbDocFetcher::new(faulty.new_txn(true).await.unwrap());
                let result = if related {
                    fetcher.get_document_at_anchor(&schema, &id, anchor, None).await.map(|row| match row {
                        AnchoredDocument::At(doc) => *doc,
                        other => panic!("expected the recorded city, got {other:?}"),
                    })
                } else {
                    fetcher.get_document_at_cid(&cid,None,&schema,None).await
                };
                if fail {
                    let error=result.unwrap_err();
                    assert!(error.to_string().contains("block read interrupted"), "{error}");
                } else {
                    let row=result.unwrap();
                    assert_eq!(row.id(),Some(&a.doc_id));
                    assert_eq!(row.get("city").unwrap().as_str(),Some("Oslo"));
                    assert_eq!(row.get("rank").unwrap().as_int(),Some(3));
                }
            }
        }
        let mut doc = a.document;
        doc.set("rank", document::NormalValue::Int(5)).unwrap();
        let latest = writer.update("City", doc, ["rank".to_string()].into_iter().collect()).await.unwrap().commit_cid.unwrap();
        assert_eq!(db.prune_history_as(&ctx,"City").await.unwrap(),1);
        let error = db::VersionedFetcher::new(Arc::new(db.new_txn(true).await.unwrap()))
            .get_document_at_cid(&latest.to_string(), Some(&id), schema).await.unwrap_err();
        assert!(matches!(error, db::Error::HistoryPruned {doc_id, cid: missing} if doc_id == id && missing == cid));
    }).unwrap();
}
