//! A database closes in the one shutdown order: the work its pool admitted
//! finishes and the pool stops, then the store closes.

use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;

use regolith::sync::Event;
use storage::corekv::{Store, Writer};
use storage::{RegolithStore, RegolithStoreOptions};

use telemetry::StorageEvent;

use crate::database::compaction::Clock;
use crate::database::{DbOptions, DB};

const DEADLINE: Duration = Duration::from_secs(60);

/// A write still running on the pool when close begins commits: the store
/// closes only once the pool has stopped. Closing the store first would fail
/// that commit, or close with the transaction still in flight.
#[test]
fn close_stops_the_pool_before_it_closes_the_store() {
    let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap();
    let store = RegolithStore::open_with_options(
        "close-order",
        RegolithStoreOptions::memory().placed_on(&pool),
    )
    .unwrap();
    let db =
        Arc::new(DB::with_options(store, DbOptions::default().with_pool(pool.clone())).unwrap());

    let (started, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let (running, held) = (Arc::clone(&started), Arc::clone(&release));
    let writer = Arc::clone(&db);
    let write = workers::block_on(pool.submit(workers::Target::Worker(0), move || async move {
        let mut txn = writer.store().new_txn(false).await?;
        txn.set(b"key", b"value").await?;
        running.set();
        held.wait().await;
        txn.commit().await
    }))
    .unwrap()
    .unwrap();
    workers::block_on_timeout(started.wait(), DEADLINE).unwrap();

    let closer = Arc::clone(&db);
    let close = std::thread::spawn(move || workers::block_on(closer.close()).unwrap());
    release.set();

    assert!(close.join().unwrap().is_ok(), "the store closed cleanly");
    assert!(
        write.wait_timeout(DEADLINE).unwrap().is_ok(),
        "the write committed"
    );
    assert!(
        workers::block_on_timeout(pool.stopped(), DEADLINE).is_ok(),
        "the pool stopped"
    );
    assert!(db.is_closed());
}

/// A database on disk with one write committed, and a handle on its store to
/// read the compaction counts after it closes.
fn db_on_disk(options: DbOptions) -> (tempfile::TempDir, RegolithStore, Arc<DB>) {
    let dir = tempfile::tempdir().unwrap();
    let store = RegolithStore::open(dir.path()).unwrap();
    let observer = store.clone();
    let db = Arc::new(DB::with_options(store, options).unwrap());
    workers::block_on(async {
        let mut txn = db.store().new_txn(false).await.unwrap();
        txn.set(b"key", b"value").await.unwrap();
        txn.commit().await.unwrap();
    })
    .unwrap();
    (dir, observer, db)
}

fn counts(store: &RegolithStore) -> (u64, u64, u64) {
    let counts = store.compaction_counts();
    (counts.started, counts.completed, counts.interrupted)
}

/// What a close with `budget` made of the store's compaction.
fn compactions_of_a_close(budget: Duration) -> (u64, u64, u64) {
    let (_dir, store, db) = db_on_disk(DbOptions::default().with_compact_on_close_budget(budget));
    workers::block_on(db.close()).unwrap().unwrap();
    counts(&store)
}

/// A store with writes since it opened is compacted as it closes.
#[test]
fn close_compacts_a_due_store_within_its_budget() {
    assert_eq!(compactions_of_a_close(DEADLINE), (1, 1, 0));
}

/// A budget no clock can reach is no budget, not an overflow.
#[test]
fn a_budget_longer_than_the_clock_runs_is_no_budget() {
    assert_eq!(compactions_of_a_close(Duration::MAX), (1, 1, 0));
}

/// With no budget the close compacts nothing.
#[test]
fn close_without_a_budget_does_not_compact() {
    assert_eq!(compactions_of_a_close(Duration::ZERO), (0, 0, 0));
}

/// A store that is about to be deleted is not compacted first.
#[test]
fn close_without_compaction_compacts_nothing() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    workers::block_on(db.close_without_compaction())
        .unwrap()
        .unwrap();
    assert_eq!(counts(&store), (0, 0, 0));
}

/// A clock whose first reading is when the budget starts, and whose every
/// later one is an hour on.
struct Jumps {
    start: web_time::Instant,
    readings: std::sync::atomic::AtomicU32,
}

impl Jumps {
    fn new() -> Self {
        Self {
            start: web_time::Instant::now(),
            readings: Default::default(),
        }
    }
}

impl Clock for Jumps {
    fn now(&self) -> web_time::Instant {
        if self
            .readings
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            == 0
        {
            self.start
        } else {
            self.start + Duration::from_secs(3600)
        }
    }
}

