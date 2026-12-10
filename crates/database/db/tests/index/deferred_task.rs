//! The owed work task settles a deferred index by itself: after each commit
//! that asks for it, on a sweep for work nobody asked for, and on a failing
//! index's backoff, and it says how the work stands (`proofs/tla/OwedWork.tla`).

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use db::index::deferred::KIND;
use db::owed::KindStatus;
use db::{AutoCommitMutator, DbOptions, DB};
use document::{DocID, Document, FieldOp, NormalValue};
use query::DocMutator;
use rapidhash::RapidHashSet;
use schema::{IndexKind, IndexedFieldDescription, OrderedIndexDescription};
use storage::corekv::{IterOptions, Iterator as _};
use storage::keys::{
    index_pending_log, index_position_key, index_position_prefix, IndexDataStoreKey, IndexedField,
};
use storage::RegolithStore;

const COLLECTION: &str = "Tallies";
const BUSY: &str = "Busy";
const WAIT: Duration = Duration::from_secs(10);
const NO_SWEEP: Duration = Duration::from_secs(3600);

fn collection_sdl(name: &str) -> String {
    format!(
        r#"type {name} {{ count: Int @crdt(type: "pcounter") other: Int @crdt(type: "pcounter") }}"#
    )
}

pub(crate) trait PoolTestBody<Fut>: FnOnce() -> Fut + Send + 'static {}

impl<Callback, Fut> PoolTestBody<Fut> for Callback where Callback: FnOnce() -> Fut + Send + 'static {}

/// Runs a test body on the test pool, where a timer can wait.
pub(crate) fn on_pool<F, Fut>(body: F)
where
    F: PoolTestBody<Fut>,
    Fut: Future<Output = ()> + 'static,
{
    let done = workers::spawn(Some(crate::common::worker_io::pool()), "test", body).unwrap();
    workers::block_on(done).unwrap().unwrap();
}

/// A clock that never moves.
#[derive(Debug)]
struct Stopped;

impl workers::Clock for Stopped {
    fn now_micros(&self) -> u64 {
        0
    }
}

/// A pool whose timers never fire, so no sweep and no retry runs on it.
pub(crate) fn timeless_pool() -> workers::Pool {
    let config = workers::Config {
        clock: Some(Arc::new(Stopped)),
        // The spin ends on the clock.
        idle_spin: Duration::ZERO,
        ..workers::Config::unplaced(1)
    };
    workers::Pool::start(storage::with_worker_io(config)).unwrap()
}

pub(crate) async fn start_owed_work_on_stopped_clock(
    db: &Arc<DB<RegolithStore>>,
) -> db::Background {
    let pool = db.pool().unwrap();
    let db = Arc::clone(db);
    // start_owed_work stays on its caller's worker. Submit explicitly so the
    // drain uses the stopped clock while the test can still wait on real timers.
    pool.submit(workers::Target::Worker(0), move || {
        std::future::ready(db.start_owed_work())
    })
    .await
    .unwrap()
    .await
    .unwrap()
}

async fn pause() {
    workers::sleep(Duration::from_millis(20)).unwrap().await;
}

/// Gives the task time to serve the requests already made, so a later
/// write cannot ride on one of them.
async fn quiet() {
    workers::sleep(Duration::from_millis(300)).unwrap().await;
}

type StatusPredicate = fn(&KindStatus) -> bool;

struct Node {
    db: Arc<DB<RegolithStore>>,
    task: db::Background,
    short_id: u32,
    by_count: u32,
    by_other: u32,
}

