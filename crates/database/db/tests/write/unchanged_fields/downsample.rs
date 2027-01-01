use super::{fields, parsed};
use base64::Engine;
use db::write::autocommit::batch::BatchMutator;
use db::{AutoCommitMutator, DbDocMutator, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use query::fetcher::CommitsQueryOptions;
use query::mutator::{DocMutator, MutationBatchController};
use query::runner::DocFetcher;
use std::sync::Arc;
use storage::RegolithStore;

const METRIC: &str = "type Metric { ts: DateTime value: Int }";
const ROLLUP: &str = r#"
    type MetricRollup @downsample(interval: "1s", timeField: "ts") {
        source_doc_id: String
        source_height: Int
        window_start: DateTime
        window_end: DateTime
        count: Int
        sum: Int
        avg: Float
    }
"#;

async fn setup() -> (Arc<DB>, DocID) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let context = RequestContext::ambient();
    db.add_collection(&context, METRIC).await.unwrap();
    DbTransactionRegistry::new(db.clone())
        .add_view(
            &context,
            "Metric { ts value }",
            ROLLUP,
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap();

    // No background task runs on this DB. The first manual refresh closes
    // this historical window only after both writes have committed.
    let sample =
        Document::from_json_str(r#"{"ts":"2020-01-01T00:00:00Z","value":7}"#, parsed(METRIC))
            .unwrap();
    let created = AutoCommitMutator::new(db.clone())
        .create("Metric", sample)
        .await
        .unwrap();
    (db, created.doc_id)
}

async fn rewrite(mutator: &dyn DocMutator, id: &DocID) {
    let doc = mutator.get_for_update("Metric", id).await.unwrap().unwrap();
    mutator
        .update("Metric", doc, fields(&["ts", "value"]))
        .await
        .unwrap();
}

async fn assert_two_samples(db: &Arc<DB>, id: &DocID) {
    let fetcher = LensedAutoCommitFetcher::new(db.clone());
    let commits = fetcher
        .get_commits(&CommitsQueryOptions {
            doc_id: Some(id.to_string()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut pairs = Vec::new();
    for row in &commits {
        let Some(field @ ("ts" | "value")) = row.get("fieldName").and_then(|v| v.as_str()) else {
            continue;
        };
        let height = row.get("height").unwrap().as_int().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(row.get("delta").unwrap().as_str().unwrap())
            .unwrap();
        let delta: NormalValue = ciborium::from_reader(bytes.as_slice()).unwrap();
        if field == "ts" {
            assert_eq!(
                delta.as_str().and_then(document::parse_rfc3339),
                document::parse_rfc3339("2020-01-01T00:00:00Z")
            );
        } else {
            assert_eq!(delta.as_int(), Some(7));
        }
        pairs.push((height, field));
    }
    pairs.sort_unstable();
    assert_eq!(pairs, [(1, "ts"), (1, "value"), (2, "ts"), (2, "value")]);

    assert!(fetcher.get_all("MetricRollup").await.unwrap().is_empty());
    for _ in 0..2 {
        db.bootstrap_downsamples(None).await.unwrap();
        let rows = fetcher.get_all("MetricRollup").await.unwrap();
        let [rollup] = rows.as_slice() else {
            panic!("expected one rollup, got {}", rows.len());
        };
        assert_eq!(rollup.get("source_height").unwrap().as_int(), Some(2));
        assert_eq!(rollup.get("count").unwrap().as_int(), Some(2));
        assert_eq!(rollup.get("sum").unwrap().as_int(), Some(14));
        assert_eq!(rollup.get("avg").unwrap().as_float64(), Some(7.0));
    }
}

#[test]
fn autocommit_rewrite_records_a_second_sample() {
    workers::block_on(async {
        let (db, id) = setup().await;
        rewrite(&AutoCommitMutator::new(db.clone()), &id).await;
        assert_two_samples(&db, &id).await;
    })
    .unwrap()
}

#[test]
fn batch_rewrite_records_a_second_sample() {
    workers::block_on(async {
        let (db, id) = setup().await;
        let batch = BatchMutator::new(db.clone(), Arc::new(db.new_txn(false).await.unwrap())).await;
        rewrite(&batch, &id).await;
        batch.commit().await.unwrap();
        assert_two_samples(&db, &id).await;
    })
    .unwrap()
}

#[test]
fn transaction_rewrite_records_a_second_sample() {
    workers::block_on(async {
        let (db, id) = setup().await;
        let txn = DbDocMutator::new(db.clone(), db.new_txn(false).await.unwrap());
        rewrite(&txn, &id).await;
        txn.take_txn().await.unwrap().commit().await.unwrap();
        assert_two_samples(&db, &id).await;
    })
    .unwrap()
}
