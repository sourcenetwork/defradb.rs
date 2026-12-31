//! Compacting the store between its writes.
//!
//! The engine's own compaction picks levels by their size and file count and
//! has no trigger for space amplification: a store a node has written, and
//! rewritten (every DiskANN merge rewrites graph records), keeps the
//! superseded versions on disk until a level happens to fill. A full
//! compaction drops them. This module runs one in [`slices`] a caller
//! can stop between, one at a time, and says when one is worth running.

mod slices;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use regolith::sync::Notify;
use regolith::{Db, Range, Ticker};
use telemetry::StorageEvent;

use super::slots::TxnSlot;
use super::store::RegolithStore;
use crate::corekv::{Error, Result};
use slices::Slice;

/// What fraction of the table bytes must have been written since the last
/// compaction began for another to be due. A full compaction rewrites the
/// whole store, so a store that has barely changed since the last one is left
/// alone: each compaction costs one rewrite of the store and, at this
/// fraction, pays for it with at least a quarter of the store's size in
/// writes.
const WRITTEN_FRACTION: u64 = 4;

/// How a compaction in slices ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compaction {
    /// Every slice was compacted.
    Completed,
    /// The caller stopped it between two slices.
    Interrupted,
    /// Another compaction of this store is running; this one did nothing.
    Running,
}

/// Asked before each slice of a compaction: `false` stops it there.
pub trait Resume: FnMut() -> bool {}

impl<F> Resume for F where F: FnMut() -> bool {}

/// Asked of the compaction counts each time they change: `true` ends the wait.
pub trait CountsReached: FnMut(CompactionCounts) -> bool {}

impl<F> CountsReached for F where F: FnMut(CompactionCounts) -> bool {}

/// What the store has compacted since it opened, as the compaction policy
/// reads it. Every counter only grows.
#[derive(Default)]
pub(super) struct CompactionState {
    /// Whether a compaction in slices runs, or one of its jobs is still
    /// running on a thread of its own.
    running: AtomicBool,
    /// The bytes the store had written when the last compaction began.
    written_at_last: AtomicU64,
    /// Whether a compaction has completed since the store opened.
    compacted: AtomicBool,
    started: AtomicU64,
    completed: AtomicU64,
    interrupted: AtomicU64,
    /// Told when a counter moves or the claim ends.
    changed: Notify,
    /// Where tests hold the threads of the next jobs, one each, once a thread
    /// has reported its result and before it ends.
    #[cfg(test)]
    job_ends: regolith::sync::SegQueue<Hold>,
}

/// How long a test waits for a thread before it gives up.
#[cfg(test)]
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

/// Where a test holds a thread: the thread says it arrived, and stays until
/// the test sends it on, drops its sender, or [`DEADLINE`] passes.
#[cfg(test)]
struct Hold {
    entered: std::sync::mpsc::Sender<()>,
    gate: std::sync::mpsc::Receiver<()>,
}

#[cfg(test)]
impl Hold {
    fn wait(self) {
        let _ = self.entered.send(());
        let _ = self.gate.recv_timeout(DEADLINE);
    }
}

/// How many compactions in slices a store has begun and ended since it opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactionCounts {
    pub started: u64,
    pub completed: u64,
    pub interrupted: u64,
}

/// A view of a store's compaction counts that does not keep the store open:
/// it outlives the store and its directory lock.
#[derive(Clone)]
pub struct CompactionWatch(Arc<CompactionState>);

impl CompactionWatch {
    /// The compactions in slices the store has begun and ended.
    pub fn counts(&self) -> CompactionCounts {
        CompactionCounts {
            started: self.0.started.load(Ordering::Acquire),
            completed: self.0.completed.load(Ordering::Acquire),
            interrupted: self.0.interrupted.load(Ordering::Acquire),
        }
    }

    /// Waits until the counts satisfy `until`, and returns them. It waits as
    /// long as that takes: a caller that must not wait forever bounds it with
    /// a deadline.
    pub async fn until<F>(&self, mut until: F) -> CompactionCounts
    where
        F: CountsReached,
    {
        loop {
            // Taken before the counts are read, so a change between the two
            // still wakes it.
            let changed = self.0.changed.notified();
            let counts = self.counts();
            if until(counts) {
                return counts;
            }
            changed.await;
        }
    }

