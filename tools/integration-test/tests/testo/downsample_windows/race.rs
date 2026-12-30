//! Commit another real sample at each side of a refresh attempt. No timer or
//! background task is involved: the refresh cannot continue until the write ends.

use std::sync::Arc;

use async_trait::async_trait;
use db::{AutoCommitMutator, DbTransactionRegistry, DB};
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use futures::future::BoxFuture;
use query::mutator::DocMutator;
use regolith::sync::SegQueue;
use storage::corekv::{
    private::Sealed, Result as KvResult, RetryAttempt, RetryAttemptError, RetryAttemptFn,
    RetryAttemptFuture, RetryAttemptValue, RetryOptions, RetryTxn, Store, Txn,
};
use storage::RegolithStore;

type Writes = Arc<SegQueue<BoxFuture<'static, ()>>>;

struct Overlap {
    inner: RegolithStore,
    before: Writes,
    during: Writes,
}

struct BeforeCommit {
    inner: RetryAttempt,
    writes: Writes,
}

impl RetryAttemptFn for BeforeCommit {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let output = self.inner.run(txn).await?;
            // The target is staged, not published. A conflict must run the
            // aggregation again, not merely replay the same stale numbers.
            if let Some(write) = self.writes.pop() {
                write.await;
            }
            Ok(output)
        })
    }
}

impl Sealed for Overlap {}

#[async_trait]
impl Store for Overlap {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> KvResult<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> Result<RetryAttemptValue, RetryAttemptError> {
        // A write here lands after any work done outside the publication attempt.
        if let Some(write) = self.before.pop() {
            write.await;
        }
        self.inner
            .transact_retry(
                options,
                Box::new(BeforeCommit {
                    inner: attempt,
                    writes: self.during.clone(),
                }),
            )
            .await
    }

    async fn close(&self) -> KvResult<()> {
        self.inner.close().await
    }
}

fn sample(doc: &mut Document, tenth: i64) {
    let ts = document::parse_rfc3339(&format!("2020-01-01T00:00:00.{tenth}00Z")).unwrap();
    doc.set("ts", NormalValue::Time(ts)).unwrap();
    doc.set("value", NormalValue::Int(tenth + 1)).unwrap();
}

async fn append(db: Arc<DB>, id: &DocID, tenth: i64) -> query::error::Result<()> {
    let writer = AutoCommitMutator::new(db);
    let mut doc = writer.get_for_update("Metric", id).await?.unwrap();
    sample(&mut doc, tenth);
    writer
        .update(
            "Metric",
            doc,
            ["ts".to_owned(), "value".to_owned()].into_iter().collect(),
        )
        .await?;
    Ok(())
}

async fn race(during: bool) {
    let store = Arc::new(Overlap {
        inner: RegolithStore::in_memory().unwrap(),
        before: Default::default(),
        during: Default::default(),
    });
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    let ctx = RequestContext::ambient();
    db.add_collection(&ctx, "type Metric { ts: DateTime value: Int }")
        .await
        .unwrap();
    DbTransactionRegistry::new(db.clone()).add_view(&ctx, "Metric { ts value }", r#"type Roll @downsample(interval: "1s", timeField: "ts") {
        source_doc_id: String source_height: Int window_start: DateTime window_end: DateTime count: Int sum: Int
    }"#, None, Default::default()).await.unwrap();
    let mut doc = Document::new(db.get_collection("Metric").unwrap().unwrap().schema_arc());
    sample(&mut doc, 1);
    let id = AutoCommitMutator::new(db.clone())
        .create("Metric", doc)
        .await
        .unwrap()
        .doc_id;
    let writes = if during { &store.during } else { &store.before };
    let owner = Arc::downgrade(&db);
    let series = id.clone();
    writes.push(Box::pin(async move {
        append(owner.upgrade().unwrap(), &series, 2).await.unwrap()
    }));
    for _ in 0..2 {
        db.bootstrap_downsamples(None).await.unwrap();
        assert!(writes.is_empty(), "the competing sample never ran");
        let txn = db.new_txn(true).await.unwrap();
        let rows = db
            .get_collection("Roll")
            .unwrap()
            .unwrap()
            .get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
            .await
            .unwrap();
        let [row] = rows.as_slice() else {
            panic!("expected one rollup")
        };
        for (field, expected) in [("count", 2), ("sum", 5), ("source_height", 2)] {
            assert_eq!(
                row.get(field).and_then(NormalValue::as_int),
                Some(expected),
                "{field}"
            );
        }
    }
    let late = append(db, &id, 3).await.unwrap_err();
    assert!(
        late.to_string().contains("late data is not accepted"),
        "{late}"
    );
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.source")]
fn sample_before_publication_attempt_is_included() {
    workers::block_on(race(false)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.source")]
fn sample_before_commit_forces_reaggregation() {
    workers::block_on(race(true)).unwrap();
}
