//! The blocks an import stored and has not merged
//! (`defra.backup.car.import.local`), and the imports running.
//!
//! An import stores a block in the node's unmerged set, so peer-to-peer sync
//! still merges it should the import stop before it does, with a to-merge
//! mark that names the import
//! (`storage::stores::blockstore::import_marker_value`): the block is
//! pending. The governance sweep, which re-drives the unmerged set's
//! governed composites as a peer's merge and forwards what it merges, passes
//! over a pending block: the import merges it, and a peer's history may, but
//! never the sweep, so the sweep never forwards what a refused file held. The
//! mark being the block's to-merge mark, it goes wherever the block is marked
//! merged or deleted, whoever does it. A block the node held unmerged before
//! the import stored it, a peer's fetch, gets the tag too: the import needs
//! it as much as one it brought. A peer's merge of a pending block that
//! leaves it unmerged makes it the peer's ([`release`]) once no import runs:
//! its mark loses the import's tag, and the sweep re-drives it as it does any
//! peer's block. While an import runs the tag stays, since that import may
//! need the block, and the node remembers the block ([`ImportTurns`]): the
//! last import to end releases what it remembers. The list is bounded
//! ([`DEFERRED_HELD`]); a block it drops for a newer one stays the import's
//! until a peer sends it again.
//!
//! The orphan sweep (`defra.orphan_gc.import`) passes over a pending block
//! while an import runs in this process: an import of a large file runs for
//! longer than a to-merge mark lives, and a block it stored that the sweep
//! deleted before its head merged would stop it. Once no import runs, a
//! block a refused or crashed import left is reclaimed as any other. An
//! import takes its turn ([`ImportTurn`]) by counting itself running and then
//! writing [`IMPORT_TURN`] in a transaction of its own, before it reads the
//! store; the sweep and [`release`] read that key before they read the count,
//! in the transaction that writes. One that counted no import and commits
//! after one began therefore runs again, and one that commits first wrote
//! before the import asked which blocks the node holds, and the import's
//! store reads the block's mark in the transaction that tags it.

use std::sync::atomic::{fence, AtomicUsize, Ordering};
use std::sync::Arc;

use cid::Cid;
use rapidhash::fast::RandomState;
use regolith::sync::{ArrayQueue, HopscotchMap, OnceCell};

#[cfg(all(test, not(target_arch = "wasm32")))]
use regolith::sync::Event;
#[cfg(all(test, not(target_arch = "wasm32")))]
use std::sync::atomic::AtomicBool;
use storage::corekv::{Key, Store};
use storage::keys::blockstore::ToMergeIndexKey;
use storage::stores::blockstore::{marker_imported, marker_time, marker_value};

use crate::txn::DbTxn;
use crate::DB;

/// The most blocks a peer's merge deferred while imports ran that the node
/// remembers to release once no import runs; past it the oldest is dropped.
pub(crate) const DEFERRED_HELD: usize = 1024;

// The queue rounds its capacity up to a power of two, and would hold more
// than the bound for any other value.
const _: () = assert!(DEFERRED_HELD.is_power_of_two());

/// The key each import writes as it begins, which the orphan sweep reads in
/// the transaction that decides.
pub(crate) const IMPORT_TURN: &[u8] = b"/backup/turn";

/// Whether the block `cid` is one an import stored and has not merged.
pub(crate) async fn awaits_import<S>(database: &Arc<DB<S>>, cid: &Cid) -> crate::Result<bool>
where
    S: Store + 'static,
{
    let txn = database.new_txn(true).await?;
    let found = async {
        let mark = txn
            .blockstore()?
            .get(&ToMergeIndexKey::new(*cid).bytes())
            .await?;
        Ok::<_, crate::Error>(mark.is_some_and(|mark| marker_imported(&mark)))
    }
    .await;
    let _ = txn.discard();
    found
}

/// Makes each of `cids` a peer's merge left unmerged the peer's, once no
/// import runs: a pending block's mark loses the import's tag and keeps its
/// time. While an import runs nothing changes and nothing is read: the node
/// remembers `cids` for the last import to end to release. What it remembers
/// it also releases itself, should the last import have ended before it got
/// there ([`release_left`]).
pub(crate) async fn release<S>(database: &Arc<DB<S>>, cids: &[Cid]) -> crate::Result<()>
where
    S: Store + 'static,
{
    if database.import_turns.running() {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        database.import_turns.window.pass().await;
        database.import_turns.remember(cids.iter().copied());
        return release_left(database).await;
    }
    let txn = database.new_txn(true).await?;
    let found = async {
        let blockstore = txn.blockstore()?;
        let mut pending = Vec::new();
        for cid in cids {
            let mark = blockstore.get(&ToMergeIndexKey::new(*cid).bytes()).await?;
            if mark.is_some_and(|mark| marker_imported(&mark)) {
                pending.push(*cid);
            }
        }
        Ok::<_, crate::Error>(pending)
    }
    .await;
    let _ = txn.discard();
    let pending = found?;
    if pending.is_empty() {
        return Ok(());
    }
    let taken = Taken::new(&database.import_turns, pending);
    if release_write(database, &taken.cids).await? {
        taken.released();
        return Ok(());
    }
    // An import began under the write: back in the list, then out again
    // unless one still runs.
    taken.put_back();
    release_left(database).await
}