    /// Waits until no compaction, and no job a dropped compaction left
    /// running, holds the store's claim. It waits as long as that takes: a
    /// caller that must not wait forever bounds it with a deadline.
    pub async fn until_free(&self) {
        loop {
            // Taken before the claim is read, so the claim ending between the
            // two still wakes it.
            let changed = self.0.changed.notified();
            if !self.0.running.load(Ordering::Acquire) {
                return;
            }
            changed.await;
        }
    }
}

/// A compaction's hold on the store: one at a time. The engine cannot take a
/// job back once it runs, so the hold is shared by the compaction and by
/// each job's thread, and ends when the last of them is gone: a compaction
/// dropped in the middle of a slice does not free the store for another
/// until that slice has finished.
struct Claim(Arc<CompactionState>);

impl Claim {
    fn take(state: &Arc<CompactionState>) -> Option<Arc<Self>> {
        if state.running.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(Arc::new(Self(Arc::clone(state))))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::Release);
        self.0.changed.notify_waiters();
    }
}

/// Counts how a compaction that began ended. A compaction that ends without
/// saying so, because the future running it was dropped or a slice failed,
/// counts as interrupted.
struct Attempt<'a> {
    state: &'a CompactionState,
    ended: bool,
}

impl<'a> Attempt<'a> {
    fn begin(state: &'a CompactionState) -> Self {
        telemetry::record_storage_event(StorageEvent::StoreCompactionStarted, 0);
        state.started.fetch_add(1, Ordering::Release);
        state.changed.notify_waiters();
        Self {
            state,
            ended: false,
        }
    }

    fn complete(mut self, freed: u64) {
        self.ended = true;
        telemetry::record_storage_event(StorageEvent::StoreCompactionCompleted, freed);
        self.state.completed.fetch_add(1, Ordering::Release);
        self.state.changed.notify_waiters();
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if !self.ended {
            telemetry::record_storage_event(StorageEvent::StoreCompactionInterrupted, 0);
            self.state.interrupted.fetch_add(1, Ordering::Release);
            self.state.changed.notify_waiters();
        }
    }
}

/// Work that blocks on the engine, run on a thread of its own.
trait OffWorker: Send + 'static {
    type Output: Send + 'static;

    fn run(self, db: &Db) -> Self::Output;
}

/// Cuts the keyspace into slices of about `target` table bytes.
struct Plan {
    target: u64,
}

impl OffWorker for Plan {
    type Output = Vec<Slice>;

    fn run(self, db: &Db) -> Vec<Slice> {
        slices::plan(&TableKeys(db), self.target)
    }
}

/// Slices someone else cut: a compaction of exactly these.
#[cfg(test)]
struct Given(Vec<Slice>);

#[cfg(test)]
impl OffWorker for Given {
    type Output = Vec<Slice>;

    fn run(self, _: &Db) -> Vec<Slice> {
        self.0
    }
}

/// Compacts the keys in `[start, end)`.
struct CompactRange {
    start: Option<Vec<u8>>,
    end: Option<Vec<u8>>,
}

impl OffWorker for CompactRange {
    type Output = Result<()>;

    fn run(self, db: &Db) -> Result<()> {
        db.compact_range(self.start.as_deref(), self.end.as_deref())
            .wait()
            .map_err(Error::from)
    }
}

/// What the plan reads of an engine: the sizes its tables report and the keys
/// its iterators find. A key probe that fails finds nothing, which leaves the
/// range it probed one slice.
struct TableKeys<'a>(&'a Db);

