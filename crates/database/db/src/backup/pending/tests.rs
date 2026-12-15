//! A peer's release overtaken by an import taking its turn, and the bounded
//! list of blocks peers deferred while imports ran
//! (`defra.backup.car.import.local`).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use storage::corekv::Key;
use storage::keys::blockstore::ToMergeIndexKey;
use storage::stores::blockstore::{import_marker_value, marker_imported, marker_time};
use storage::RegolithStore;

use regolith::sync::Event;

use super::{release, release_in, ImportTurn, ImportTurns, DEFERRED_HELD};
use crate::DB;

/// A database over `store` holding `block` with an import's to-merge mark.
async fn pending_on<S>(store: Arc<S>, block: Cid) -> Arc<DB<S>>
where
    S: storage::corekv::Store + 'static,
{
    let database = Arc::new(DB::from_arc(store).unwrap());
    let txn = database.new_txn(false).await.unwrap();
    txn.blockstore()
        .unwrap()
        .set(
            &ToMergeIndexKey::new(block).bytes(),
            &import_marker_value(7),
        )
        .await
        .unwrap();
    txn.commit().await.unwrap();
    database
}

/// A database holding `block` with an import's to-merge mark, and the block.
async fn with_a_pending_block(block: Cid) -> Arc<DB<RegolithStore>> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = pending_on(Arc::clone(&store), block).await;
    let txn = database.new_txn(false).await.unwrap();
    txn.blockstore()
        .unwrap()
        .set(&block.to_bytes(), b"a block")
        .await
        .unwrap();
    txn.commit().await.unwrap();
    database
}

/// `block`'s mark: whether it names an import, and its time.
async fn mark<S>(database: &Arc<DB<S>>, block: Cid) -> (bool, Option<u64>)
where
    S: storage::corekv::Store + 'static,
{
    let txn = database.new_txn(true).await.unwrap();
    let mark = txn
        .blockstore()
        .unwrap()
        .get(&ToMergeIndexKey::new(block).bytes())
        .await
        .unwrap()
        .expect("the block keeps its mark");
    let _ = txn.discard();
    (marker_imported(&mark), marker_time(&mark))
}

fn cid(n: usize) -> Cid {
    defra_core::block::generate_cid_from_bytes(format!("block {n}").as_bytes()).unwrap()
}

/// A release that counted no import does not commit once an import took its
/// turn: the block stays the import's. Released again while the import
/// runs, it is remembered, and the import's end releases it, keeping its
/// time.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_release_an_import_began_under_does_not_commit() {
    workers::block_on(async {
        let block = cid(0);
        let database = with_a_pending_block(block).await;

        let releasing = database.new_txn(false).await.unwrap();
        assert!(release_in(&database, &releasing, &[block]).await.unwrap());
        let turn = ImportTurn::take(&database).await.unwrap();
        assert!(releasing.commit().await.is_err());
        assert_eq!(mark(&database, block).await, (true, Some(7)));

        release(&database, &[block]).await.unwrap();
        assert_eq!(mark(&database, block).await, (true, Some(7)));
        turn.end().await.unwrap();
        assert_eq!(mark(&database, block).await, (false, Some(7)));
    })
    .unwrap();
}

/// An import that ends while another runs leaves what peers deferred to the
/// last one to end.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn the_last_import_to_end_releases_what_peers_deferred() {
    workers::block_on(async {
        let block = cid(0);
        let database = with_a_pending_block(block).await;
        let first = ImportTurn::take(&database).await.unwrap();
        let second = ImportTurn::take(&database).await.unwrap();
        release(&database, &[block]).await.unwrap();

        first.end().await.unwrap();
        assert_eq!(mark(&database, block).await, (true, Some(7)));
        second.end().await.unwrap();
        assert_eq!(mark(&database, block).await, (false, Some(7)));
    })
    .unwrap();
}