/// A budget that has run out by the first slice ends the compaction there,
/// and the node says so: the close does not wait for the store. Whatever the
/// compaction left, the close that follows compacts.
#[test]
fn a_budget_that_runs_out_ends_the_close_compaction_at_its_first_slice() {
    let interrupted = telemetry::storage_event_count(StorageEvent::StoreCompactionInterrupted);
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    workers::block_on(db.compact_within(Duration::from_secs(10), &Jumps::new())).unwrap();
    assert_eq!(counts(&store), (1, 0, 1));
    assert!(telemetry::storage_event_count(StorageEvent::StoreCompactionInterrupted) > interrupted);
    workers::block_on(db.close()).unwrap().unwrap();
    assert_eq!(counts(&store), (2, 1, 1), "the close compacts what is left");
}

/// A budget no clock reaches is no budget: the same clock that ends a ten
/// second budget leaves this one to finish.
#[test]
fn a_budget_no_clock_reaches_never_runs_out() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    workers::block_on(db.compact_within(Duration::MAX, &Jumps::new())).unwrap();
    assert_eq!(counts(&store), (1, 1, 0));
}

/// Two closes at once: the second waits for the first, so it does not return,
/// and the store is not closed, while the first still compacts.
#[test]
fn a_close_that_comes_while_another_compacts_waits_for_it() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    workers::block_on(async {
        let first = std::pin::pin!(db.close());
        let second = std::pin::pin!(db.close_without_compaction());
        // The first is polled before the second on every wake-up, so it is the
        // one that ends first if the second waited for it.
        match futures::future::select(first, second).await {
            futures::future::Either::Left((first, _second)) => first.unwrap(),
            futures::future::Either::Right((second, _first)) => {
                panic!("the second close returned ({second:?}) before the first ended")
            }
        }
    })
    .unwrap();
    assert_eq!(counts(&store), (1, 1, 0), "the first close compacted whole");
    assert!(db.is_closed());
}

/// A store a compaction has made compact is not compacted again as it closes.
#[test]
fn close_leaves_a_compact_store_alone() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    workers::block_on(store.compact_in_slices(|| true))
        .unwrap()
        .unwrap();
    workers::block_on(db.close()).unwrap().unwrap();
    assert_eq!(counts(&store), (1, 1, 0));
}

/// A close future dropped while the pool still has work releases ownership:
/// a later close waits for the pool and closes the store instead of assuming
/// the dropped one finished.
#[test]
fn a_dropped_close_leaves_another_to_finish_it() {
    let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap();
    let store = RegolithStore::open_with_options(
        "dropped-close",
        RegolithStoreOptions::memory().placed_on(&pool),
    )
    .unwrap();
    let db =
        Arc::new(DB::with_options(store, DbOptions::default().with_pool(pool.clone())).unwrap());
    let (started, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let (running, held) = (Arc::clone(&started), Arc::clone(&release));
    let writer = Arc::clone(&db);
    let write = workers::block_on(pool.submit(workers::Target::Worker(0), move || async move {
        let mut txn = writer.store().new_txn(false).await?;
        txn.set(b"key", b"value").await?;
        running.set();
        held.wait().await;
        txn.commit().await
    }))
    .unwrap()
    .unwrap();
    workers::block_on_timeout(started.wait(), DEADLINE).unwrap();

    {
        let mut first = std::pin::pin!(db.close());
        assert!(
            first.as_mut().now_or_never().is_none(),
            "the first close finished while the write was still running"
        );
    }
    let closer = Arc::clone(&db);
    let finish = std::thread::spawn(move || workers::block_on(closer.close()).unwrap());
    release.set();
    finish.join().unwrap().unwrap();
    assert!(
        write.wait_timeout(DEADLINE).unwrap().is_ok(),
        "the write committed"
    );
    assert!(db.is_closed());
    let refused = workers::block_on(db.store().new_txn(false)).unwrap();
    assert!(refused.is_err(), "the store was left open");
}

/// A clean close compacts a due store even while another compaction still
/// holds the store's claim (the state an idle compaction's in-flight slice
/// leaves when closing drops its future): the close waits for the claim and
/// compacts within its budget.
#[test]
fn a_close_compacts_once_a_running_compaction_releases_its_claim() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let paused_store = store.clone();
    let paused = std::thread::spawn(move || {
        workers::block_on(paused_store.compact_in_slices(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            false
        }))
    });
    entered_rx.recv_timeout(DEADLINE).unwrap();
    assert!(store.compaction_due());
    let mut close = std::pin::pin!(db.close());
    assert!(
        close.as_mut().now_or_never().is_none(),
        "the close finished while the claim was held"
    );
    release_tx.send(()).unwrap();
    workers::block_on(close).unwrap().unwrap();
    assert_eq!(
        paused.join().unwrap().unwrap().unwrap(),
        storage::Compaction::Interrupted,
        "the paused compaction ended interrupted"
    );
    let counts = store.compaction_counts();
    assert_eq!(
        (counts.started, counts.completed, counts.interrupted),
        (2, 1, 1),
        "close skipped the compaction: {counts:?}"
    );
}

