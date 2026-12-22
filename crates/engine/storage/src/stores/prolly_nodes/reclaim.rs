//! Reclaim: a sweep marks what the live roots reach from one snapshot, then
//! deletes each page's unmarked node keys in one transaction, skipped when
//! the page has none
//! (`proofs/tla/ProllyNodeReclaim.tla`; `pageKeepsLive` and
//! `extendedMarksClosed` in `proofs/lean/ProllyTree.lean`).

use std::sync::Arc;

use defra_core::thread_bounds::MaybeBoxFuture;
use prolly::Hash;
use rapidhash::{HashSetExt, RapidHashSet};

use super::{
    add_children, all_roots, node_hash, node_keys, read_node, reclaim_error, ProllyNodes, ProllyTxn,
};
use crate::corekv::{
    engine_retry_options, transact, MaybeSendSync, RetryAttemptFn, RetryAttemptFuture,
    RetryAttemptIO, RetryAttemptValue, RetryTxn, Store, TxnCallbacks, DEFAULT_MAX_TXN_RETRIES,
};

/// How many nodes a mark reads before it lets the worker's other tasks run.
const MARK_SLICE: u32 = 1024;

/// The fewest nodes [`Marks::is_full`] counts a sweep's mark as having found:
/// a sweep that started on a small tree may grow to twice this many before
/// it marks again.
pub(super) const MARKS_FLOOR: usize = 4096;

/// The nodes one sweep keeps: every node its snapshot's live roots reached,
/// plus the nodes its pages marked for roots published since. A marked
/// node's children are marked too.
///
/// It holds one hash per live node, and grows by the nodes each root
/// published during the sweep adds. Once it holds twice what its mark found
/// (and more than 8,192), the next page marks again from a fresh
/// snapshot, dropping the nodes no live root reaches any more.
#[derive(Debug)]
pub struct Marks {
    nodes: Arc<RapidHashSet<Hash>>,
    /// How many nodes the mark that started these marks found.
    marked: usize,
}

impl Marks {
    /// How many nodes the sweep keeps.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the sweep keeps no node.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Whether the marks grew past their bound, so the next page marks again.
    fn is_full(&self) -> bool {
        self.len() > 2 * self.marked.max(MARKS_FLOOR)
    }

    /// Marks what every tree's live roots in a fresh snapshot reach and the
    /// marks lack. Read outside any transaction, it never conflicts.
    async fn catch_up(&mut self, store: &dyn Store) -> crate::Result<()> {
        let snapshot = store.new_txn(true).await.map_err(reclaim_error)?;
        let found = async {
            let roots = all_roots(&*snapshot, false).await?;
            mark_from(&*snapshot, roots, &self.nodes).await
        }
        .await;
        snapshot.discard();
        Arc::make_mut(&mut self.nodes).extend(found.map_err(reclaim_error)?);
        Ok(())
    }
}

/// What one bounded call to [`ProllyNodes::reclaim`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimPage {
    /// Node keys examined on the page.
    pub scanned: usize,
    /// Nodes the sweep's marks hold after the page.
    pub marked: usize,
    /// Whether the page replaced marks that outgrew their bound with a fresh
    /// mark.
    pub marked_again: bool,
    /// Nodes the page marked from a snapshot, before its transaction, for
    /// roots published since the sweep's mark or its previous page.
    pub caught_up: usize,
    /// Nodes the page's transaction marked for roots published after that
    /// snapshot: the node reads a publication can make them repeat.
    pub remarked: usize,
    /// Delete transactions the page committed: one, or none when the page has
    /// no key or every key is marked.
    pub transactions: usize,
    /// Unmarked node keys deleted.
    pub deleted: usize,
    /// Where the next call resumes; `None` once the scan reached the end of
    /// `t`.
    pub next_start: Option<Vec<u8>>,
}

pub(super) type LiveRootsFuture<'txn> = MaybeBoxFuture<'txn, crate::corekv::Result<Vec<Hash>>>;

/// How a page's delete transaction reads every tree's live roots: the stored
/// roots, scanned validated, or in tests roots read with a publication
/// injected after them.
pub(super) trait LiveRoots: MaybeSendSync {
    fn read<'txn>(&'txn self, io: &'txn dyn RetryAttemptIO) -> LiveRootsFuture<'txn>;
}

struct StoredRoots;

impl LiveRoots for StoredRoots {
    fn read<'txn>(&'txn self, io: &'txn dyn RetryAttemptIO) -> LiveRootsFuture<'txn> {
        Box::pin(all_roots(io, true))
    }
}

impl ProllyNodes {
    /// Starts a sweep: marks every node the live roots reach, read from one
    /// snapshot outside any transaction, so no publication makes it read
    /// them again. Pass the marks to every page of the sweep.
    pub async fn mark(store: &dyn Store) -> crate::Result<Marks> {
        let mut marks = Marks {
            nodes: Arc::default(),
            marked: 0,
        };
        marks.catch_up(store).await?;
        marks.marked = marks.len();
        Ok(marks)
    }

