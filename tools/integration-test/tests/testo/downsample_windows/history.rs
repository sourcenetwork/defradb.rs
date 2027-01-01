//! The public ID is derived from the same genesis. Only the source is purged;
//! a stored target must neither suppress later readings nor reopen its past.

use std::sync::Arc;

use db::{AutoCommitMutator, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use query::fetcher::{CommitsQueryOptions, DocFetcher};
use query::mutator::DocMutator;
use storage::RegolithStore;

const TARGET: &str = r#"type Roll @downsample(interval: "1s", timeField: "ts") {
    source_doc_id: String source_height: Int window_start: DateTime window_end: DateTime
    count: Int sum: Int
}"#;

fn reading(doc: &mut Document, time: &str, value: i64) {
    let timestamp = document::parse_rfc3339(&format!("2020-01-01T00:00:{time}Z")).unwrap();
    doc.set("ts", NormalValue::Time(timestamp)).unwrap();
    doc.set("value", NormalValue::Int(value)).unwrap();
}

async fn create(db: &Arc<DB>) -> DocID {
    let mut doc = Document::new(db.require_collection("Metric").unwrap().schema_arc());
    reading(&mut doc, "00", 3);
    AutoCommitMutator::new(db.clone())
        .create("Metric", doc)
        .await
        .unwrap()
        .doc_id
}

async fn append(db: &Arc<DB>, id: &DocID, time: &str, value: i64) {
    let writer = AutoCommitMutator::new(db.clone());
    let mut doc = writer.get_for_update("Metric", id).await.unwrap().unwrap();
    reading(&mut doc, time, value);
    writer
        .update(
            "Metric",
            doc,
            ["ts".to_owned(), "value".to_owned()].into_iter().collect(),
        )
        .await
        .unwrap();
}

/// Compare commit IDs too: rewriting the same visible values is not a no-op.
async fn refresh(db: &Arc<DB>, expected: (i64, i64, i64)) -> (DocID, Vec<String>) {
    db.bootstrap_downsamples(None).await.unwrap();
    let reader = LensedAutoCommitFetcher::new(db.clone());
    let rows = reader.get_all("Roll").await.unwrap();
    let [row] = rows.as_slice() else {
        panic!("expected one rollup")
    };
    let field = |name| row.get(name).unwrap().as_int().unwrap();
    assert_eq!(
        (field("source_height"), field("count"), field("sum")),
        expected
    );
    let id = row.id().unwrap().clone();
    let cids = published_commits(db, &id).await;
    (id, cids)
}

async fn published_commits(db: &Arc<DB>, id: &DocID) -> Vec<String> {
    let reader = LensedAutoCommitFetcher::new(db.clone());
    let commits = reader
        .get_commits(&CommitsQueryOptions {
            doc_id: Some(id.to_string()),
            ..Default::default()
        })
        .await
        .unwrap();
    commits
        .iter()
        .map(|c| c.get("cid").unwrap().as_str().unwrap().to_owned())
        .collect()
}

async fn check(old: i64, replace: bool, pair: bool) {
    let dir = tempfile::tempdir().unwrap();
    let open = || async {
        Arc::new(
            DB::open(RegolithStore::open(dir.path()).unwrap())
                .await
                .unwrap(),
        )
    };
    let db = open().await;
    let ctx = RequestContext::ambient();
    db.add_collection(&ctx, "type Metric { ts: DateTime value: Int }")
        .await
        .unwrap();
    let id = create(&db).await;
    for height in 2..=old {
        append(&db, &id, &format!("{height:02}"), 10 + height).await;
    }
    DbTransactionRegistry::new(db.clone())
        .add_view(
            &ctx,
            "Metric { ts value }",
            TARGET,
            None,
            Default::default(),
        )
        .await
        .unwrap();
    let original = (old, 1, 10 + old);
    let before = refresh(&db, original).await;
    if replace {
        assert_eq!(
            db.purge_by_doc_ids("Metric", std::slice::from_ref(&id), None)
                .await
                .unwrap(),
            1
        );
        assert_eq!(create(&db).await, id);
        // A refresh seeing only the repeated genesis must not republish it.
        assert_eq!(refresh(&db, original).await, before);
    }
    drop(db);
    let db = open().await;
    append(&db, &id, "40.1", 80).await;
    let expected = if pair {
        append(&db, &id, "40.2", 7).await;
        (3, 2, 87)
    } else {
        (if replace { 2 } else { old + 1 }, 1, 80)
    };
    let after = refresh(&db, expected).await;
    assert_eq!(after.0, before.0);
    assert_ne!(after.1, before.1);
    assert_eq!(refresh(&db, expected).await, after);
    drop(db);
    assert_eq!(refresh(&open().await, expected).await, after);
}

/// A retained series claim may still name another live source. Do not rely
/// on a user-defined field named `source_doc_id` to create that condition.
#[test]
#[mantra_macros::req_test("defra.downsample.refresh.history")]
fn a_second_live_source_cannot_reset_an_explicit_series() {
    workers::block_on(async {
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        let ctx = RequestContext::ambient();
        db.add_collection(&ctx, "type Metric { ts: DateTime value: Int }")
            .await
            .unwrap();
        let first = create(&db).await;
        DbTransactionRegistry::new(db.clone())
            .add_view(
                &ctx,
                "Metric { ts value }",
                TARGET,
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let (target, before) = refresh(&db, (1, 1, 3)).await;
        let metric = db.require_collection("Metric").unwrap();
        let mut doc = Document::new(metric.schema_arc());
        reading(&mut doc, "20", 7);
        let other = AutoCommitMutator::new(db.clone())
            .create("Metric", doc)
            .await
            .unwrap()
            .doc_id;
        assert_ne!(first, other);
        append(&db, &first, "40", 80).await;

        let root = db.require_collection("Roll").unwrap().resolved_root_id();
        let key = format!("/downsample/history/{root}/{first}");
        let txn = db.new_txn(false).await.unwrap();
        let owner = metric
            .resolve_doc_short_id(&txn.systemstore().unwrap(), &other)
            .await
            .unwrap()
            .unwrap();
        {
            let store = txn.datastore().unwrap();
            assert!(store.get(key.as_bytes()).await.unwrap().is_some());
            store
                .set(key.as_bytes(), &owner.to_be_bytes())
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();
        let error = db.bootstrap_downsamples(None).await.unwrap_err();
        assert!(
            error.to_string().contains("already has a live source"),
            "{error}"
        );
        assert_eq!(published_commits(&db, &target).await, before);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.history")]
fn a_recreated_source_can_publish_from_a_lower_height() {
    workers::block_on(check(6, true, false)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.history")]
fn a_recreated_source_can_publish_at_the_same_height() {
    workers::block_on(check(2, true, false)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.history")]
fn a_recreated_source_keeps_the_first_sample_when_it_overtakes_the_old_height() {
    workers::block_on(check(2, true, true)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.history")]
fn an_unpurged_source_resumes_after_the_closed_window() {
    workers::block_on(check(6, false, false)).unwrap();
}