impl Node {
    async fn open(sweep: Duration) -> Self {
        let options = DbOptions::default()
            .with_pool(crate::common::worker_io::pool().clone())
            .with_deferred_index_sweep(sweep);
        let db = Arc::new(DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            &collection_sdl(COLLECTION),
        )
        .await
        .unwrap();
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            &collection_sdl(BUSY),
        )
        .await
        .unwrap();
        let mut ids = Vec::new();
        for (name, field) in [
            (COLLECTION, "count"),
            (COLLECTION, "other"),
            (BUSY, "count"),
        ] {
            let index = db
                .create_index(
                    name,
                    Some(&format!("by_{field}")),
                    vec![IndexedFieldDescription {
                        name: field.to_string(),
                        descending: false,
                    }],
                    IndexKind::Ordered(OrderedIndexDescription { unique: false }),
                )
                .await
                .unwrap();
            ids.push(index.id);
        }
        let short_id = db
            .require_collection(COLLECTION)
            .unwrap()
            .resolved_root_id();
        let task = db.clone().start_owed_work();
        quiet().await;
        Self {
            db,
            task,
            short_id,
            by_count: ids[0],
            by_other: ids[1],
        }
    }

    async fn create(&self, count: i64) -> DocID {
        self.create_in(COLLECTION, count).await
    }

    async fn create_in(&self, name: &str, count: i64) -> DocID {
        let mut doc = Document::new(self.db.require_collection(name).unwrap().schema_arc());
        doc.set("count", NormalValue::Int(count)).unwrap();
        doc.set("other", NormalValue::Int(count)).unwrap();
        AutoCommitMutator::new(Arc::clone(&self.db))
            .create(name, doc)
            .await
            .unwrap()
            .doc_id
    }

    async fn increment(&self, id: &DocID, fields: &[&str], by: i64) {
        self.increment_in(COLLECTION, id, fields, by).await
    }

    async fn increment_in(&self, name: &str, id: &DocID, fields: &[&str], by: i64) {
        let mut doc = Document::new(self.db.require_collection(name).unwrap().schema_arc());
        doc.set_id(id.clone());
        let mut changed = RapidHashSet::default();
        for field in fields {
            doc.edit(*field, FieldOp::Increment(NormalValue::Int(by)))
                .unwrap();
            changed.insert(field.to_string());
        }
        AutoCommitMutator::new(Arc::clone(&self.db))
            .update(name, doc, changed)
            .await
            .unwrap();
    }

    /// How many stored entries of `index_id` hold `value`.
    async fn stored_at(&self, index_id: u32, value: i64) -> usize {
        let prefix = IndexDataStoreKey::new(
            self.short_id,
            index_id,
            vec![IndexedField::ascending(NormalValue::Int(value))],
        )
        .try_bytes()
        .unwrap();
        self.count_keys(prefix).await
    }

    /// How many entries the pending log of `index_id` still holds.
    async fn owed(&self, index_id: u32) -> usize {
        let log = index_pending_log(self.short_id, index_id);
        self.count_keys(log.entry_prefix().to_vec()).await
    }

    async fn count_keys(&self, prefix: Vec<u8>) -> usize {
        let txn = self.db.new_txn(true).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let mut iter = datastore
            .iterator(IterOptions::new().with_prefix(prefix))
            .await
            .unwrap();
        let mut count = 0;
        while iter.next().await.unwrap().is_some() {
            count += 1;
        }
        iter.close().await.unwrap();
        let _ = txn.discard();
        count
    }

    /// Owes `index_id` an entry without asking for a drain, as a crash
    /// that lost the request would.
    async fn owe_silently(&self, index_id: u32, entry: &[u8]) {
        let txn = self.db.new_txn(false).await.unwrap();
        txn.datastore()
            .unwrap()
            .append(&index_pending_log(self.short_id, index_id), entry, None)
            .await
            .unwrap();
        txn.commit().await.unwrap();
    }

    /// Removes the log entries of `index_id` that hold `entry`.
    async fn unowe(&self, index_id: u32, entry: &[u8]) {
        let log = index_pending_log(self.short_id, index_id);
        let txn = self.db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let mut iter = datastore
            .iterator(IterOptions::new().with_prefix(log.entry_prefix().to_vec()))
            .await
            .unwrap();
        let mut positions = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            if pair.value.as_ref() == entry {
                let digits = std::str::from_utf8(&pair.key[pair.key.len() - 20..]).unwrap();
                positions.push(digits.parse::<u64>().unwrap());
            }
        }
        iter.close().await.unwrap();
        drop(iter);
        for at in positions {
            datastore.truncate_log(&log, at..=at).await.unwrap();
        }
        drop(datastore);
        txn.commit().await.unwrap();
    }

    /// The short id of the one document `index_id` keeps a position record for.
    async fn recorded_doc(&self, index_id: u32) -> u64 {
        let txn = self.db.new_txn(true).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let mut iter = datastore
            .iterator(
                IterOptions::new()
                    .with_prefix(index_position_prefix(self.short_id, index_id))
                    .with_keys_only(true),
            )
            .await
            .unwrap();
        let key = iter.next().await.unwrap().unwrap().key;
        iter.close().await.unwrap();
        let _ = txn.discard();
        u64::from_be_bytes(key[key.len() - 8..].try_into().unwrap())
    }

    /// Sets the position record of a document and returns the one it had.
    async fn swap_record(&self, index_id: u32, doc: u64, record: &[u8]) -> Vec<u8> {
        let txn = self.db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let key = index_position_key(self.short_id, index_id, doc);
        let old = datastore.get(&key).await.unwrap().unwrap().to_vec();
        datastore.set(&key, record).await.unwrap();
        drop(datastore);
        txn.commit().await.unwrap();
        old
    }

    fn status(&self) -> KindStatus {
        self.db.owed_work_status().kind(KIND)
    }

    /// Waits until the status of the deferred indexes passes `check`.
    async fn status_until(&self, check: StatusPredicate) -> KindStatus {
        let start = Instant::now();
        loop {
            let status = self.status();
            if check(&status) || start.elapsed() >= WAIT {
                return status;
            }
            pause().await;
        }
    }

    /// Waits until the stored entries of `index_id` moved from `from` to `to`.
    async fn settles(&self, index_id: u32, from: i64, to: i64) -> bool {
        let start = Instant::now();
        while start.elapsed() < WAIT {
            if (
                self.stored_at(index_id, from).await,
                self.stored_at(index_id, to).await,
            ) == (0, 1)
            {
                return true;
            }
            pause().await;
        }
        false
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[test]
fn a_commit_is_drained_with_no_call_to_drain() {
    on_pool(|| async {
        let node = Node::open(NO_SWEEP).await;
        let id = node.create(1).await;
        node.increment(&id, &["count"], 4).await;

        assert!(
            node.settles(node.by_count, 1, 5).await,
            "the drain task moved the entry once the increment committed"
        );
        assert_eq!(node.owed(node.by_count).await, 0);
    });
}

/// A log entry that is not a document short id fails every drain of its index.
const POISON: &[u8] = &[1, 2, 3];

type SelectIndex = fn(&Node) -> u32;

async fn a_failing_index_does_not_hold_up(poisoned: SelectIndex, healthy: SelectIndex) {
    let node = Node::open(NO_SWEEP).await;
    let id = node.create(1).await;
    node.owe_silently(poisoned(&node), POISON).await;
    node.increment(&id, &["count", "other"], 4).await;

    assert!(
        node.settles(healthy(&node), 1, 5).await,
        "the healthy index drained past the failing one"
    );
    assert_eq!(node.owed(healthy(&node)).await, 0);
}

#[test]
fn a_failing_first_index_does_not_hold_up_the_second() {
    on_pool(|| a_failing_index_does_not_hold_up(|n| n.by_count, |n| n.by_other));
}

#[test]
fn a_failing_second_index_does_not_hold_up_the_first() {
    on_pool(|| a_failing_index_does_not_hold_up(|n| n.by_other, |n| n.by_count));
}

#[test]
fn the_sweep_runs_while_requests_keep_coming() {
    on_pool(|| async {
        let node = Node::open(Duration::from_millis(200)).await;
        let busy = node.create_in(BUSY, 1).await;
        node.owe_silently(node.by_other, &u64::MAX.to_be_bytes())
            .await;

        let start = Instant::now();
        let mut swept = false;
        while !swept && start.elapsed() < WAIT {
            node.increment_in(BUSY, &busy, &["count"], 1).await;
            swept = node.owed(node.by_other).await == 0;
            pause().await;
        }
        assert!(
            swept,
            "the sweep drained work no request named while another index was busy"
        );
    });
}

#[test]
fn a_purge_is_drained_with_no_call_to_drain() {
    on_pool(|| async {
        let node = Node::open(NO_SWEEP).await;
        let id = node.create(1).await;
        quiet().await;

        assert_eq!(
            node.db
                .purge_by_doc_ids(COLLECTION, &[id], None)
                .await
                .unwrap(),
            1
        );

        let start = Instant::now();
        while node.stored_at(node.by_count, 1).await > 0 && start.elapsed() < WAIT {
            pause().await;
        }
        assert_eq!(
            node.stored_at(node.by_count, 1).await,
            0,
            "the purge's entry was drained"
        );
        assert_eq!(node.owed(node.by_count).await, 0);
    });
}

/// A failing index shows in the status with its error, and once the fault
/// is gone its backoff retries it with no sweep and no further request.
#[test]
fn a_failing_index_shows_in_the_status_and_its_retry_drains_it() {
    on_pool(|| async {
        let node = Node::open(NO_SWEEP).await;
        assert_eq!(node.status(), KindStatus::default());
        let id = node.create(1).await;
        node.owe_silently(node.by_count, POISON).await;
        node.increment(&id, &["count"], 4).await;

        let failing = node.status_until(|status| status.failing).await;
        assert!(failing.failing, "{failing:?}");
        assert!(failing.waiting >= 1, "{failing:?}");
        let error = failing.last_error.unwrap_or_default();
        assert!(
            error.contains(COLLECTION) && error.contains("not an item id"),
            "{error}"
        );

        node.unowe(node.by_count, POISON).await;

        assert!(
            node.settles(node.by_count, 1, 5).await,
            "the retry drained the index once the poison was gone"
        );
        let calm = node
            .status_until(|status| *status == KindStatus::default())
            .await;
        assert_eq!(calm, KindStatus::default());
        assert_eq!(node.owed(node.by_count).await, 0);
    });
}

/// A document whose drain fails is carried forward without holding back the
/// index, shows in the status, and is retried on its backoff.
#[test]
fn a_failing_document_is_retried_on_its_backoff_without_a_sweep() {
    on_pool(|| async {
        let node = Node::open(NO_SWEEP).await;
        let id = node.create(1).await;
        let doc = node.recorded_doc(node.by_count).await;
        let intact = node.swap_record(node.by_count, doc, b"bad").await;
        node.increment(&id, &["count"], 4).await;

        let failing = node.status_until(|status| status.failing).await;
        assert!(failing.failing, "{failing:?}");
        assert_eq!(failing.waiting, 1, "{failing:?}");
        let error = failing.last_error.unwrap_or_default();
        assert!(error.contains(&id.to_string()), "{error}");
        assert_eq!(node.owed(node.by_count).await, 1, "the document stays owed");

        // A record is what finds the old entry, so the repair puts it back.
        node.swap_record(node.by_count, doc, &intact).await;

        let calm = node
            .status_until(|status| *status == KindStatus::default())
            .await;
        assert_eq!(calm, KindStatus::default());
        assert_eq!(node.owed(node.by_count).await, 0);
        assert_eq!(
            (
                node.stored_at(node.by_count, 1).await,
                node.stored_at(node.by_count, 5).await
            ),
            (0, 1),
            "the retry moved the entry"
        );
    });
}

/// `Article`, whose chunks a model at `url` embeds.
async fn embedded_articles(node: &Node, url: &str) {
    node.db
        .add_collection(
            &defra_core::RequestContext::ambient(),
            &format!(
                r#"type Article {{
                    body: String @chunk(maxChars: 64)
                    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "{url}")
                }}"#
            ),
        )
        .await
        .unwrap();
}