impl slices::Keyspace for TableKeys<'_> {
    fn size(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> u64 {
        // The keyspace's end is asked of as a key no store writes: 64 bytes
        // of 0xff is past every key the families lay out.
        const KEYSPACE_END: [u8; 64] = [u8::MAX; 64];
        let range = Range::new(start.unwrap_or(&[]), end.unwrap_or(&KEYSPACE_END));
        self.0.get_approximate_sizes(&[range])[0]
    }

    fn first_key(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> Option<Vec<u8>> {
        let mut keys = self.0.iter();
        match start {
            Some(start) => keys.seek(start),
            None => keys.seek_to_first(),
        }
        keys.key()
            .filter(|key| end.is_none_or(|end| *key < end))
            .map(<[u8]>::to_vec)
    }

    fn last_key(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> Option<Vec<u8>> {
        let mut keys = self.0.iter();
        match end {
            Some(end) => {
                keys.seek_for_prev(end);
                if keys.key() == Some(end) {
                    keys.prev();
                }
            }
            None => keys.seek_to_last(),
        }
        keys.key()
            .filter(|key| start.is_none_or(|start| *key >= start))
            .map(<[u8]>::to_vec)
    }
}

impl RegolithStore {
    /// How many writes (puts, deletes, merges and range deletes) have
    /// committed since the store opened. It moves on every committed write
    /// and on nothing else, not on a read, a flush or a compaction: a caller
    /// that sees it unchanged knows no write landed meanwhile.
    pub fn committed_writes(&self) -> u64 {
        [
            Ticker::KeysWritten,
            Ticker::KeysDeleted,
            Ticker::MergesWritten,
            Ticker::RangeDeletesWritten,
        ]
        .into_iter()
        .map(|ticker| self.ticker(ticker))
        .sum()
    }

    /// The compactions in slices this store has begun and ended, as a view
    /// that does not keep the store open.
    pub fn compaction_watch(&self) -> CompactionWatch {
        CompactionWatch(Arc::clone(&self.inner.compaction))
    }

    /// The compactions in slices this store has begun and ended.
    pub fn compaction_counts(&self) -> CompactionCounts {
        self.compaction_watch().counts()
    }

    /// Whether the engine runs a compaction worker of its own: an on-disk
    /// store does, and an in-memory one has no thread to start it on.
    pub fn has_compaction_worker(&self) -> bool {
        self.inner.options.engine.get_max_background_compactions() > 0
    }

    /// Whether a compaction is worth its rewrite of the store: the store runs
    /// the engine's compaction worker, which a compaction in slices needs so
    /// that no thread of the node's does the work, and the store has not
    /// compacted since it opened (what an earlier run left is not known, and
    /// a store that is already compact compacts in microseconds) or has been
    /// written, since the last compaction began, with at least a
    /// `WRITTEN_FRACTION`th of its table bytes: the most superseded data
    /// those writes can have left behind. Writes that are still in the
    /// memtable count, and so do writes that landed while that compaction ran.
    pub fn compaction_due(&self) -> bool {
        if !self.has_compaction_worker() {
            return false;
        }
        if !self.inner.compaction.compacted.load(Ordering::Acquire) {
            return true;
        }
        let written = self.written_bytes().saturating_sub(
            self.inner
                .compaction
                .written_at_last
                .load(Ordering::Acquire),
        );
        written > 0 && written >= self.table_bytes() / WRITTEN_FRACTION
    }

    /// Compacts every slice of the keyspace in key order, one at a time, and
    /// asks `resume` before each: false stops it there, with the slices done
    /// so far kept. Dropping the returned future stops it too, and then only
    /// the slice in flight still finishes, on a thread of its own, and no
    /// other compaction begins before it has.
    ///
    /// The slices are cut from the store's keys on that thread, so the
    /// caller's does no I/O for it. Only one compaction of a store runs at a
    /// time: a call while another runs returns [`Compaction::Running`] at
    /// once.
    pub async fn compact_in_slices<R>(&self, resume: R) -> Result<Compaction>
    where
        R: Resume,
    {
        self.compact_by(
            Plan {
                target: slices::SLICE_BYTES,
            },
            resume,
        )
        .await
    }

    /// [`Self::compact_in_slices`] over the slices `plan` cuts.
    async fn compact_by<P, R>(&self, plan: P, mut resume: R) -> Result<Compaction>
    where
        P: OffWorker<Output = Vec<Slice>>,
        R: Resume,
    {
        self.ensure_open()?;
        let Some(claim) = Claim::take(&self.inner.compaction) else {
            return Ok(Compaction::Running);
        };
        let state = &*self.inner.compaction;
        let tables_before = self.table_bytes();
        // Read before the first slice: what is written from here on, the
        // slices may have missed, and the next compaction answers for it.
        let written_at_start = self.written_bytes();
        let attempt = Attempt::begin(state);
        for slice in self.run_off_worker(Arc::clone(&claim), plan).await? {
            if !resume() {
                return Ok(Compaction::Interrupted);
            }
            let compacted = CompactRange {
                start: slice.start,
                end: slice.end,
            };
            self.run_off_worker(Arc::clone(&claim), compacted).await??;
        }
        state
            .written_at_last
            .store(written_at_start, Ordering::Release);
        state.compacted.store(true, Ordering::Release);
        attempt.complete(tables_before.saturating_sub(self.table_bytes()));
        Ok(Compaction::Completed)
    }

    /// Runs `work` on a thread of its own and waits for it. The thread keeps
    /// a handle on the engine, `keep`, and a slot of the store until the work
    /// ends, however the caller's wait did: closing the store waits for the
    /// slot. It lets them go in that order, on a panic too, and tells the
    /// caller last, so a closed store is held open by no thread of this and
    /// its directory opens again at once.
    ///
    /// The engine completes the ticket of a compaction on the queue of the
    /// thread that asked. A caller that is not a pool worker has no queue the
    /// engine can be told of: the queue it borrowed may not be the one the
    /// thread's binding names, and the ticket then lands on a queue nobody
    /// polls. A thread that holds no queue asks instead, and blocks on the
    /// ticket, which the engine's own thread completes. Dropping the ticket
    /// cancels nothing, so a caller that stops waiting leaves the job running;
    /// `keep` is what says so.
    async fn run_off_worker<K, W>(&self, keep: K, work: W) -> Result<W::Output>
    where
        K: Send + 'static,
        W: OffWorker,
    {
        let slot: TxnSlot = self.inner.slots.enter()?;
        let db = Arc::clone(&self.inner.db);
        #[cfg(test)]
        let end = self.inner.compaction.job_ends.pop();
        let (done, output) = futures::channel::oneshot::channel();
        std::thread::Builder::new()
            .name("store-compaction".into())
            .spawn(move || {
                // Locals drop in reverse order on a panic.
                let report = done;
                let held_slot = slot;
                let held = keep;
                let engine = db;
                let result = work.run(engine.db());
                drop(engine);
                drop(held);
                drop(held_slot);
                let _ = report.send(result);
                #[cfg(test)]
                if let Some(end) = end {
                    end.wait();
                }
            })
            .map_err(|error| {
                Error::Backend(format!("cannot start a compaction thread: {error}"))
            })?;
        output
            .await
            .map_err(|_| Error::Backend("the compaction thread ended without a result".into()))
    }

    /// Compacts `[start, end)` where the caller is not a pool worker.
    pub(super) async fn compact_off_worker(
        &self,
        start: Option<&[u8]>,
        end: Option<&[u8]>,
    ) -> Result<()> {
        let work = CompactRange {
            start: start.map(<[u8]>::to_vec),
            end: end.map(<[u8]>::to_vec),
        };
        self.run_off_worker((), work).await?
    }

    /// Bytes of keys, values and operands the engine has logged for the
    /// writes that committed since it opened, in a memtable or not.
    fn written_bytes(&self) -> u64 {
        self.ticker(Ticker::WalBytesWritten)
    }

    fn table_bytes(&self) -> u64 {
        self.int_property("regolith.total-sst-files-size")
            .unwrap_or(0)
    }

    fn ticker(&self, ticker: Ticker) -> u64 {
        self.inner
            .db
            .db()
            .statistics()
            .map_or(0, |statistics| statistics.get_ticker(ticker))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corekv::{Reader, Store, Writer};
    use futures::executor::block_on as poll_once;

    fn slices(cuts: &[&[u8]]) -> Vec<Slice> {
        let mut bounds = vec![None];
        bounds.extend(cuts.iter().map(|cut| Some(cut.to_vec())));
        bounds.push(None);
        bounds
            .windows(2)
            .map(|pair| Slice {
                start: pair[0].clone(),
                end: pair[1].clone(),
            })
            .collect()
    }

    async fn write(store: &RegolithStore, key: &[u8], value: &[u8]) {
        let mut txn = store.new_txn(false).await.unwrap();
        txn.set(key, value).await.unwrap();
        txn.commit().await.unwrap();
    }

    async fn on_disk() -> (tempfile::TempDir, RegolithStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = RegolithStore::open(dir.path()).unwrap();
        for (index, key) in [b"a".as_slice(), b"m", b"z"].into_iter().enumerate() {
            write(&store, key, &[index as u8]).await;
        }
        (dir, store)
    }

    #[test]
    fn a_resume_that_declines_stops_between_slices_and_keeps_the_data() {
        workers::block_on(async {
            let (_dir, store) = on_disk().await;
            let mut asked = 0;
            let outcome = store
                .compact_by(Given(slices(&[b"f", b"s"])), || {
                    asked += 1;
                    asked < 2
                })
                .await
                .unwrap();
            assert_eq!(outcome, Compaction::Interrupted);
            assert_eq!(
                asked, 2,
                "asked before each slice, and stopped at the second"
            );
            let counts = store.compaction_counts();
            assert_eq!(
                (counts.started, counts.completed, counts.interrupted),
                (1, 0, 1)
            );
            let reader = store.new_txn(true).await.unwrap();
            for (index, key) in [b"a".as_slice(), b"m", b"z"].into_iter().enumerate() {
                assert_eq!(
                    reader.get(key).await.unwrap().unwrap().as_ref(),
                    [index as u8]
                );
            }
        })
        .unwrap();
    }

    #[test]
    fn an_interrupted_compaction_leaves_the_store_due_and_a_completed_one_does_not() {
        workers::block_on(async {
            let (_dir, store) = on_disk().await;
            assert!(
                store.compaction_due(),
                "a store that has not compacted since it opened"
            );
            store
                .compact_by(Given(slices(&[b"f"])), || false)
                .await
                .unwrap();
            assert!(
                store.compaction_due(),
                "an interrupted compaction is not a compaction"
            );
            let outcome = store
                .compact_by(Given(slices(&[b"f", b"s"])), || true)
                .await
                .unwrap();
            assert_eq!(outcome, Compaction::Completed);
            assert!(!store.compaction_due(), "nothing was written since");
            write(&store, b"b", b"1").await;
            assert!(
                !store.compaction_due(),
                "a write is not a quarter of the store"
            );
        })
        .unwrap();
    }

    /// A value of `len` bytes no table holds yet, written into the memtable.
    async fn write_bulk(store: &RegolithStore, key: &[u8], len: usize) {
        write(store, key, &vec![7u8; len]).await;
    }

    #[test]
    fn a_store_written_a_quarter_of_its_size_since_its_last_compaction_is_due_again() {
        workers::block_on(async {
            let (_dir, store) = on_disk().await;
            write_bulk(&store, b"b", 64 << 10).await;
            assert_eq!(
                store.compact_in_slices(|| true).await.unwrap(),
                Compaction::Completed
            );
            assert!(!store.compaction_due());
            // Still in the memtable: no flush has made it a table.
            write_bulk(&store, b"b", 2 * store.table_bytes() as usize).await;
            assert!(store.compaction_due(), "writes in the memtable count");
            assert_eq!(
                store.compact_in_slices(|| true).await.unwrap(),
                Compaction::Completed
            );
            assert_eq!(store.compaction_counts().completed, 2);
            assert!(!store.compaction_due());
        })
        .unwrap();
    }

    #[test]
    fn writes_that_land_while_a_compaction_runs_leave_the_store_due() {
        workers::block_on(async {
            let (_dir, store) = on_disk().await;
            write_bulk(&store, b"b", 64 << 10).await;
            let mut asked = 0;
            let outcome = store
                .compact_by(Given(slices(&[b"f", b"s"])), || {
                    asked += 1;
                    if asked == 3 {
                        // Between the second slice and the last.
                        poll_once(write_bulk(&store, b"t", 1 << 20));
                    }
                    true
                })
                .await
                .unwrap();
            assert_eq!(outcome, Compaction::Completed);
            assert!(
                store.compaction_due(),
                "the write came after the compaction began"
            );
        })
        .unwrap();
    }

    #[test]
    fn a_second_compaction_while_one_runs_does_nothing() {
        workers::block_on(async {
            let (_dir, store) = on_disk().await;
            let mut nested = None;
            let outcome = store
                .compact_by(Given(slices(&[b"m"])), || {
                    nested = Some(poll_once(store.compact_in_slices(|| true)).unwrap());
                    true
                })
                .await
                .unwrap();
            assert_eq!(outcome, Compaction::Completed);
            assert_eq!(nested, Some(Compaction::Running));
            assert_eq!(store.compaction_counts().started, 1);
            let after = store.compact_in_slices(|| true).await.unwrap();
            assert_eq!(
                after,
                Compaction::Completed,
                "the claim ended with the first"
            );
        })
        .unwrap();
    }

    /// A job that holds its thread until it is released, to stand for a slice
    /// the engine is still working on.
    impl OffWorker for Hold {
        type Output = Vec<Slice>;

        fn run(self, _: &Db) -> Vec<Slice> {
            self.wait();
            Vec::new()
        }
    }

    /// The hold, what tells that a thread is in it, and what lets it go.
    fn hold() -> (
        Hold,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (entered, running) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel();
        (Hold { entered, gate }, running, release)
    }

    /// Waits, under [`DEADLINE`], for the store's compaction claim to end.
    async fn claim_ends(store: &RegolithStore) {
        let state = Arc::clone(&store.inner.compaction);
        workers::timeout(DEADLINE, async {
            loop {
                let changed = state.changed.notified();
                if !state.running.load(Ordering::Acquire) {
                    return;
                }
                changed.await;
            }
        })
        .await
        .expect("the claim ended");
    }

    /// Runs `compaction` to its first wait, and until its job is running.
    fn start_and_drop<F>(compaction: F, running: &std::sync::mpsc::Receiver<()>)
    where
        F: std::future::Future,
    {
        use futures::FutureExt;
        futures::pin_mut!(compaction);
        assert!(
            compaction.as_mut().now_or_never().is_none(),
            "the job has not ended"
        );
        running.recv_timeout(DEADLINE).expect("the job started");
    }

    /// A compaction dropped while the engine works on a job leaves that job
    /// running on its thread. The store stays claimed until it ends, so no
    /// second compaction runs beside it, and the dropped one counts as
    /// interrupted.
    #[test]
    fn a_compaction_dropped_mid_job_keeps_the_store_claimed_until_the_job_ends() {
        workers::block_on(async {
            let (_dir, store) = on_disk().await;
            let (job, running, release) = hold();
            start_and_drop(store.compact_by(job, || true), &running);
            assert_eq!(store.compaction_counts().interrupted, 1);
            assert_eq!(
                store.compact_in_slices(|| true).await.unwrap(),
                Compaction::Running,
                "the dropped compaction's job still runs"
            );
            release.send(()).unwrap();
            claim_ends(&store).await;
            assert_eq!(
                store.compact_in_slices(|| true).await.unwrap(),
                Compaction::Completed
            );
        })
        .unwrap();
    }

    /// Closing the store waits for a job a dropped compaction left running:
    /// the engine is not closed under it.
    #[test]
    fn closing_waits_for_the_job_a_dropped_compaction_left_running() {
        use futures::FutureExt;
        workers::block_on(async {
            let (_dir, store) = on_disk().await;
            let (job, running, release) = hold();
            start_and_drop(store.compact_by(job, || true), &running);
            let close = store.close();
            futures::pin_mut!(close);
            assert!(
                close.as_mut().now_or_never().is_none(),
                "the store closed under a running job"
            );
            release.send(()).unwrap();
            close.await.unwrap();
            assert!(matches!(
                store.compact_in_slices(|| true).await,
                Err(Error::DBClosed)
            ));
        })
        .unwrap();
    }

    /// A job's thread can outlive the compaction that started it: it holds
    /// nothing of the engine by then, so the store, once closed and dropped,
    /// opens again while the thread is still there.
    #[test]
    #[mantra_macros::req_test("defra.storage.compaction.close")]
    fn a_closed_store_opens_again_while_a_compaction_thread_is_still_there() {
        workers::block_on(async {
            let (dir, store) = on_disk().await;
            let (end, arrived, release) = hold();
            store.inner.compaction.job_ends.push(end);
            assert_eq!(
                store.compact_in_slices(|| true).await.unwrap(),
                Compaction::Completed
            );
            arrived
                .recv_timeout(DEADLINE)
                .expect("the job's thread reached its end");
            store.close().await.unwrap();
            drop(store);
            let reopened = RegolithStore::open(dir.path()).map(drop);
            release.send(()).expect("the thread is still held");
            reopened.expect("the closed store's directory is free");
        })
        .unwrap();
    }

    /// The same with nothing held, however the jobs' threads are scheduled: a
    /// store compacted, closed and dropped opens again at once.
    #[test]
    #[mantra_macros::req_test("defra.storage.compaction.close")]
    fn a_store_compacted_and_closed_opens_again_at_once_round_after_round() {
        const ROUNDS: u32 = 30;
        workers::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            for round in 0..=ROUNDS {
                let store = RegolithStore::open(dir.path())
                    .unwrap_or_else(|error| panic!("round {round}: {error}"));
                write(&store, b"a", &round.to_be_bytes()).await;
                assert_eq!(
                    store.compact_in_slices(|| true).await.unwrap(),
                    Compaction::Completed
                );
                store.close().await.unwrap();
            }
        })
        .unwrap();
    }

    /// A job that panics, as a slice whose engine call did would.
    struct Panics;

    impl OffWorker for Panics {
        type Output = Vec<Slice>;

        fn run(self, _: &Db) -> Vec<Slice> {
            panic!("a job that panics, as its test asks");
        }
    }

    /// A job's thread that unwinds ends in the order of one that returns: by
    /// the time the caller hears of it, the claim is free, and the store
    /// compacts, closes and opens again.
    #[test]
    #[mantra_macros::req_test("defra.storage.compaction.close")]
    fn a_job_that_panics_leaves_the_store_to_compact_close_and_open_again() {
        workers::block_on(async {
            let (dir, store) = on_disk().await;
            let failed = store.compact_by(Panics, || true).await;
            assert!(
                matches!(&failed, Err(Error::Backend(message)) if message.contains("without a result")),
                "{failed:?}"
            );
            assert_eq!(store.compaction_counts().interrupted, 1);
            assert_eq!(
                store.compact_in_slices(|| true).await.unwrap(),
                Compaction::Completed,
                "the claim ended with the job"
            );
            store.close().await.unwrap();
            drop(store);
            RegolithStore::open(dir.path()).expect("the closed store's directory is free");
        })
        .unwrap();
    }

    /// Kept by a job's thread, which it holds where it lets go of it.
    struct AtKeep(Option<Hold>);

    impl Drop for AtKeep {
        fn drop(&mut self) {
            if let Some(hold) = self.0.take() {
                hold.wait();
            }
        }
    }

    /// Runs `work` and stops its thread between the engine and the slot: the
    /// engine is gone there, and a close still waits.
    async fn held_between_engine_and_slot<W>(case: &str, work: W) -> Result<W::Output>
    where
        W: OffWorker,
    {
        use futures::FutureExt;
        let (dir, store) = on_disk().await;
        let handles = Arc::strong_count(&store.inner.db);
        let (at_keep, arrived, release) = hold();
        let mut job = Box::pin(store.run_off_worker(AtKeep(Some(at_keep)), work));
        assert!(job.as_mut().now_or_never().is_none());
        arrived
            .recv_timeout(DEADLINE)
            .expect("the job's thread reached `keep`");
        assert_eq!(
            Arc::strong_count(&store.inner.db),
            handles,
            "{case}: the thread still holds the engine"
        );
        let mut close = store.close();
        assert!(
            close.as_mut().now_or_never().is_none(),
            "{case}: the slot went back first"
        );
        release.send(()).unwrap();
        close.await.unwrap();
        let outcome = job.await;
        drop(store);
        RegolithStore::open(dir.path()).expect("the closed store's directory is free");
        outcome
    }

    #[test]
    #[mantra_macros::req_test("defra.storage.compaction.close")]
    fn a_compaction_thread_lets_go_of_the_engine_before_its_slot() {
        workers::block_on(async {
            held_between_engine_and_slot("returned", Given(Vec::new()))
                .await
                .unwrap();
            let panicked = held_between_engine_and_slot("panicked", Panics).await;
            assert!(matches!(panicked, Err(Error::Backend(_))), "{panicked:?}");
        })
        .unwrap();
    }

    /// A store whose keys all share a prefix of seventy bytes, as the
    /// documents of one collection do, is cut inside it: into slices of about
    /// the target, which tile the keyspace, and which compact one by one.
    #[test]
    fn a_store_of_one_big_family_is_cut_inside_it_and_compacted_slice_by_slice() {
        use crate::corekv::Store;
        const TARGET: u64 = 256 << 10;
        workers::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let store = RegolithStore::open(dir.path()).unwrap();
            let prefix = [b"d/d/".as_slice(), &[b'x'; 66]].concat();
            let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
            let mut keys = Vec::new();
            for batch in 0..15u32 {
                let mut txn = store.new_txn(false).await.unwrap();
                for n in 0..100u32 {
                    let key = [prefix.as_slice(), &(batch * 100 + n).to_be_bytes()].concat();
                    // Bytes the tables cannot compress.
                    let value: Vec<u8> = (0..4096)
                        .map(|_| {
                            seed ^= seed << 13;
                            seed ^= seed >> 7;
                            seed ^= seed << 17;
                            seed as u8
                        })
                        .collect();
                    txn.set(&key, &value).await.unwrap();
                    keys.push(key);
                }
                txn.commit().await.unwrap();
            }
            store.compact().await.unwrap();
            let planned = store
                .run_off_worker((), Plan { target: TARGET })
                .await
                .unwrap();
            assert!(planned.len() >= 12, "{} slices", planned.len());
            assert_eq!(planned.first().unwrap().start, None);
            assert_eq!(planned.last().unwrap().end, None);
            for pair in planned.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
            }
            for key in &keys {
                let covering = planned
                    .iter()
                    .filter(|s| {
                        s.start
                            .as_deref()
                            .is_none_or(|start| key.as_slice() >= start)
                            && s.end.as_deref().is_none_or(|end| key.as_slice() < end)
                    })
                    .count();
                assert_eq!(covering, 1);
            }
            let db = store.inner.db.db();
            for slice in &planned {
                let range = Range::new(
                    slice.start.as_deref().unwrap_or(&[]),
                    slice.end.as_deref().unwrap_or(&[u8::MAX; 64]),
                );
                let size = db.get_approximate_sizes(&[range])[0];
                assert!(size <= 2 * TARGET, "{size} bytes in {slice:?}");
            }
            let mut slices_taken = 0;
            let outcome = store
                .compact_by(Plan { target: TARGET }, || {
                    slices_taken += 1;
                    true
                })
                .await
                .unwrap();
            assert_eq!(outcome, Compaction::Completed);
            assert!(slices_taken >= 12, "{slices_taken} slices compacted");
        })
        .unwrap();
    }

    #[test]
    fn an_in_memory_store_is_never_due() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            write(&store, b"a", b"1").await;
            assert!(!store.has_compaction_worker());
            assert!(!store.compaction_due());
        })
        .unwrap();
    }

    #[test]
    fn committed_writes_move_on_every_kind_of_commit_and_on_nothing_else() {
        use crate::merge::counter_i64;
        workers::block_on(async {
            let (_dir, store) = on_disk().await;
            let before = store.committed_writes();
            assert_eq!(before, 3);

            let reader = store.new_txn(true).await.unwrap();
            reader.get(b"a").await.unwrap();
            reader.discard();
            let mut abandoned = store.new_txn(false).await.unwrap();
            abandoned.set(b"x", b"1").await.unwrap();
            abandoned.merge(b"counter", &counter_i64(1)).await.unwrap();
            abandoned.discard();
            store.compact().await.unwrap();
            assert_eq!(
                store.committed_writes(),
                before,
                "reads, discarded transactions and compaction write nothing"
            );

            let mut txn = store.new_txn(false).await.unwrap();
            txn.merge(b"counter", &counter_i64(1)).await.unwrap();
            txn.commit().await.unwrap();
            assert_eq!(store.committed_writes(), before + 1, "a merge is a write");

            let mut txn = store.new_txn(false).await.unwrap();
            txn.delete(b"a").await.unwrap();
            txn.commit().await.unwrap();
            assert_eq!(store.committed_writes(), before + 2, "a delete is a write");

            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(b"p", b"1").await.unwrap();
            txn.set(b"q", b"2").await.unwrap();
            txn.commit().await.unwrap();
            assert!(store.committed_writes() > before + 2, "a commit is a write");
        })
        .unwrap();
    }

    /// Compacting from a thread that is not a pool worker, after other
    /// threads kept their queues in an order that leaves the thread's own
    /// binding pointing at a queue other than the one it borrows next.
    #[test]
    fn a_compaction_off_a_worker_ends_whatever_queues_the_threads_kept() {
        use std::sync::mpsc::channel;
        let dir = tempfile::tempdir().unwrap();
        let store = RegolithStore::open(dir.path()).unwrap();
        let db = Arc::clone(&store.inner.db);
        let (opened_1, first_open) = channel();
        let (kept_2, second_kept) = channel();
        let (go, wait_for_2) = channel::<()>();
        let (compacted, result) = channel();
        let (io, io_for_2) = (store.clone(), store.clone());
        let (db_1, db_2) = (Arc::clone(&db), Arc::clone(&db));
        // Thread 1 opens a queue, waits for thread 2 to open and keep its
        // own, keeps its queue second, and compacts: the queue it takes is
        // thread 2's, and its binding names its own.
        let one = std::thread::spawn(move || {
            let queue_1 = io.inner.io.own_queue(&db_1);
            opened_1.send(()).unwrap();
            second_kept.recv().unwrap();
            io.inner.io.keep_queue(queue_1);
            go.send(()).unwrap();
            let outcome = workers::block_on(async { io.compact().await });
            compacted.send(outcome).unwrap();
        });
        let two = std::thread::spawn(move || {
            first_open.recv().unwrap();
            let queue_2 = io_for_2.inner.io.own_queue(&db_2);
            io_for_2.inner.io.keep_queue(queue_2);
            kept_2.send(()).unwrap();
            wait_for_2.recv().unwrap();
        });
        let outcome = result
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the compaction ended");
        outcome.unwrap().unwrap();
        one.join().unwrap();
        two.join().unwrap();
    }
}
