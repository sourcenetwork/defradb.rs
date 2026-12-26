//! Explicit transactions, each owned by one worker for its whole life.
//!
//! A transaction is begun on a worker of the pool and stays there: one task
//! on that worker (its actor, `actor`) holds it by value and is the only code
//! that ever touches it. Its ID names the worker (`id`), so a request for it
//! goes from the edge straight to that worker with `Target::Worker`, one hop
//! in and one out, and no shared lookup. On the worker the request finds the
//! actor's mailbox in the worker's own table (`table`) and queues there: the
//! mailbox order is the transaction's order, so requests run one at a time,
//! a commit or discard runs after every request queued before it, and the
//! idle sweep's ask (`expire_idle`) ends a transaction only when it is the
//! next message and nothing admitted has run for the idle limit, so a request
//! that arrived first keeps its transaction.
//!
//! Nothing here knows what a transaction is: the registry gives the value
//! (`T`), how a request is admitted (its caller owns the transaction), what a
//! request does with it, and what ending it means. Dropping the value is how
//! a transaction ends without a commit (abandoned, swept, the registry or the
//! pool gone), so its holder's `Drop` discards it, every time.

mod actor;
mod id;
mod idle;
mod table;

use std::future::Future;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use defra_core::thread_bounds::MaybeSend;
use futures::future::LocalBoxFuture;
use rand::random;
use rapidhash::fast::RandomState;
use regolith::sync::{unbounded, ArrayQueue, Event, HopscotchMap};
use web_time::Instant;
use workers::Target;
#[cfg(not(target_family = "wasm"))]
use workers::{Pool, Submit};

use actor::Message;
use table::{Entry, Table};

use crate::txn::fence::{CommitFences, CommitToken, Fence, Landing};

pub(crate) use id::TxnId;

/// Why a request could not reach its transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unavailable {
    /// No such transaction on its owner: it never existed, it ended, or the
    /// caller does not own it.
    NotFound,
    /// The worker that began the transaction cannot be named in its ID.
    Unroutable,
    /// The pool could not run the request.
    Pool(workers::Error),
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unavailable::NotFound => f.write_str("transaction not found"),
            Unavailable::Unroutable => {
                f.write_str("the worker cannot be named in a transaction ID")
            }
            Unavailable::Pool(error) => write!(f, "{error}"),
        }
    }
}

impl From<workers::Error> for Unavailable {
    fn from(error: workers::Error) -> Self {
        Unavailable::Pool(error)
    }
}

/// The outcome a client may ask for after it lost a commit's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The commit was queued but has not landed yet.
    Committing,
    /// The transaction is open and no commit was queued.
    Open,
    /// The commit landed.
    Committed,
    /// The transaction ended without a commit.
    Aborted,
    /// The commit failed while the engine made it durable: it may have
    /// landed, and only a read after a restart tells.
    Indeterminate,
}

impl Outcome {
    fn is_final(self) -> bool {
        matches!(
            self,
            Outcome::Committed | Outcome::Aborted | Outcome::Indeterminate
        )
    }

    /// The outcome a finished commit attempt leaves: committed, aborted, or
    /// indeterminate when its error says the commit may have landed.
    pub(crate) fn of<T>(result: &query::Result<T>) -> Self {
        match result {
            Ok(_) => Outcome::Committed,
            Err(error) => match error.commit_outcome() {
                Some(defra_core::CommitOutcome::Indeterminate) => Outcome::Indeterminate,
                _ => Outcome::Aborted,
            },
        }
    }

    pub(crate) fn store_committing_if_open(status: &AtomicU8) {
        let _ = status.compare_exchange(
            Outcome::Open as u8,
            Outcome::Committing as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    pub(crate) fn store(self, status: &AtomicU8) {
        status.store(self as u8, Ordering::Release);
    }
}

impl TryFrom<u8> for Outcome {
    type Error = u8;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Outcome::Committing),
            1 => Ok(Outcome::Open),
            2 => Ok(Outcome::Committed),
            3 => Ok(Outcome::Aborted),
            4 => Ok(Outcome::Indeterminate),
            _ => Err(value),
        }
    }
}

/// Who a transaction is kept for: a caller with another key is told it does
/// not exist.
pub(crate) trait OwnerKey: Clone + PartialEq + Send + Sync + 'static {
    /// Whether a peer began the transaction. Peers' transactions are swept by
    /// themselves, and their outcomes never crowd out the node's own.
    fn remote(&self) -> bool;
}

/// Which transactions a sweep looks at, by who began them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Openers {
    All,
    /// Those begun on the node itself.
    #[cfg(not(target_arch = "wasm32"))]
    Local,
    /// Those peers began.
    #[cfg(not(target_arch = "wasm32"))]
    Peers,
}

impl Openers {
    fn include(self, remote: bool) -> bool {
        match (self, remote) {
            (Openers::All, _) => true,
            #[cfg(not(target_arch = "wasm32"))]
            (Openers::Local, remote) => !remote,
            #[cfg(not(target_arch = "wasm32"))]
            (Openers::Peers, remote) => remote,
        }
    }
}

