//! A worker's own transactions: the mailbox of each, with the key of the
//! caller that owns it, by ID, and the sequence its IDs are drawn from. The
//! worker inserts and removes its own entries. The edge reads an entry to
//! turn a foreign caller away without a hop, and an abandon takes an entry
//! out at once (so no later request finds it) and queues the abandon for the
//! worker behind what is already there.
//!
//! The map drops a removed mailbox only when its reclamation runs, so nothing
//! here relies on a mailbox closing: the end of a transaction is always a
//! message.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use defra_core::thread_bounds::MaybeSend;
use rapidhash::fast::RandomState;
use regolith::sync::{ArrayQueue, HopscotchMap, UnboundedSender};

use super::actor::Message;
use super::TxnId;

/// One transaction's place in its owner's table.
pub(super) struct Entry<T, K>
where
    T: 'static,
{
    pub(super) mailbox: UnboundedSender<Message<T>>,
    /// The transaction while no request is using it, so an abandon drops it
    /// at once.
    pub(super) idle: Arc<ArrayQueue<T>>,
    /// Who may use the transaction.
    pub(super) key: K,
    /// An end began and kept it: only another end (a commit or a discard)
    /// finds it, never a request.
    pub(super) ending: bool,
    pub(super) activity: Arc<Activity>,
}

/// What the edge and a transaction's owner know about it without a message.
#[derive(Default)]
pub(crate) struct Activity {
    /// The holds on the transaction: while there is one the idle sweep
    /// leaves it alone.
    holds: AtomicUsize,
    /// The transaction registered something to announce once it commits. Set
    /// on the owner as the write runs; a statement rolled back puts back what
    /// it was when the statement began.
    announces: AtomicBool,
}

impl Activity {
    /// The transaction's commit will announce something.
    pub(crate) fn note_announcement(&self) {
        self.announces.store(true, Ordering::SeqCst);
    }

    /// The transaction's commit will announce something.
    pub(crate) fn announces(&self) -> bool {
        self.announces.load(Ordering::SeqCst)
    }

    /// Puts [`Self::announces`] back to what it was when a statement now
    /// rolled back began: what the statement registered is gone with it. Only
    /// the owner, which runs statements, calls this.
    pub(crate) fn restore_announcement(&self, announces: bool) {
        self.announces.store(announces, Ordering::SeqCst);
    }

    /// Whether something keeps the transaction from the idle sweep.
    pub(super) fn held(&self) -> bool {
        self.holds.load(Ordering::SeqCst) != 0
    }
}

/// Keeps a transaction from the idle sweep until dropped.
pub(crate) struct Hold(Arc<Activity>);