    /// Deletes the unmarked nodes on one page of the node keyspace. It first
    /// marks, from a snapshot, what roots published since `marks` was taken
    /// add; then, when the page holds an unmarked key, one transaction reads
    /// the live roots, validated, marks only what a root published since that
    /// snapshot adds, and deletes. The marks keep every node they gained for
    /// the rest of the sweep; once they outgrow their bound, the page
    /// replaces them with a fresh [`Self::mark`] first.
    pub async fn reclaim(
        store: &dyn Store,
        marks: &mut Marks,
        start: Option<Vec<u8>>,
        limit: usize,
    ) -> crate::Result<ReclaimPage> {
        Self::reclaim_with_roots(store, Arc::new(StoredRoots), marks, start, limit).await
    }

    pub(super) async fn reclaim_with_roots<R>(
        store: &dyn Store,
        roots: Arc<R>,
        marks: &mut Marks,
        start: Option<Vec<u8>>,
        limit: usize,
    ) -> crate::Result<ReclaimPage>
    where
        R: LiveRoots + 'static,
    {
        let (keys, next_start) = node_keys(store, start.as_deref(), limit)
            .await
            .map_err(reclaim_error)?;
        let scanned = keys.len();
        if keys.is_empty() {
            return Ok(ReclaimPage {
                scanned,
                marked: marks.len(),
                marked_again: false,
                caught_up: 0,
                remarked: 0,
                transactions: 0,
                deleted: 0,
                next_start,
            });
        }
        let marked_again = marks.is_full();
        if marked_again {
            *marks = Self::mark(store).await?;
        }
        let before = marks.len();
        marks.catch_up(store).await?;
        let caught_up = marks.len() - before;
        let unmarked: Vec<Vec<u8>> = keys
            .into_iter()
            .filter(|key| node_hash(key).is_some_and(|hash| !marks.nodes.contains(&hash)))
            .collect();
        let (mut transactions, mut remarked, mut deleted) = (0, 0, 0);
        if !unmarked.is_empty() {
            let attempt = Box::new(ReclaimNodes {
                keys: unmarked,
                roots: Arc::clone(&roots),
                marks: Arc::clone(&marks.nodes),
            });
            let (found, gone) = transact::<_, (RapidHashSet<Hash>, u64)>(
                store,
                engine_retry_options(DEFAULT_MAX_TXN_RETRIES),
                None,
                attempt,
            )
            .await
            .map_err(|error| reclaim_error(error.into_storage()))?;
            transactions = 1;
            remarked = found.len();
            deleted = gone as usize;
            Arc::make_mut(&mut marks.nodes).extend(found);
        }
        Ok(ReclaimPage {
            scanned,
            marked: marks.len(),
            marked_again,
            caught_up,
            remarked,
            transactions,
            deleted,
            next_start,
        })
    }
}

/// The nodes `roots` reach that `marks` lacks. The walk stops at a marked
/// node: its children are marked too.
async fn mark_from<V>(
    view: &V,
    roots: Vec<Hash>,
    marks: &RapidHashSet<Hash>,
) -> crate::corekv::Result<RapidHashSet<Hash>>
where
    V: ProllyTxn + ?Sized,
{
    let mut budget = workers::Budget::new(MARK_SLICE);
    let mut found = RapidHashSet::new();
    let mut pending = roots;
    while let Some(hash) = pending.pop() {
        if marks.contains(&hash) || !found.insert(hash) {
            continue;
        }
        let bytes = read_node(view, hash).await?;
        add_children(&bytes, &mut pending)?;
        budget.spend(1).await;
    }
    Ok(found)
}

/// One attempt at one delete transaction of a page. It scans every tree's
/// live roots in its own transaction, validated, so a run that lost to any
/// tree's publication marks what that root adds.
struct ReclaimNodes<R> {
    keys: Vec<Vec<u8>>,
    roots: Arc<R>,
    marks: Arc<RapidHashSet<Hash>>,
}

impl<R> RetryAttemptFn for ReclaimNodes<R>
where
    R: LiveRoots,
{
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let mut io = txn.begin_attempt_io()?;
            let roots = self.roots.read(&*io).await?;
            let found = mark_from(&*io, roots, &self.marks).await?;
            let mut deleted = 0u64;
            for key in &self.keys {
                let Some(hash) = node_hash(key) else {
                    continue;
                };
                if self.marks.contains(&hash) || found.contains(&hash) {
                    continue;
                }
                io.delete(key).await?;
                deleted += 1;
            }
            txn.finish_attempt_io(io, TxnCallbacks::default())?;
            Ok(Box::new((found, deleted)) as RetryAttemptValue)
        })
    }
}