/// Every worker's table, shared by the registry and the requests on their
/// way; actors hold it weakly, so dropping the registry ends every
/// transaction it owns.
pub(super) struct Shared<T, K>
where
    T: 'static,
    K: 'static,
{
    tables: Box<[Table<T, K>]>,
    outcomes: Box<[Outcomes<K>]>,
}

/// One worker's retained outcomes, apart for the node's own transactions and
/// for peers', so a peer that begins and ends transactions evicts only what
/// peers left.
struct Outcomes<K>
where
    K: 'static,
{
    local: OutcomeStore<K>,
    peers: OutcomeStore<K>,
}

impl<K> Outcomes<K>
where
    K: OwnerKey,
{
    fn new() -> Self {
        let retention = Duration::from_secs(600);
        Self {
            local: OutcomeStore::new("local", retention, OUTCOME_CAP),
            peers: OutcomeStore::new("peers", retention, PEER_OUTCOME_CAP),
        }
    }

    fn of(&self, remote: bool) -> &OutcomeStore<K> {
        match remote {
            true => &self.peers,
            false => &self.local,
        }
    }

    fn expire(&self, openers: Openers, retention: Duration, now: Instant) {
        for remote in [false, true] {
            if openers.include(remote) {
                self.of(remote).set_retention(retention);
                self.of(remote).expire(now);
            }
        }
    }
}

/// What one transaction's ID last said, and when the record may go.
#[derive(Clone)]
struct OutcomeRecord<K> {
    status: Arc<AtomicU8>,
    owner: K,
    finished: Instant,
}

const OUTCOME_CAP: usize = 4096;
/// What each worker keeps for all peers together.
const PEER_OUTCOME_CAP: usize = 1024;

/// One worker's retained outcomes, keyed by the transaction's full ID.
struct OutcomeStore<K>
where
    K: 'static,
{
    records: HopscotchMap<(u64, u64), OutcomeRecord<K>, RandomState>,
    retention_nanos: AtomicU64,
    evictions: AtomicU64,
    /// The size at which an insert scans for final results to drop.
    next_evict: AtomicUsize,
    cap: usize,
    /// Whose outcomes these are, for the log.
    openers: &'static str,
}

impl<K> OutcomeStore<K>
where
    K: OwnerKey,
{
    fn new(openers: &'static str, retention: Duration, cap: usize) -> Self {
        Self {
            records: HopscotchMap::with_hasher(RandomState::default()),
            retention_nanos: AtomicU64::new(retention.as_nanos() as u64),
            evictions: AtomicU64::new(0),
            next_evict: AtomicUsize::new(cap),
            cap,
            openers,
        }
    }

    fn status(&self, id: TxnId) -> Option<Outcome> {
        self.records
            .get(&id.key())
            .and_then(|record| Outcome::try_from(record.status.load(Ordering::Acquire)).ok())
    }

    /// At the cap the oldest final results make room. A live transaction's
    /// record is never evicted: there is one per open transaction, as there is
    /// a table entry, and its result is still to come.
    fn insert(&self, id: TxnId, record: OutcomeRecord<K>) {
        if self.records.len() >= self.next_evict.load(Ordering::Relaxed) {
            self.evict();
        }
        self.records.insert(id.key(), record);
    }

    /// Drops the oldest final results, in one scan, until the store is an
    /// eighth below the cap or holds only live records. The next scan waits
    /// for at least that many more inserts, so a store full of live records
    /// is not rescanned on every begin.
    fn evict(&self) {
        let batch = (self.cap / 8).max(1);
        let mut live = 0;
        let mut finals: Vec<(Instant, (u64, u64))> = self
            .records
            .iter()
            .filter_map(|(key, candidate)| {
                let status = Outcome::try_from(candidate.status.load(Ordering::Acquire))
                    .unwrap_or(Outcome::Open);
                if !status.is_final() {
                    live += 1;
                    return None;
                }
                Some((candidate.finished, key))
            })
            .collect();
        let keep = self.cap.saturating_sub(batch).saturating_sub(live);
        let excess = finals.len().saturating_sub(keep);
        if excess > 0 && excess < finals.len() {
            finals.select_nth_unstable_by_key(excess - 1, |(finished, _)| *finished);
        }
        finals.truncate(excess);
        for (_, key) in &finals {
            self.records.remove(key);
        }
        self.next_evict
            .store(self.cap.max(live + batch), Ordering::Relaxed);
        if finals.is_empty() {
            return;
        }
        let total = self
            .evictions
            .fetch_add(finals.len() as u64, Ordering::Relaxed)
            + finals.len() as u64;
        tracing::warn!(
            evicted = finals.len(),
            live,
            total,
            cap = self.cap,
            openers = self.openers,
            "transaction outcome store is full; the oldest final outcomes were dropped before their retention ended"
        );
    }

    fn remove(&self, id: TxnId) {
        self.records.remove(&id.key());
    }

    fn mark(&self, id: TxnId, status: Outcome, now: Instant) {
        let Some(record) = self.records.get(&id.key()) else {
            return;
        };
        record.status.store(status as u8, Ordering::Release);
        self.records.insert(
            id.key(),
            OutcomeRecord {
                status: Arc::clone(&record.status),
                owner: record.owner.clone(),
                finished: now,
            },
        );
    }

    fn touch(&self, id: TxnId, now: Instant) {
        let Some(record) = self.records.get(&id.key()) else {
            return;
        };
        self.records.insert(
            id.key(),
            OutcomeRecord {
                status: Arc::clone(&record.status),
                owner: record.owner.clone(),
                finished: now,
            },
        );
    }

    fn admitted(&self, id: TxnId, key: &K) -> bool {
        self.records
            .get(&id.key())
            .is_some_and(|record| record.owner == *key)
    }

    fn cell(&self, id: TxnId) -> Option<Arc<AtomicU8>> {
        self.records
            .get(&id.key())
            .map(|record| Arc::clone(&record.status))
    }

    fn expire(&self, now: Instant) {
        let retention = Duration::from_nanos(self.retention_nanos.load(Ordering::Relaxed));
        if retention.is_zero() {
            return;
        }
        let expired: Vec<(u64, u64)> = self
            .records
            .iter()
            .filter_map(|(key, record)| {
                let status = Outcome::try_from(record.status.load(Ordering::Acquire))
                    .unwrap_or(Outcome::Open);
                (now.duration_since(record.finished) >= retention && status.is_final())
                    .then_some(key)
            })
            .collect();
        for key in expired {
            self.records.remove(&key);
        }
    }

    fn set_retention(&self, retention: Duration) {
        self.retention_nanos
            .store(retention.as_nanos() as u64, Ordering::Relaxed);
    }

    #[cfg(test)]
    fn evictions(&self) -> u64 {
        self.evictions.load(Ordering::Relaxed)
    }
}