impl Hold {
    /// Whether the transaction's commit will announce something, going by
    /// what has been registered so far. A write still on its way, in its
    /// owner's mailbox or running, may register later.
    pub(crate) fn announces(&self) -> bool {
        self.0.announces()
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.holds.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<T, K> Clone for Entry<T, K>
where
    T: 'static,
    K: Clone,
{
    fn clone(&self) -> Self {
        Self {
            mailbox: self.mailbox.clone(),
            idle: Arc::clone(&self.idle),
            key: self.key.clone(),
            ending: self.ending,
            activity: Arc::clone(&self.activity),
        }
    }
}

pub(super) struct Table<T, K>
where
    T: 'static,
    K: 'static,
{
    next: AtomicU64,
    entries: HopscotchMap<(u64, u64), Entry<T, K>, RandomState>,
}

impl<T, K> Table<T, K>
where
    T: MaybeSend + 'static,
    K: Clone + PartialEq + Send + 'static,
{
    pub(super) fn new() -> Self {
        Self {
            next: AtomicU64::new(0),
            entries: HopscotchMap::with_hasher(RandomState::default()),
        }
    }

    /// The next sequence number for an ID.
    pub(super) fn draw(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub(super) fn insert(&self, id: TxnId, entry: Entry<T, K>) {
        self.entries.insert(id.key(), entry);
    }

    /// Whether transaction `id` is here, owned by `key`, and takes requests:
    /// no end kept it.
    pub(super) fn runs(&self, id: TxnId, key: &K) -> bool {
        self.entries
            .get(&id.key())
            .is_some_and(|entry| entry.key == *key && !entry.ending)
    }

    /// Whether transaction `id` is here and owned by `key`.
    pub(super) fn admits(&self, id: TxnId, key: &K) -> bool {
        self.entries
            .get(&id.key())
            .is_some_and(|entry| entry.key == *key)
    }

    /// Holds transaction `id` for its owner `key`; none if it is not here.
    pub(super) fn hold(&self, id: TxnId, key: &K) -> Option<Hold> {
        let entry = self.entries.get(&id.key())?;
        (entry.key == *key).then(|| {
            entry.activity.holds.fetch_add(1, Ordering::SeqCst);
            Hold(Arc::clone(&entry.activity))
        })
    }

    /// What transaction `id`, owned by `key`, shares with its owner.
    pub(super) fn activity(&self, id: TxnId, key: &K) -> Option<Arc<Activity>> {
        let entry = self.entries.get(&id.key())?;
        (entry.key == *key).then(|| Arc::clone(&entry.activity))
    }

    /// Queues the request `message` for transaction `id`, owned by `key`;
    /// hands it back when the transaction is not here, is another caller's,
    /// or was kept by an end that began. The one lookup that picks the
    /// mailbox decides admission: an end that puts the transaction back
    /// between an earlier check and this one is seen here. A request queued
    /// before an end runs before it, in the mailbox's order.
    pub(super) fn send_request(
        &self,
        id: TxnId,
        key: &K,
        message: Message<T>,
    ) -> Result<(), Message<T>> {
        match self.entries.get(&id.key()) {
            Some(entry) if entry.key == *key && !entry.ending => entry.mailbox.try_send(message),
            _ => Err(message),
        }
    }

    /// Queues one message, built per transaction, for every transaction here.
    pub(super) fn send_all(&self, mut message: impl SendAllCallback<T>) -> usize {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.mailbox.try_send(message()).is_ok())
            .count()
    }

    /// Takes transaction `id` out of the table. The first to take it ends
    /// it; every later request, and a racing end, finds none.
    pub(super) fn take(&self, id: TxnId) -> Option<Entry<T, K>> {
        self.entries.remove(&id.key())
    }

    /// Takes transaction `id` out of the table and lets it go: an idle
    /// transaction is dropped here and now, one a request is using is dropped
    /// by its task once that request is done.
    pub(super) fn abandon(&self, id: TxnId) {
        if let Some(entry) = self.take(id) {
            drop(entry.idle.pop());
            let _ = entry.mailbox.try_send(Message::Abandon);
        }
    }

    /// [`abandon`](Self::abandon) for every transaction here.
    pub(super) fn abandon_all(&self) {
        for id in self.entries.keys() {
            self.abandon(TxnId::from_key(id));
        }
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

pub(super) trait SendAllCallback<T>: FnMut() -> Message<T>
where
    T: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T> SendAllCallback<T> for CallbackImplementation
where
    T: MaybeSend + 'static,
    CallbackImplementation: FnMut() -> Message<T> + ?Sized,
{
}

#[cfg(test)]
mod admission_tests {
    use super::*;

    fn entry(
        ending: bool,
    ) -> (
        Entry<(), &'static str>,
        regolith::sync::UnboundedReceiver<Message<()>>,
    ) {
        let (mailbox, inbox) = regolith::sync::unbounded();
        (
            Entry {
                mailbox,
                idle: Arc::new(ArrayQueue::new(1)),
                key: "owner",
                ending,
                activity: Arc::default(),
            },
            inbox,
        )
    }

    #[test]
    fn a_request_reaches_only_an_entry_that_takes_requests() {
        let table = Table::new();
        let id = TxnId::from_key((0, 7));
        let (open, open_inbox) = entry(false);
        table.insert(id, open);
        assert!(table.send_request(id, &"owner", Message::Abandon).is_ok());
        assert!(open_inbox.try_recv().is_some());
        assert!(table.send_request(id, &"other", Message::Abandon).is_err());
        // An end took the entry and put it back for another end only.
        let (kept, kept_inbox) = entry(true);
        table.insert(id, kept);
        assert!(table.send_request(id, &"owner", Message::Abandon).is_err());
        assert!(kept_inbox.try_recv().is_none());
    }
}