/// Releases what the list holds while no import runs. A peer's remember can
/// land after the last import's end took an empty list, and the block would
/// stay the import's with no import left to release it: this takes it, and
/// takes another a peer's release adds meanwhile, until an import runs again
/// or the list is empty.
async fn release_left<S>(database: &Arc<DB<S>>) -> crate::Result<()>
where
    S: Store + 'static,
{
    loop {
        // A Dekker-style handshake with [`ImportTurns::remember`] and the
        // import's end, on both sides of this fence: this task's remember
        // (or the drop that puts blocks back) and the import's decrement are
        // the two stores before it, and this load and the take after it are
        // the two loads. Sequentially consistent, so either this sees the
        // import running, or the end's take sees what this stored - never
        // neither, which would strand the block. An end that reaches the
        // take has passed its own decrement and this fence, so it needs no
        // fence of its own.
        fence(Ordering::SeqCst);
        if database.import_turns.running() {
            return Ok(());
        }
        let deferred = database.import_turns.take_deferred();
        if deferred.is_empty() {
            return Ok(());
        }
        let taken = Taken::new(&database.import_turns, deferred);
        if !release_write(database, &taken.cids).await? {
            // An import began: back in the list, then out again unless one
            // still runs. The import the write saw may end before the drop
            // puts them back, and no end would be left to release them, so
            // the drop is followed by the fence and the re-check above.
            continue;
        }
        taken.released();
    }
}

/// The write that untags `pending`, in an engine-retried transaction:
/// whether it did, or found an import running and wrote nothing.
async fn release_write<S>(database: &Arc<DB<S>>, pending: &[Cid]) -> crate::Result<bool>
where
    S: Store + 'static,
{
    let pending = Arc::new(pending.to_vec());
    let shared = Arc::clone(&pending);
    let turns = Arc::clone(database);
    database
        .transact_db(move |txn| {
            let (pending, turns) = (Arc::clone(&shared), Arc::clone(&turns));
            Box::pin(async move { release_in(&turns, txn, &pending).await })
        })
        .await
}

/// [`release`]'s write in `txn`: whether it untagged `pending`, which it
/// does not, writing nothing, once an import runs.
pub(crate) async fn release_in<S>(
    database: &DB<S>,
    txn: &DbTxn<S>,
    pending: &[Cid],
) -> crate::Result<bool>
where
    S: Store + 'static,
{
    // The turn first, then the count, as the orphan sweep reads them: an
    // import that begins and commits its turn before this does makes it
    // run again, and find the import running.
    txn.systemstore()?.get(IMPORT_TURN).await?;
    if database.import_turns.running() {
        return Ok(false);
    }
    let blockstore = txn.blockstore()?;
    for cid in pending {
        let key = ToMergeIndexKey::new(*cid).bytes();
        let Some(mark) = blockstore.get(&key).await? else {
            continue;
        };
        if let (true, Some(time)) = (marker_imported(&mark), marker_time(&mark)) {
            blockstore.set(&key, &marker_value(time)).await?;
        }
    }
    Ok(true)
}

/// How many imports run in this process, and the blocks a peer's merge
/// deferred while they ran. A process that stops forgets both, so what an
/// import it ran left is reclaimed once it starts again.
#[derive(Default)]
pub(crate) struct ImportTurns {
    running: AtomicUsize,
    /// Built on the first deferral.
    deferred: OnceCell<Deferred>,
    /// Holds a release that found an import running, between its count read
    /// and its remember, so a test can end that import there. Disarmed
    /// unless the test on this database arms it.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    window: Window,
}

/// A gate [`release`] passes through once it found an import running, so a
/// test can end that import between the count read and the remember.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) struct Window {
    armed: AtomicBool,
    entered: Event,
    proceed: Event,
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl Window {
    fn new() -> Self {
        Self {
            armed: AtomicBool::new(false),
            entered: Event::new(),
            proceed: Event::new(),
        }
    }

    /// Holds the releases that follow until the test lets them through.
    pub(crate) fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }

    /// Signals entry, then waits for the test to let it through.
    async fn pass(&self) {
        if !self.armed.load(Ordering::Acquire) {
            return;
        }
        self.entered.set();
        self.proceed.wait().await;
    }

    /// Waits until a release is at the window.
    pub(crate) async fn await_entry(&self) {
        self.entered.wait().await;
    }

    /// Lets the release at the window go on.
    pub(crate) fn let_through(&self) {
        self.proceed.set();
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl Default for Window {
    fn default() -> Self {
        Self::new()
    }
}

/// The blocks a peer's merge deferred while imports ran, each once, in the
/// order they came, at most [`DEFERRED_HELD`] of them.
struct Deferred {
    order: ArrayQueue<Cid>,
    held: HopscotchMap<Cid, (), RandomState>,
}

impl std::fmt::Debug for ImportTurns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportTurns")
            .field("running", &self.running.load(Ordering::Acquire))
            .field(
                "deferred",
                &self
                    .deferred
                    .get()
                    .map_or(0, |deferred| deferred.held.len()),
            )
            .finish()
    }
}