/// The list holds [`DEFERRED_HELD`] blocks: a block past it drops the
/// oldest, counted, the dropped one can come back, and the rest come back
/// oldest first, once.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_full_deferred_list_drops_its_oldest() {
    let turns = ImportTurns::default();
    assert!(turns.take_deferred().is_empty());
    let blocks: Vec<Cid> = (0..=DEFERRED_HELD).map(cid).collect();
    assert_eq!(turns.remember(blocks[..DEFERRED_HELD].iter().copied()), 0);

    let before = telemetry::import_deferral_forgotten_count();
    assert_eq!(turns.remember([blocks[DEFERRED_HELD]]), 1);
    assert!(telemetry::import_deferral_forgotten_count() > before);

    // A block the full list still holds takes no place: sending it again
    // drops nothing.
    assert_eq!(turns.remember([blocks[1]]), 0);

    // The dropped block is no longer held: sent again, it takes the place
    // of the next oldest.
    assert_eq!(turns.remember([blocks[0]]), 1);

    let mut expected = blocks[2..].to_vec();
    expected.push(blocks[0]);
    assert_eq!(turns.take_deferred(), expected);
    assert!(turns.take_deferred().is_empty());
}

/// A peer that sends one block again and again while an import runs takes
/// one place in the list: the blocks deferred beside it stay.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_block_deferred_again_takes_one_place() {
    let turns = ImportTurns::default();
    let (resent, first, last) = (cid(0), cid(1), cid(2));
    assert_eq!(turns.remember([first]), 0);
    assert_eq!(
        turns.remember(std::iter::repeat_n(resent, DEFERRED_HELD)),
        0
    );
    assert_eq!(turns.remember([last]), 0);

    assert_eq!(turns.take_deferred(), [first, resent, last]);
    assert_eq!(turns.remember([resent]), 0);
    assert_eq!(turns.take_deferred(), [resent]);
}

/// How long a test may take, every wait for another task included.
const WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

/// A peer's release that finds an import running when it began, and that
/// import ends before the release remembers, releases its block itself: no
/// end is left to take the list, and the block would be stranded.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_release_finding_an_import_that_ends_before_its_remember_releases_itself() {
    workers::block_on_timeout(
        async {
            let block = cid(0);
            let store = Arc::new(GatedStore::new());
            let database = pending_on(Arc::clone(&store), block).await;

            let turn = ImportTurn::take(&database).await.unwrap();
            database.import_turns.window.arm();
            let scanned = [block];
            let releasing = release(&database, &scanned);
            let ending = async {
                // The release is held after its count read, with the import
                // running: the import ends before the remember that follows.
                database.import_turns.window.await_entry().await;
                turn.end().await.unwrap();
                database.import_turns.window.let_through();
            };
            let (released, ()) = futures::join!(releasing, ending);
            released.unwrap();

            assert_eq!(mark(&database, block).await, (false, Some(7)));
        },
        WITHIN,
    )
    .expect("the test finished within its deadline");
}

/// A peer's release that scans while an import takes its turn leaves the
/// block the import's and remembers it for the last import to end.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_release_that_finds_an_import_remembers_its_blocks() {
    workers::block_on_timeout(
        async {
            let block = cid(0);
            let store = Arc::new(GatedStore::new());
            let database = pending_on(Arc::clone(&store), block).await;
            store.write.arm(true, false);

            // The scan begins, then an import takes its turn before the
            // write, which then finds an import running.
            let scanned = [block];
            let releasing = release(&database, &scanned);
            let import_begins = async {
                store.write.await_entry().await;
                store.write.arm(false, false);
                let turn = ImportTurn::take(&database).await.unwrap();
                store.write.let_through();
                turn
            };
            let (released, turn) = futures::join!(releasing, import_begins);
            released.unwrap();

            assert_eq!(mark(&database, block).await, (true, Some(7)));

            // The last import to end releases what it kept.
            turn.end().await.unwrap();
            assert_eq!(mark(&database, block).await, (false, Some(7)));
        },
        WITHIN,
    )
    .expect("the test finished within its deadline");
}

/// A peer's release that remembers its block once the last import ended,
/// its write having found that import running, releases it itself: no end
/// is left to take the list, and the block would be stranded.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_release_remembering_as_the_last_import_ends_releases_itself() {
    workers::block_on_timeout(
        async {
            let block = cid(0);
            let store = Arc::new(GatedStore::new());
            let database = pending_on(Arc::clone(&store), block).await;
            store.write.arm(true, false);
            // The release's write is the next: the import's turn is taken
            // after it began, and the end runs once that write returned.
            store.write_next();
            store.after_next();
            store.after.arm(true, false);

            let scanned = [block];
            let releasing = release(&database, &scanned);
            let freeing = async {
                store.write.await_entry().await;
                store.write.arm(false, false);
                let turn = ImportTurn::take(&database).await.unwrap();
                store.write.let_through();
                // The write found that import running and has returned: it
                // waits here while the import ends, taking an empty list.
                store.after.await_entry().await;
                turn.end().await.unwrap();
                store.after.let_through();
            };
            let (released, ()) = futures::join!(releasing, freeing);
            released.unwrap();

            assert_eq!(mark(&database, block).await, (false, Some(7)));
        },
        WITHIN,
    )
    .expect("the test finished within its deadline");
}