async fn add_article(node: &Node) {
    let mut doc = Document::new(node.db.require_collection("Article").unwrap().schema_arc());
    doc.set("body", NormalValue::String("One paragraph.".into()))
        .unwrap();
    AutoCommitMutator::new(Arc::clone(&node.db))
        .create("Article", doc)
        .await
        .unwrap();
}

/// A model that takes every request and answers none holds up no local work,
/// and its wait is no failure of the index.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.local_work")]
fn a_model_that_hangs_holds_up_no_deferred_index() {
    on_pool(|| async {
        let hanging = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", hanging.local_addr().unwrap());
        let node = Node::open(NO_SWEEP).await;
        embedded_articles(&node, &url).await;
        add_article(&node).await;
        let asked = std::thread::spawn(move || hanging.accept().map(|(stream, _)| stream));
        let start = Instant::now();
        while !asked.is_finished() && start.elapsed() < WAIT {
            pause().await;
        }
        assert!(asked.is_finished(), "the model was asked");
        let id = node.create(1).await;

        node.increment(&id, &["count"], 4).await;

        assert!(node.settles(node.by_count, 1, 5).await);
        assert_eq!(node.status(), KindStatus::default());
        let status = node.db.embedding_status("Article__body_chunk").await;
        assert_eq!(status.unwrap().pending, 1, "the model still holds it up");
    });
}