impl ImportTurns {
    /// Whether an import runs now. Sequentially consistent with
    /// [`ImportTurns::remember`] and the count's decrement: see the
    /// handshake in [`release_left`].
    pub(crate) fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst) > 0
    }

    /// Remembers `cids` for the last import to end to release, passing over
    /// one already held, so a peer that sends one block again and again
    /// takes one place; past [`DEFERRED_HELD`] it drops the oldest. Returns
    /// how many it dropped. It fences nothing itself: a release that then
    /// re-checks the count is ordered with this store by the fence in
    /// [`release_left`], which the caller reaches next.
    pub(crate) fn remember(&self, cids: impl IntoIterator<Item = Cid>) -> usize {
        let deferred = self.deferred.get_or_init_racy(|| Deferred {
            order: ArrayQueue::new(DEFERRED_HELD),
            held: HopscotchMap::with_hasher(RandomState::default()),
        });
        let mut dropped = 0;
        for cid in cids {
            if deferred.held.insert_if_absent(cid, ()).is_some() {
                continue;
            }
            let mut cid = cid;
            while let Err(back) = deferred.order.push(cid) {
                cid = back;
                if let Some(oldest) = deferred.order.pop() {
                    deferred.held.remove(&oldest);
                    dropped += 1;
                    telemetry::record_import_deferral_forgotten();
                }
            }
        }
        dropped
    }

    /// Takes every block remembered, oldest first.
    pub(crate) fn take_deferred(&self) -> Vec<Cid> {
        let Some(deferred) = self.deferred.get() else {
            return Vec::new();
        };
        std::iter::from_fn(|| {
            let cid = deferred.order.pop()?;
            deferred.held.remove(&cid);
            Some(cid)
        })
        .collect()
    }
}

/// The blocks an import's end took from the list to release, put back
/// unless the release is done with them: a failed release, and an end
/// cancelled while it waits, keep them for the next import to end. Where
/// they land among blocks a peer deferred since is best-effort: a batch
/// past the bound may drop some as it goes back.
struct Taken<'list> {
    turns: &'list ImportTurns,
    cids: Vec<Cid>,
}

impl Taken<'_> {
    fn new(turns: &ImportTurns, cids: Vec<Cid>) -> Taken<'_> {
        Taken { turns, cids }
    }

    /// The release took them: nothing goes back.
    fn released(mut self) {
        self.cids.clear();
    }

    /// Back in the list now, for a release to take again or an import's end.
    fn put_back(mut self) {
        self.remember();
    }

    fn remember(&mut self) {
        if !self.cids.is_empty() {
            self.turns.remember(std::mem::take(&mut self.cids));
        }
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        self.remember();
    }
}

/// A running import's turn, held until the import ends however it ends.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ImportTurn<S>
where
    S: Store + 'static,
{
    database: Arc<DB<S>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<S> ImportTurn<S>
where
    S: Store + 'static,
{
    /// Counts an import running, then writes [`IMPORT_TURN`].
    pub(crate) async fn take(database: &Arc<DB<S>>) -> crate::Result<Self> {
        database.import_turns.running.fetch_add(1, Ordering::SeqCst);
        let turn = Self {
            database: Arc::clone(database),
        };
        database
            .transact_db(|txn| {
                Box::pin(async move {
                    txn.systemstore()?.set(IMPORT_TURN, &[]).await?;
                    Ok(())
                })
            })
            .await?;
        Ok(turn)
    }

    /// Ends the turn on the import's own task, once its last step is done.
    /// The last import to end releases the blocks a peer's merge deferred
    /// while imports ran; should that fail, the node keeps them for the
    /// next. A turn dropped without this (its task cancelled) only stops
    /// counting, and leaves them to the next import to end.
    pub(crate) async fn end(self) -> crate::Result<()> {
        let database = Arc::clone(&self.database);
        drop(self);
        // The list itself: what a peer deferred while imports ran, and what
        // one remembered as this end began. A failed release, and an end
        // cancelled while it waits, leave it in the list for the next.
        release_left(&database).await
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<S> Drop for ImportTurn<S>
where
    S: Store + 'static,
{
    fn drop(&mut self) {
        self.database
            .import_turns
            .running
            .fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