/// An import's end whose release write finds another import running puts the
/// block back, and releases it itself once that import has ended: no end is
/// left to take the list, and the block would be stranded.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn an_end_whose_write_is_refused_releases_its_blocks_itself() {
    workers::block_on_timeout(
        async {
            let block = cid(0);
            let store = Arc::new(GatedStore::new());
            let database = pending_on(Arc::clone(&store), block).await;

            // A peer's release remembers the block while the first import
            // runs, and leaves it to that import's end.
            let first = ImportTurn::take(&database).await.unwrap();
            release(&database, &[block]).await.unwrap();

            // The end's write is the next one: it is held before it runs,
            // and held again after it returns, refused.
            store.write.arm(true, false);
            store.write_next();
            store.after_next();
            store.after.arm(true, false);
            let ending = first.end();
            let refusal = async {
                // The end took the block and its write waits: a second
                // import begins, so the write finds it running.
                store.write.await_entry().await;
                store.write.arm(false, false);
                let second = ImportTurn::take(&database).await.unwrap();
                store.write.let_through();
                // The refused write has not yet returned: the second import
                // ends, taking an empty list, before the block goes back.
                store.after.await_entry().await;
                second.end().await.unwrap();
                store.after.let_through();
            };
            let (ended, ()) = futures::join!(ending, refusal);
            ended.unwrap();

            assert_eq!(mark(&database, block).await, (false, Some(7)));
        },
        WITHIN,
    )
    .expect("the test finished within its deadline");
}

/// A block a peer's release remembered while an import held its turn is
/// released by a later import's end, the cancelled one never making one.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_cancelled_turn_leaves_its_blocks_to_the_next_end() {
    workers::block_on_timeout(
        async {
            let block = cid(0);
            let store = Arc::new(GatedStore::new());
            let database = pending_on(Arc::clone(&store), block).await;

            let turn = ImportTurn::take(&database).await.unwrap();
            release(&database, &[block]).await.unwrap();
            // Cancelled: the turn stops counting and releases nothing.
            drop(turn);
            assert_eq!(mark(&database, block).await, (true, Some(7)));

            let next = ImportTurn::take(&database).await.unwrap();
            next.end().await.unwrap();
            assert_eq!(mark(&database, block).await, (false, Some(7)));
        },
        WITHIN,
    )
    .expect("the test finished within its deadline");
}

/// An import whose release fails loses no block it held: the end puts them
/// back, and the next import to end releases them.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_failed_release_keeps_its_blocks_for_the_next_end() {
    workers::block_on_timeout(
        async {
            let block = cid(0);
            let store = Arc::new(GatedStore::new());
            let database = pending_on(Arc::clone(&store), block).await;

            let turn = ImportTurn::take(&database).await.unwrap();
            release(&database, &[block]).await.unwrap();

            // The end's release cannot commit: it fails with `block` still
            // the import's, and the end puts it back.
            store.write.arm(true, true);
            let ending = turn.end();
            let let_it_fail = async {
                store.write.await_entry().await;
                store.write.let_through();
            };
            let (ended, ()) = futures::join!(ending, let_it_fail);
            assert!(ended.is_err(), "the end's release must fail");
            store.write.arm(false, false);
            assert_eq!(mark(&database, block).await, (true, Some(7)));

            // A later import to end releases it, keeping its time.
            let next = ImportTurn::take(&database).await.unwrap();
            next.end().await.unwrap();
            assert_eq!(mark(&database, block).await, (false, Some(7)));
        },
        WITHIN,
    )
    .expect("the test finished within its deadline");
}