/// A close that fails must not be recorded as done: a retry after the
/// obstruction clears has to reach `store.close()` (flush and close the
/// engine), not return Ok on a store that was never closed.
#[test]
fn a_failed_close_retried_reaches_the_store_close() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = RegolithStoreOptions::new();
    options.close_timeout = Duration::from_millis(20);
    let store = RegolithStore::open_with_options(dir.path(), options).unwrap();
    let observer = store.clone();
    let db = Arc::new(
        DB::with_options(
            store,
            DbOptions::default().with_compact_on_close_budget(Duration::from_nanos(1)),
        )
        .unwrap(),
    );
    workers::block_on(async {
        let mut txn = db.store().new_txn(false).await.unwrap();
        txn.set(b"key", b"value").await.unwrap();
        txn.commit().await.unwrap();
    })
    .unwrap();
    assert_eq!(
        observer.int_property("regolith.num-files-at-level0"),
        Some(0)
    );
    let held = workers::block_on(db.store().new_txn(false)).unwrap();
    let first = workers::block_on(db.close()).unwrap();
    assert!(
        first.is_err(),
        "the first close refused an open transaction"
    );
    drop(held);
    let retry = workers::block_on(db.close()).unwrap();
    assert!(retry.is_ok(), "the retry failed: {retry:?}");
    let level0 = observer.int_property("regolith.num-files-at-level0");
    assert_eq!(
        level0,
        Some(1),
        "the retry returned Ok without closing the engine (no close flush): level0={level0:?}"
    );
}

/// A second close compacts nothing more and still succeeds.
#[test]
fn a_second_close_compacts_nothing_more() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    workers::block_on(db.close()).unwrap().unwrap();
    workers::block_on(db.close()).unwrap().unwrap();
    assert_eq!(counts(&store), (1, 1, 0));
}

/// A write that commits after the node last looked stops the idle
/// compaction before its first slice.
#[test]
fn a_write_after_the_last_look_stops_the_idle_compaction() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    let seen = store.committed_writes();
    workers::block_on(async {
        let mut txn = db.store().new_txn(false).await.unwrap();
        txn.set(b"later", b"write").await.unwrap();
        txn.commit().await.unwrap();
        db.compact_while_idle(&store, seen).await;
    })
    .unwrap();
    assert_eq!(counts(&store), (1, 0, 1));
}

/// A database that is closing stops the idle compaction before its next
/// slice.
#[test]
fn a_close_stops_the_idle_compaction_before_its_next_slice() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    db.closing.set();
    let seen = store.committed_writes();
    workers::block_on(db.compact_while_idle(&store, seen)).unwrap();
    assert_eq!(counts(&store), (1, 0, 1));
}

/// An idle compaction resumes only while the count it started on stands and
/// the database is not closing.
#[test]
fn an_idle_compaction_resumes_only_while_nothing_has_written_and_nothing_closes() {
    let (_dir, store, db) = db_on_disk(DbOptions::default());
    let seen = store.committed_writes();
    assert!(db.idle_may_resume(&store, seen));
    assert!(!db.idle_may_resume(&store, seen.wrapping_sub(1)));
    db.closing.set();
    assert!(!db.idle_may_resume(&store, seen));
}

/// A node on a store with no compaction worker runs no compaction task.
#[test]
fn an_in_memory_database_starts_no_compaction_task() {
    let store = RegolithStore::in_memory().unwrap();
    let db = Arc::new(DB::with_options(store, DbOptions::default()).unwrap());
    assert!(db.start_compaction_task().is_none());
}

/// The job that looks for quiet ends when the database closes, whether or not
/// anyone stops it: a closed database is not looked at again.
#[test]
fn the_idle_job_ends_when_the_database_closes() {
    let (_dir, _store, db) =
        db_on_disk(DbOptions::default().with_compact_idle_after(Duration::from_millis(200)));
    let job = Arc::clone(&db).start_compaction_task().unwrap();
    workers::block_on(async {
        db.close_without_compaction().await.unwrap();
        workers::timeout(DEADLINE, job).await.unwrap().unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.txn.after_close")]
fn a_closed_database_refuses_read_and_write_transactions() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        db.new_txn(false).await.unwrap().commit().await.unwrap();
        db.close().await.unwrap();
        assert!(matches!(
            db.new_txn(true).await,
            Err(crate::Error::DatabaseClosed)
        ));
        assert!(matches!(
            db.new_txn(false).await,
            Err(crate::Error::DatabaseClosed)
        ));
    })
    .unwrap();
}
