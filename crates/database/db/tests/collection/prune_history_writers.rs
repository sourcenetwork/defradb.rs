//! A history prune visits only the documents that existed when it started:
//! writers adding documents while it lists its pages never extend it.

use crate::common::schema::parsed;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use db::{AutoCommitMutator, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::DocMutator;
use storage::RegolithStore;

const SDL: &str = "type U @retention(maxDepth: 1) { n: Int g: Int }";

/// One listing page and a few more, so the prune lists a second page.
const DOCS: usize = 70;

/// A full listing page of new documents per round.
const ADDED: usize = 64;

/// The rounds a writer runs at most, so a prune that chases them still ends.
const ROUNDS: usize = 4;

type Writer = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Runs `write` before every read-only transaction once armed, up to
/// `ROUNDS` times, so each listing snapshot meets documents written after
/// the prune began.
struct WritingStore {
    inner: Arc<RegolithStore>,
    write: Writer,
    armed: Arc<AtomicBool>,
    rounds: Arc<AtomicUsize>,
}

impl storage::corekv::private::Sealed for WritingStore {}

#[async_trait::async_trait]
impl storage::corekv::Store for WritingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> storage::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(
        &self,
        readonly: bool,
    ) -> storage::corekv::Result<Box<dyn storage::corekv::Txn>> {
        if readonly
            && self.armed.load(Ordering::SeqCst)
            && self.rounds.fetch_add(1, Ordering::SeqCst) < ROUNDS
        {
            (self.write)().await;
        }
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: storage::corekv::RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<storage::corekv::RetryAttemptValue, storage::corekv::RetryAttemptError>
    {
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

/// A document with three composites, two of them below a depth of one.
async fn add_with_history(mutator: &AutoCommitMutator<RegolithStore>, g: i64) {
    let mut doc = Document::new(parsed(SDL));
    doc.set("n", NormalValue::Int(0)).unwrap();
    doc.set("g", NormalValue::Int(g)).unwrap();
    let doc_id = mutator.create("U", doc).await.unwrap().doc_id;
    for n in 1..=2 {
        let mut doc = Document::new(parsed(SDL));
        doc.set_id(doc_id.clone());
        doc.set("n", NormalValue::Int(n)).unwrap();
        let fields = ["n".to_string()].into_iter().collect();
        mutator.update("U", doc, fields).await.unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.retention.prune")]
fn documents_written_during_a_prune_do_not_extend_it() {
    workers::block_on(async {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let setup = Arc::new(DB::open((*inner).clone()).await.unwrap());
        setup
            .add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(Arc::clone(&setup));
        for g in 0..DOCS {
            add_with_history(&mutator, g as i64).await;
        }

        // A handle that has allocated no short IDs yet, so the documents it
        // writes during the prune take IDs reserved after the prune's fence.
        let writer = Arc::new(DB::open((*inner).clone()).await.unwrap());
        let next_g = Arc::new(AtomicUsize::new(DOCS));
        let write: Writer = Arc::new(move || {
            let writer = Arc::clone(&writer);
            let first = next_g.fetch_add(ADDED, Ordering::SeqCst);
            Box::pin(async move {
                let mutator = AutoCommitMutator::new(writer);
                for g in first..first + ADDED {
                    add_with_history(&mutator, g as i64).await;
                }
            })
        });
        let armed = Arc::new(AtomicBool::new(false));
        let rounds = Arc::new(AtomicUsize::new(0));
        let db = Arc::new(
            DB::open(WritingStore {
                inner: Arc::clone(&inner),
                write,
                armed: Arc::clone(&armed),
                rounds: Arc::clone(&rounds),
            })
            .await
            .unwrap(),
        );

        armed.store(true, Ordering::SeqCst);
        let pruned = db
            .prune_history_as(&RequestContext::ambient(), "U")
            .await
            .unwrap();
        armed.store(false, Ordering::SeqCst);
        let written = rounds.load(Ordering::SeqCst).min(ROUNDS);
        assert!(
            written >= 1,
            "a writer ran while the prune listed its pages"
        );
        assert_eq!(
            pruned,
            DOCS * 2,
            "only the documents there when the prune started are pruned"
        );

        assert_eq!(
            db.prune_history_as(&RequestContext::ambient(), "U")
                .await
                .unwrap(),
            written * ADDED * 2,
            "the documents written during the prune keep their history for the next one"
        );
    })
    .unwrap()
}