/// An end cancelled while its release waits puts the blocks back: the next
/// import to end releases them.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn an_end_cancelled_mid_release_keeps_its_blocks() {
    workers::block_on_timeout(
        async {
            let block = cid(0);
            let store = Arc::new(GatedStore::new());
            let database = pending_on(Arc::clone(&store), block).await;

            let turn = ImportTurn::take(&database).await.unwrap();
            release(&database, &[block]).await.unwrap();
            store.write.arm(true, false);

            // Dropped once its release waits at the gate, before it ends.
            let ending = turn.end();
            let at_gate = async { store.write.await_entry().await };
            let _ = futures::future::select(std::pin::pin!(ending), std::pin::pin!(at_gate)).await;
            store.write.arm(false, false);
            assert_eq!(mark(&database, block).await, (true, Some(7)));

            // The next import to end releases it.
            let next = ImportTurn::take(&database).await.unwrap();
            next.end().await.unwrap();
            assert_eq!(mark(&database, block).await, (false, Some(7)));
        },
        WITHIN,
    )
    .expect("the test finished within its deadline");
}

/// A store over an in-memory one whose transactions wait where a test arms
/// it, until the test lets them through, and fail instead where armed to:
/// an import or a release interrupted inside a transaction.
struct GatedStore {
    inner: RegolithStore,
    writes: AtomicUsize,
    /// Before the write runs.
    write: Gate,
    /// After the write returns, before its caller sees it, for the write
    /// whose ordinal is `after_at` (`0` arms it for none).
    after: Gate,
    after_at: AtomicUsize,
    /// Before the write runs, for the write whose ordinal is `write_at`
    /// (`0` arms `write` for every one).
    write_at: AtomicUsize,
}

impl GatedStore {
    fn new() -> Self {
        Self {
            inner: RegolithStore::in_memory().unwrap(),
            writes: AtomicUsize::new(0),
            write: Gate::new(),
            after: Gate::new(),
            after_at: AtomicUsize::new(0),
            write_at: AtomicUsize::new(0),
        }
    }

    /// Holds the next write after it returns, before its caller sees it.
    fn after_next(&self) {
        let next = self.writes.load(Ordering::Acquire) + 1;
        self.after_at.store(next, Ordering::Release);
    }

    /// Holds the next write before it runs, and only that one.
    fn write_next(&self) {
        let next = self.writes.load(Ordering::Acquire) + 1;
        self.write_at.store(next, Ordering::Release);
    }
}

/// A gate a store's transactions wait at, once armed.
struct Gate {
    armed: AtomicBool,
    fails: AtomicBool,
    entered: Event,
    proceed: Event,
}

impl Gate {
    fn new() -> Self {
        Self {
            armed: AtomicBool::new(false),
            fails: AtomicBool::new(false),
            entered: Event::new(),
            proceed: Event::new(),
        }
    }

    /// Every transaction reaching this gate waits here, then goes through,
    /// or fails when `fails`.
    fn arm(&self, armed: bool, fails: bool) {
        self.fails.store(fails, Ordering::Release);
        self.armed.store(armed, Ordering::Release);
    }

    /// Lets the transactions waiting here go through.
    fn let_through(&self) {
        self.proceed.set();
    }

    /// Waits until a transaction waits here.
    async fn await_entry(&self) {
        self.entered.wait().await;
    }

    /// Waits here when armed; fails when armed to fail.
    async fn pass(&self) -> storage::corekv::Result<()> {
        if !self.armed.load(Ordering::Acquire) {
            return Ok(());
        }
        self.entered.set();
        self.proceed.wait().await;
        match self.fails.load(Ordering::Acquire) {
            true => Err(storage::corekv::Error::DBClosed),
            false => Ok(()),
        }
    }
}

impl storage::corekv::private::Sealed for GatedStore {}

#[async_trait]
impl storage::corekv::Store for GatedStore {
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
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: storage::corekv::RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<storage::corekv::RetryAttemptValue, storage::corekv::RetryAttemptError>
    {
        let nth = self.writes.fetch_add(1, Ordering::AcqRel) + 1;
        let write_at = self.write_at.load(Ordering::Acquire);
        if write_at == 0 || write_at == nth {
            self.write.pass().await?;
        }
        let value = self.inner.transact_retry(options, attempt).await;
        if self.after_at.load(Ordering::Acquire) == nth {
            let value = value?;
            self.after.pass().await?;
            return Ok(value);
        }
        value
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}