/// The transactions of one registry, spread over the pool's workers. Each is
/// kept with the key of the caller that may use it (`K`): a caller with
/// another key is told the transaction does not exist, before anything is
/// sent to its owner.
///
/// In a browser the page's thread is the one worker: every call already runs
/// there, so the work runs in place, and nothing needs to be `Send`.
pub(crate) struct Owners<T, K>
where
    T: MaybeSend + 'static,
    K: OwnerKey,
{
    #[cfg(not(target_family = "wasm"))]
    pool: Pool,
    start_token: u64,
    shared: Arc<Shared<T, K>>,
    /// Where a commit whose caller stops waiting is fenced until it lands.
    fences: Arc<CommitFences>,
}

impl<T, K> Owners<T, K>
where
    T: MaybeSend + 'static,
    K: OwnerKey,
{
    /// The transactions of a registry on the workers of `pool`, their
    /// commits fenced in `fences` when a caller stops waiting.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn fenced(pool: Pool, fences: Arc<CommitFences>) -> Self {
        let tables = (0..pool.workers())
            .map(|_| Table::new())
            .collect::<Box<_>>();
        let outcomes = (0..pool.workers()).map(|_| Outcomes::new()).collect();
        Self {
            pool,
            start_token: TxnId::start_token(random()),
            shared: Arc::new(Shared { tables, outcomes }),
            fences,
        }
    }

    /// The transactions of a registry on the workers of `pool`, with fences
    /// of their own.
    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn new(pool: Pool) -> Self {
        Self::fenced(pool, Arc::default())
    }

    /// The transactions of a registry on the page's one worker.
    #[cfg(target_family = "wasm")]
    pub(crate) fn here(fences: Arc<CommitFences>) -> Self {
        Self {
            start_token: TxnId::start_token(random()),
            shared: Arc::new(Shared {
                tables: Box::new([Table::new()]),
                outcomes: Box::new([Outcomes::new()]),
            }),
            fences,
        }
    }

    /// How many workers own transactions.
    fn workers(&self) -> usize {
        self.shared.tables.len()
    }

    fn table(&self, id: TxnId) -> &Table<T, K> {
        &self.shared.tables[id.owner(self.workers())]
    }

    /// Runs the work `make` builds on `target`, a worker of the pool, and
    /// gives back its output.
    #[cfg(not(target_family = "wasm"))]
    async fn place<F, Fut>(
        &self,
        target: Target,
        name: &'static str,
        make: F,
    ) -> Result<Fut::Output, Unavailable>
    where
        F: workers::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        self.place_with(target, named(name), make).await
    }

    #[cfg(not(target_family = "wasm"))]
    async fn place_with<F, Fut>(
        &self,
        target: Target,
        options: Submit,
        make: F,
    ) -> Result<Fut::Output, Unavailable>
    where
        F: workers::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let placed = self.pool.submit_with(target, options, make).await?;
        Ok(placed.await?)
    }

    /// The page's one worker is the calling thread: the work runs in place.
    #[cfg(target_family = "wasm")]
    async fn place<F, Fut>(
        &self,
        _target: Target,
        _name: &'static str,
        make: F,
    ) -> Result<Fut::Output, Unavailable>
    where
        F: workers::TaskFactory<Future = Fut> + 'static,
        Fut: Future + 'static,
    {
        Ok(make().await)
    }

    /// Runs the work `make` builds outside every transaction (a standalone
    /// read) and gives back its output: in place when the caller is already
    /// a worker, otherwise on the least loaded worker.
    pub(crate) async fn run_anywhere<F, Fut>(
        &self,
        name: &'static str,
        make: F,
    ) -> Result<Fut::Output, Unavailable>
    where
        F: workers::TaskFactory<Future = Fut> + MaybeSend + 'static,
        Fut: Future + 'static,
        Fut::Output: MaybeSend + 'static,
    {
        if workers::on_worker() {
            return Ok(make().await);
        }
        self.place(Target::LeastLoaded, name, make).await
    }

    /// Opens a transaction with `open`, given its ID, on the least loaded
    /// worker, which owns it from then on for the caller `key` names, and
    /// returns the ID. An error from `open` comes back as is. A caller that
    /// stops waiting never learns the ID, so the transaction ends unused.
    pub(crate) async fn begin<O, Fut, E>(
        &self,
        key: K,
        open: O,
    ) -> Result<Result<TxnId, E>, Unavailable>
    where
        O: BeginCallback<T, Fut, E> + MaybeSend + 'static,
        Fut: Future<Output = Result<T, E>> + 'static,
        E: MaybeSend + 'static,
    {
        let shared = Arc::downgrade(&self.shared);
        let workers = self.workers();
        let start_token = self.start_token;
        let begun = self.place(Target::LeastLoaded, "txn.begin", move || async move {
            let worker = here()?;
            let sequence = match shared.upgrade() {
                Some(tables) => tables.tables[worker].draw(),
                None => return Err(Unavailable::NotFound),
            };
            let id = TxnId::new(sequence, worker, workers, start_token)
                .ok_or(Unavailable::Unroutable)?;
            let txn = match open(id).await {
                Ok(txn) => txn,
                Err(error) => return Ok(Err(error)),
            };
            let (mailbox, inbox) = unbounded();
            let idle = Arc::new(ArrayQueue::new(1));
            let status = Arc::new(AtomicU8::new(Outcome::Open as u8));
            let remote = key.remote();
            let outcome = OutcomeRecord {
                status: Arc::clone(&status),
                owner: key.clone(),
                finished: Instant::now(),
            };
            // The slot is new and holds one: the push cannot find it full.
            let _ = idle.push(txn);
            let Some(tables) = shared.upgrade() else {
                return Err(Unavailable::NotFound);
            };
            tables.tables[worker].insert(
                id,
                Entry {
                    mailbox,
                    idle: Arc::clone(&idle),
                    key,
                    ending: false,
                },
            );
            tables.outcomes[worker].of(remote).insert(id, outcome);
            drop(tables);
            let actor = actor::own(idle, id, worker, remote, inbox, shared.clone(), status);
            if let Err(error) = start(actor) {
                if let Some(tables) = shared.upgrade() {
                    // Emptied too: the table lets go of an entry only later.
                    tables.tables[worker].abandon(id);
                    tables.outcomes[worker].of(remote).remove(id);
                }
                return Err(Unavailable::Pool(error));
            }
            Ok(Ok(Unclaimed { id, worker, shared }))
        });
        Ok(begun.await??.map(Unclaimed::claim))
    }

    /// Runs `work` on transaction `id`, on its owner, after every request for
    /// it that arrived earlier and before every one that arrives later. A
    /// caller whose `key` does not own it gets [`Unavailable::NotFound`], as
    /// for a transaction that does not exist.
    pub(crate) fn run<'owner, R, W>(
        &'owner self,
        id: TxnId,
        key: &K,
        work: W,
    ) -> impl Future<Output = Result<R, Unavailable>> + use<'owner, T, K, R, W>
    where
        R: MaybeSend + 'static,
        W: RunCallback<T, R> + MaybeSend + 'static,
    {
        let prepared = self.prepare_run(id, key, work);
        self.run_prepared(prepared)
    }

    /// Prepares a [`RunCallback`] request for [`Self::run_prepared`], returning
    /// `None` without allocating when the caller is turned away early.
    fn prepare_run<R, W>(&self, id: TxnId, key: &K, work: W) -> Option<PreparedRun<T, K, R>>
    where
        R: MaybeSend + 'static,
        W: RunCallback<T, R> + MaybeSend + 'static,
    {
        // Early, for a caller turned away without a hop; `place_message` decides.
        if !self.table(id).runs(id, key) {
            return None;
        }
        let bytes = std::mem::size_of::<W>();
        let reply = Reply::new();
        let guard = ReplyGuard::new(Arc::clone(&reply));
        let message = Message::Run(actor::work(move |mut txn, idle| {
            Box::pin(async move {
                let answer = work(&mut txn).await;
                finish_run(txn, idle, guard, answer);
            })
        }));
        Some(PreparedRun {
            id,
            key: key.clone(),
            bytes,
            message,
            reply,
        })
    }

    /// Prepares an async-closure request for [`Self::run_prepared`] without an
    /// intermediate boxed future, running `after` on the transaction before it
    /// returns to its idle slot and its reply is sent. Returns `None` without
    /// allocating when the caller is turned away early.
    pub(crate) fn prepare_run_async_after<R, W>(
        &self,
        id: TxnId,
        key: &K,
        work: W,
        after: AfterRun<T>,
    ) -> Option<PreparedRun<T, K, R>>
    where
        R: MaybeSend + 'static,
        W: RunAsyncCallback<T, R> + MaybeSend + 'static,
    {
        // Early, for a caller turned away without a hop; `place_message` decides.
        if !self.table(id).runs(id, key) {
            return None;
        }
        let bytes = std::mem::size_of::<W>();
        let reply = Reply::new();
        let guard = ReplyGuard::new(Arc::clone(&reply));
        let message = Message::Run(actor::work(move |mut txn, idle| {
            Box::pin(async move {
                let answer = work(&mut txn).await;
                finish_run_after(txn, after, idle, guard, answer);
            })
        }));
        Some(PreparedRun {
            id,
            key: key.clone(),
            bytes,
            message,
            reply,
        })
    }

    /// Routes a prepared request to its owner worker and awaits its reply.
    pub(crate) async fn run_prepared<R>(
        &self,
        prepared: Option<PreparedRun<T, K, R>>,
    ) -> Result<R, Unavailable>
    where
        R: MaybeSend + 'static,
    {
        let Some(PreparedRun {
            id,
            key,
            bytes,
            message,
            reply,
        }) = prepared
        else {
            return Err(Unavailable::NotFound);
        };
        let waiter: Arc<dyn ReplyEvent> = Arc::clone(&reply) as Arc<dyn ReplyEvent>;
        if !self
            .place_message(id, key, "txn.request", bytes, message, waiter)
            .await?
        {
            return Err(Unavailable::NotFound);
        }
        reply.value.pop().ok_or(Unavailable::NotFound)
    }

    /// Ends transaction `id` with `last`, which gets it by value, after every
    /// request for it that arrived earlier. The transaction leaves the table
    /// before this first waits, so requests that arrive later, and a racing
    /// end, find no transaction. A caller whose `key` does not own it is told
    /// it does not exist, and the transaction stays. The end begins when it
    /// is handed over, unless a request is running the transaction then; it
    /// begins once its owner takes it, after that request. A caller that
    /// stops waiting before the end begins abandons the transaction instead:
    /// it ends unfinished. One that stops waiting later cannot undo the end:
    /// it fences it, so every transaction and read that begins afterwards
    /// waits for it to land.
    pub(crate) fn finish<'owner, R, L>(
        &'owner self,
        id: TxnId,
        key: &'owner K,
        last: L,
    ) -> impl Future<Output = Result<R, Unavailable>> + use<'owner, T, K, R, L>
    where
        R: MaybeSend + 'static,
        L: FinishCallback<T, R> + MaybeSend + 'static,
    {
        let prepared = self.prepare_finish(id, key, last);
        self.await_finish(id, key, false, prepared)
    }

    /// [`finish`](Self::finish) for a terminal commit whose outcome must not
    /// depend on the caller's wait: the commit begins even when its caller
    /// leaves first, while later transactions stay fenced until it lands.
    pub(crate) fn finish_detached<'owner, R, L>(
        &'owner self,
        id: TxnId,
        key: &'owner K,
        last: L,
    ) -> impl Future<Output = Result<R, Unavailable>> + use<'owner, T, K, R, L>
    where
        R: MaybeSend + 'static,
        L: FinishCallback<T, R> + MaybeSend + 'static,
    {
        let prepared = self.prepare_finish(id, key, last);
        self.await_finish(id, key, true, prepared)
    }

    fn prepare_finish<R, L>(
        &self,
        id: TxnId,
        key: &K,
        last: L,
    ) -> Option<(actor::Last<T>, regolith::sync::UnboundedReceiver<R>)>
    where
        R: MaybeSend + 'static,
        L: FinishCallback<T, R> + MaybeSend + 'static,
    {
        if !self.table(id).admits(id, key) {
            return None;
        }
        let (reply, answer) = unbounded();
        let last: actor::Last<T> = Box::new(move |txn, token| {
            Box::pin(async move {
                let _ = reply.try_send(last(txn, token).await);
            })
        });
        Some((last, answer))
    }

    fn enqueue_finish(
        &self,
        id: TxnId,
        key: &K,
        detached: bool,
        last: actor::Last<T>,
    ) -> Result<FenceOnDrop, Unavailable> {
        let table = self.table(id);
        if !table.admits(id, key) {
            return Err(Unavailable::NotFound);
        }
        let entry = table.take(id).ok_or(Unavailable::NotFound)?;
        // A request puts the transaction back before it answers, so the slot
        // is empty only while a request this end waits for is still running.
        let begun = detached || !entry.idle.is_empty();
        let fence = Fence::new(&self.fences);
        let fence_on_drop = FenceOnDrop(Some(Arc::clone(&fence)));
        let queued = entry.mailbox.try_send(Message::Finish {
            last,
            fence: Landing::new(fence),
            begun,
        });
        // Not kept while waiting: a message its owner never takes is then
        // dropped with the channel, and its reply and fence with it.
        drop(entry);
        match queued {
            Ok(()) => Ok(fence_on_drop),
            Err(_) => {
                fence_on_drop.disarm();
                Err(Unavailable::NotFound)
            }
        }
    }

    async fn await_finish<R>(
        &self,
        id: TxnId,
        key: &K,
        detached: bool,
        prepared: Option<(actor::Last<T>, regolith::sync::UnboundedReceiver<R>)>,
    ) -> Result<R, Unavailable>
    where
        R: MaybeSend + 'static,
    {
        let Some((last, answer)) = prepared else {
            return Err(Unavailable::NotFound);
        };
        let fence_on_drop = self.enqueue_finish(id, key, detached, last)?;
        let ended = answer.recv_async().await.ok_or(Unavailable::NotFound);
        fence_on_drop.disarm();
        ended
    }

    /// [`finish`](Self::finish), where `last` may decide on the transaction
    /// not to end it yet ([`Ending::Kept`]): it is put back on its owner for
    /// the same caller, under the same ID, for another end only. The end has
    /// begun, so a request, now as while it was out of the table, finds no
    /// transaction; a commit or a discard finds it, and an abandon or the idle
    /// sweep ends it. Nothing is fenced for a transaction that was kept.
    pub(crate) fn finish_unless<'owner, R, L>(
        &'owner self,
        id: TxnId,
        key: &'owner K,
        last: L,
    ) -> impl Future<Output = Result<R, Unavailable>> + use<'owner, T, K, R, L>
    where
        R: MaybeSend + 'static,
        L: FinishCallback<T, Ending<T, R>> + MaybeSend + 'static,
    {
        let shared = Arc::downgrade(&self.shared);
        let keeper = key.clone();
        self.finish(id, key, move |txn, token| {
            Box::pin(async move {
                match last(txn, token).await {
                    Ending::Ended(answer) => answer,
                    Ending::Kept(txn, answer) => {
                        reinstate(&shared, id, keeper, txn);
                        answer
                    }
                }
            })
        })
    }

    /// Lets go of transaction `id` of caller `key` without finishing it, at once and without
    /// waiting: it leaves its owner's table, so no later request finds it and
    /// it no longer counts, and its owner ends it unfinished after the
    /// requests already queued for it. A caller whose `key` does not own it
    /// changes nothing. Safe from any thread and with no runtime (a guard's
    /// destructor).
    pub(crate) fn abandon(&self, id: TxnId, key: &K) {
        let table = self.table(id);
        if table.admits(id, key) {
            table.abandon(id);
        }
    }

    /// [`abandon`](Self::abandon) for every transaction `key` owns, and says
    /// how many it let go.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn abandon_all_of(&self, key: &K) -> usize {
        self.shared
            .tables
            .iter()
            .map(|table| table.abandon_all_of(key))
            .sum()
    }

    /// Ends every transaction `openers` names that no request has used for at least `max_idle`,
    /// each after the requests queued before this sweep reached it, and says
    /// how many ended.
    pub(crate) async fn expire_idle(
        &self,
        openers: Openers,
        max_idle: Duration,
    ) -> Result<usize, Unavailable> {
        let sweeps = (0..self.workers()).map(|worker| {
            let shared = Arc::downgrade(&self.shared);
            self.place(Target::Worker(worker), "txn.sweep", move || async move {
                let Some(shared) = shared.upgrade() else {
                    return 0;
                };
                let (reply, answers) = unbounded();
                let asked = shared.tables[worker].send_all(openers, || Message::Expire {
                    max_idle,
                    reply: Some(reply.clone()),
                });
                drop(reply);
                shared.outcomes[worker].expire(openers, max_idle, Instant::now());
                drop(shared);
                let mut ended = 0;
                for _ in 0..asked {
                    match answers.recv_async().await {
                        Some(true) => ended += 1,
                        Some(false) => {}
                        None => break,
                    }
                }
                ended
            })
        });
        let mut ended = 0;
        for swept in futures::future::join_all(sweeps).await {
            ended += swept?;
        }
        Ok(ended)
    }

    /// How many transactions are open now, on every worker.
    pub(crate) fn len(&self) -> usize {
        self.shared.tables.iter().map(Table::len).sum()
    }

    /// The outcome `id` names for `key`: the live transaction's state, or its
    /// retained result. A stranger and an ID from another start find nothing.
    pub(crate) fn outcome(&self, id: TxnId, key: &K) -> Option<Outcome> {
        let owner = id.owner(self.workers());
        let outcomes = self.shared.outcomes[owner].of(key.remote());
        if self.shared.tables[owner].admits(id, key) {
            return outcomes.status(id).or(Some(Outcome::Open));
        }
        if outcomes.admitted(id, key) {
            return outcomes.status(id);
        }
        None
    }

    /// The status cell a commit or discard updates while ending `id` for
    /// `key`; none if the transaction is gone or another caller owns it.
    pub(crate) fn outcome_status(&self, id: TxnId, key: &K) -> Option<Arc<AtomicU8>> {
        let owner = id.owner(self.workers());
        if !self.shared.tables[owner].admits(id, key) {
            return None;
        }
        self.shared.outcomes[owner]
            .of(key.remote())
            .records
            .get(&id.key())
            .map(|record| Arc::clone(&record.status))
    }

    /// Queues `message` for transaction `id` of caller `key` on its owner and
    /// stays alive on that worker until `waiter` signals completion (or the
    /// message is rejected/dropped). Keeping the placed worker job alive until
    /// completion holds the worker's admission permits and load accounting,
    /// drains in-flight requests on graceful pool shutdown before stopping
    /// daemon actors, and isolates a cancelled caller's reply destructor from
    /// the transaction actor.
    async fn place_message(
        &self,
        id: TxnId,
        key: K,
        name: &'static str,
        bytes: usize,
        message: Message<T>,
        waiter: Arc<dyn ReplyEvent>,
    ) -> Result<bool, Unavailable> {
        let shared = Arc::downgrade(&self.shared);
        let owner = id.owner(self.workers());
        #[cfg(not(target_family = "wasm"))]
        let placed = self.place_with(
            Target::Worker(owner),
            Submit {
                name: Some(name),
                bytes: Some(bytes),
            },
            move || {
                let queued = shared.upgrade().is_some_and(|shared| {
                    shared.tables[owner].send_request(id, &key, message).is_ok()
                });
                async move {
                    if queued {
                        waiter.event().wait().await;
                    }
                    queued
                }
            },
        );
        #[cfg(target_family = "wasm")]
        let placed = {
            let _ = bytes;
            self.place(Target::Worker(owner), name, move || {
                let queued = shared.upgrade().is_some_and(|shared| {
                    shared.tables[owner].send_request(id, &key, message).is_ok()
                });
                async move {
                    if queued {
                        waiter.event().wait().await;
                    }
                    queued
                }
            })
        };
        placed.await
    }
}

