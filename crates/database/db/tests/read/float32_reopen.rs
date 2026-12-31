use std::path::Path;
use std::sync::Arc;

use db::{AutoCommitMutator, DbCollectionProvider, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::{DocMutator, QueryExecutor, QueryRequest, QueryRunner};
use serde_json::json;
use storage::RegolithStore;

async fn open(path: &Path) -> Arc<DB> {
    Arc::new(DB::open(RegolithStore::open(path).unwrap()).await.unwrap())
}

#[test]
#[mantra_macros::req_test("defra.document.float32_reopen")]
fn float32_fields_keep_their_types_and_null_positions_after_reopen() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let id = {
            let db = open(dir.path()).await;
            let schema = db
                .add_collection(
                    &RequestContext::ambient(),
                    "type Reading { score: Float32 scores: [Float32!] maybe: [Float32] control: Float64 }",
                )
                .await
                .unwrap()
                .remove(0);
            let mut doc = Document::new(schema);
            doc.set("score", NormalValue::Float32(1.2)).unwrap();
            doc.set("scores", NormalValue::Float32Array(vec![1.2, 2.5]))
                .unwrap();
            doc.set(
                "maybe",
                NormalValue::NillableFloat32ElementArray(vec![None, Some(0.1), None]),
            )
            .unwrap();
            doc.set("control", NormalValue::Float64(16_777_217.25)).unwrap();
            let id = AutoCommitMutator::new(db.clone())
                .create("Reading", doc)
                .await
                .unwrap()
                .doc_id;
            db.close().await.unwrap();
            id
        };

        let db = open(dir.path()).await;
        let doc = {
            let collection = db.get_collection("Reading").unwrap().unwrap();
            let txn = db.new_txn(true).await.unwrap();
            collection
                .get_by_doc_id(&txn.datastore().unwrap(), &txn.systemstore().unwrap(), &id)
                .await
                .unwrap()
                .expect("committed reading after reopen")
        };
        assert_eq!(doc.id(), Some(&id));
        assert_eq!(doc.get("score"), Some(&NormalValue::Float32(1.2)));
        assert_eq!(
            doc.get("scores"),
            Some(&NormalValue::Float32Array(vec![1.2, 2.5]))
        );
        assert_eq!(
            doc.get("maybe"),
            Some(&NormalValue::NillableFloat32ElementArray(vec![None, Some(0.1), None]))
        );
        assert_eq!(doc.get("control"), Some(&NormalValue::Float64(16_777_217.25)));

        let runner = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db),
        );
        let response = runner
            .execute(QueryRequest::new("query { Reading { _docID score scores maybe control } }"))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(
            response.data.unwrap(),
            json!({"Reading": [{
                "_docID": id.to_string(),
                "score": 1.2,
                "scores": [1.2, 2.5],
                "maybe": [null, 0.1, null],
                "control": 16_777_217.25
            }]})
        );
    })
    .unwrap();
}