/// A deferred index that fails holds up no chunk, and its failure is none of
/// the chunks'.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.local_work")]
fn a_failing_index_holds_up_no_chunk_vector() {
    on_pool(|| async {
        let model = crate::common::http::HttpServer::start(
            &["/embeddings"],
            |_| serde_json::json!({ "data": [{ "index": 0, "embedding": [1.0, 0.0] }] }),
        );
        let node = Node::open(NO_SWEEP).await;
        let id = node.create(1).await;
        node.owe_silently(node.by_count, POISON).await;
        node.increment(&id, &["count"], 4).await;
        assert!(node.status_until(|status| status.failing).await.failing);
        embedded_articles(&node, &model.url()).await;

        add_article(&node).await;

        let start = Instant::now();
        let mut status = node
            .db
            .embedding_status("Article__body_chunk")
            .await
            .unwrap();
        while status.pending > 0 && start.elapsed() < WAIT {
            pause().await;
            status = node
                .db
                .embedding_status("Article__body_chunk")
                .await
                .unwrap();
        }
        assert_eq!(status, db::chunk::embed::EmbeddingStatus::default());
        assert!(node.status().failing, "the index still fails");
        let chunks = node.db.owed_work_status().kind(db::chunk::embed::KIND);
        assert!(!chunks.failing, "{chunks:?}");
    });
}