impl<T, K> Drop for Owners<T, K>
where
    T: MaybeSend + 'static,
    K: OwnerKey,
{
    /// A registry that goes ends every transaction it owns.
    fn drop(&mut self) {
        self.shared.tables.iter().for_each(Table::abandon_all);
    }
}

/// While a finish waits: a caller that stops waiting fences the end it handed
/// over until the owner is done with it, and abandons it if it had not begun.
struct FenceOnDrop(Option<Arc<Fence>>);

impl FenceOnDrop {
    /// The finish got its answer: nothing is fenced.
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for FenceOnDrop {
    fn drop(&mut self) {
        if let Some(fence) = self.0.take() {
            fence.abandon();
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn named(name: &'static str) -> Submit {
    Submit {
        name: Some(name),
        bytes: None,
    }
}

/// A transaction whose ID is on its way to the caller that began it. Dropped
/// on the way, nobody can ever name the transaction, so it ends.
struct Unclaimed<T, K>
where
    T: MaybeSend + 'static,
    K: OwnerKey,
{
    id: TxnId,
    worker: usize,
    shared: Weak<Shared<T, K>>,
}

impl<T, K> Unclaimed<T, K>
where
    T: MaybeSend + 'static,
    K: OwnerKey,
{
    fn claim(mut self) -> TxnId {
        self.shared = Weak::new();
        self.id
    }
}

impl<T, K> Drop for Unclaimed<T, K>
where
    T: MaybeSend + 'static,
    K: OwnerKey,
{
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.tables[self.worker].abandon(self.id);
        }
    }
}

/// The index of the calling worker, which owns what it begins.
#[cfg(not(target_family = "wasm"))]
fn here() -> Result<usize, Unavailable> {
    workers::current_worker()
        .map(|worker| worker.index)
        .ok_or(Unavailable::Pool(workers::Error::NotOnWorker))
}

/// How an end that may keep its transaction came out.
pub(crate) enum Ending<T, R> {
    /// The transaction ended, with this answer.
    Ended(R),
    /// The transaction was not ended: it goes back to its owner, and the
    /// caller gets the answer.
    Kept(T, R),
}

/// Puts `txn` back on the calling worker, its owner, as transaction `id` of
/// the caller `key`, with a new task and mailbox, taking no further request.
/// A pool that cannot start the task discards it.
fn reinstate<T, K>(shared: &Weak<Shared<T, K>>, id: TxnId, key: K, txn: T)
where
    T: MaybeSend + 'static,
    K: OwnerKey,
{
    let Some(tables) = shared.upgrade() else {
        return;
    };
    let worker = id.owner(tables.tables.len());
    let (mailbox, inbox) = unbounded();
    let idle = Arc::new(ArrayQueue::new(1));
    // The slot is new and holds one: the push cannot find it full.
    let _ = idle.push(txn);
    let remote = key.remote();
    tables.tables[worker].insert(
        id,
        Entry {
            mailbox,
            idle: Arc::clone(&idle),
            key,
            ending: true,
        },
    );
    let status = tables.outcomes[worker]
        .of(remote)
        .cell(id)
        .unwrap_or_else(|| Arc::new(AtomicU8::new(Outcome::Open as u8)));
    let actor = actor::own(idle, id, worker, remote, inbox, shared.clone(), status);
    if start(actor).is_err() {
        tables.tables[worker].abandon(id);
        tables.outcomes[worker]
            .of(remote)
            .mark(id, Outcome::Aborted, Instant::now());
    }
}

/// The page's thread is the one worker, whether or not it is driving the
/// pool when a transaction begins.
#[cfg(target_family = "wasm")]
fn here() -> Result<usize, Unavailable> {
    Ok(0)
}

/// Starts a transaction's actor on the calling worker, as a daemon: pool
/// shutdown does not wait for it, and it is dropped (its transaction
/// discarded) when the worker stops.
#[cfg(not(target_family = "wasm"))]
fn start<F>(actor: F) -> Result<(), workers::Error>
where
    F: Future<Output = ()> + 'static,
{
    workers::spawn_daemon(actor)
}

/// On the page's worker the actor is one of its daemons; called while the
/// page itself runs (a test, a call that did not come through the pool) the
/// browser's executor runs it, on the same thread.
#[cfg(target_family = "wasm")]
fn start<F>(actor: F) -> Result<(), workers::Error>
where
    F: Future<Output = ()> + 'static,
{
    if workers::on_worker() {
        return workers::spawn_daemon(actor);
    }
    drop(n0_future::task::spawn(actor));
    Ok(())
}

pub(crate) trait BeginCallback<T, Fut, E>: FnOnce(TxnId) -> Fut
where
    T: MaybeSend + 'static,
    Fut: Future<Output = Result<T, E>> + 'static,
    E: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T, Fut, E> BeginCallback<T, Fut, E> for CallbackImplementation
where
    T: MaybeSend + 'static,
    Fut: Future<Output = Result<T, E>> + 'static,
    E: MaybeSend + 'static,
    CallbackImplementation: FnOnce(TxnId) -> Fut + ?Sized,
{
}

pub(crate) trait RunCallback<T, R>:
    for<'input> FnOnce(&'input mut T) -> LocalBoxFuture<'input, R>
where
    T: MaybeSend + 'static,
    R: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T, R> RunCallback<T, R> for CallbackImplementation
where
    T: MaybeSend + 'static,
    R: MaybeSend + 'static,
    CallbackImplementation: for<'input> FnOnce(&'input mut T) -> LocalBoxFuture<'input, R> + ?Sized,
{
}

pub(crate) trait FinishCallback<T, R>:
    FnOnce(T, CommitToken) -> LocalBoxFuture<'static, R>
where
    T: MaybeSend + 'static,
    R: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T, R> FinishCallback<T, R> for CallbackImplementation
where
    T: MaybeSend + 'static,
    R: MaybeSend + 'static,
    CallbackImplementation: FnOnce(T, CommitToken) -> LocalBoxFuture<'static, R> + ?Sized,
{
}

/// Hook run on a transaction after its request finishes and before it returns
/// to its idle slot.
pub(crate) type AfterRun<T> = fn(&mut T);

#[cfg(not(target_family = "wasm"))]
trait ReplyEvent: Send + Sync + 'static {
    fn event(&self) -> &Event;
}

#[cfg(target_family = "wasm")]
trait ReplyEvent: 'static {
    fn event(&self) -> &Event;
}

struct Reply<R> {
    value: ArrayQueue<R>,
    done: Event,
}

impl<R> Reply<R> {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            value: ArrayQueue::new(1),
            done: Event::new(),
        })
    }
}

impl<R> ReplyEvent for Reply<R>
where
    R: MaybeSend + 'static,
{
    fn event(&self) -> &Event {
        &self.done
    }
}

/// Signals `done` whenever a request finishes, panics, or is dropped unrun so
/// the waiting worker job always settles.
struct ReplyGuard<R> {
    reply: Arc<Reply<R>>,
}

impl<R> ReplyGuard<R> {
    fn new(reply: Arc<Reply<R>>) -> Self {
        Self { reply }
    }

    fn send(self, answer: R) {
        let _ = self.reply.value.push(answer);
    }
}

impl<R> Drop for ReplyGuard<R> {
    fn drop(&mut self) {
        self.reply.done.set();
    }
}

/// Returns `txn` to its idle slot before sending `answer`, keeping queue and
/// reply-event code out of every closure instantiation.
#[inline(never)]
fn finish_run<T, R>(txn: T, idle: &ArrayQueue<T>, reply: ReplyGuard<R>, answer: R) {
    // Idle again before the answer goes out, so a caller
    // that has it finds no request running (`finish`).
    let _ = idle.push(txn);
    reply.send(answer);
}

/// Runs `after`, then returns `txn` to its idle slot before sending `answer`.
#[inline(never)]
fn finish_run_after<T, R>(
    mut txn: T,
    after: AfterRun<T>,
    idle: &ArrayQueue<T>,
    reply: ReplyGuard<R>,
    answer: R,
) {
    after(&mut txn);
    finish_run(txn, idle, reply, answer);
}

/// A request message prepared on the caller, ready to route to its owner worker.
pub(crate) struct PreparedRun<T, K, R>
where
    T: MaybeSend + 'static,
    K: OwnerKey,
    R: MaybeSend + 'static,
{
    id: TxnId,
    key: K,
    bytes: usize,
    message: Message<T>,
    reply: Arc<Reply<R>>,
}

pub(crate) trait RunAsyncCallback<T, R>:
    for<'input> AsyncFnOnce(&'input mut T) -> R
where
    T: MaybeSend + 'static,
    R: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T, R> RunAsyncCallback<T, R> for CallbackImplementation
where
    T: MaybeSend + 'static,
    R: MaybeSend + 'static,
    CallbackImplementation: for<'input> AsyncFnOnce(&'input mut T) -> R + ?Sized,
{
}

#[cfg(test)]
mod tests;
