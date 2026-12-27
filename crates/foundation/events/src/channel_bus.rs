//! Channel-based event bus implementation.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use async_channel::{Sender, TrySendError};
use kovan::Atom;
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};

use crate::bus::Bus;
use crate::document_changes::{ChangePublisher, DocumentChangeSubscription};
use crate::event::{EventName, Message};
use crate::subscription::{
    LossCounter, Registration, Subscription, SubscriptionReceiver, Unregister,
};

/// Configuration for the channel-based event bus.
#[derive(Debug, Clone)]
pub struct ChannelBusConfig {
    /// The most messages one raw subscriber may hold unread, and the maximum
    /// number of distinct pending documents for current-state observers.
    /// A raw subscriber allocates for the messages it queues, never for this
    /// bound. When the bound is reached, new messages are dropped with a
    /// warning.
    /// Default: 4096
    pub event_buffer_size: usize,
    /// Whether to send a resync signal when messages are dropped due to buffer overflow.
    /// When enabled, a special "resync_needed" flag is tracked per subscriber.
    /// Default: true
    pub signal_resync_on_overflow: bool,
}

impl Default for ChannelBusConfig {
    fn default() -> Self {
        Self {
            event_buffer_size: 4096,
            signal_resync_on_overflow: true,
        }
    }
}

impl ChannelBusConfig {
    /// Create a new configuration with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the event buffer size.
    pub fn with_event_buffer_size(mut self, size: usize) -> Self {
        self.event_buffer_size = size;
        self
    }
}

/// Why a subscriber did not take a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotTaken {
    /// Below no bound: the subscriber's queue is at `event_buffer_size`.
    Full(u64),
    /// The subscriber's channel closed.
    Closed,
}

/// Subscriber entry with a lazily allocated queue and event filter.
#[derive(Clone)]
struct Subscriber {
    /// Messages accepted for this subscriber and not yet taken. A message is
    /// accepted only while this is below the bus's buffer size, so the bound
    /// is the same as a bounded channel's, but only the queued messages hold
    /// memory.
    queue: Sender<Message>,
    queued: Arc<AtomicUsize>,
    /// Events this subscriber is interested in.
    events: Vec<EventName>,
    /// Shared count of messages dropped due to buffer overflow.
    /// Used to signal clients that they may need to resync.
    dropped_count: Arc<LossCounter>,
    close_on_overflow: bool,
}

impl Subscriber {
    /// Accept `msg` if the subscriber is below its bound.
    ///
    /// The count is claimed before the message is queued, as a bounded
    /// channel claims its slot before writing it, so two publishers racing at
    /// the bound drop the same message a bounded channel would.
    fn try_send(&self, msg: Message, capacity: usize) -> Result<(), NotTaken> {
        // A receiver dropped while its queue is full never releases a slot,
        // so the bound alone would report `Full` forever and keep it
        // registered.
        if self.queue.is_closed() {
            return Err(NotTaken::Closed);
        }
        if self
            .queued
            .try_update(Ordering::AcqRel, Ordering::Acquire, |queued| {
                (queued < capacity).then_some(queued + 1)
            })
            .is_err()
        {
            return Err(self.record_overflow());
        }
        if let Err(TrySendError::Closed(_)) = self.queue.try_send(msg) {
            // The receiver is gone: the slot reserved above will never be
            // released by a take.
            let _ = self
                .queued
                .try_update(Ordering::AcqRel, Ordering::Relaxed, |queued| {
                    queued.checked_sub(1)
                });
            return Err(NotTaken::Closed);
        }
        Ok(())
    }

    fn close(&self) {
        self.dropped_count.close();
        self.queue.close();
    }

    fn record_overflow(&self) -> NotTaken {
        if self.queue.is_closed() {
            return NotTaken::Closed;
        }
        let Some(previous) = self.dropped_count.record() else {
            return NotTaken::Closed;
        };
        if self.close_on_overflow {
            self.close();
        }
        NotTaken::Full(previous)
    }
}

/// Channel-based event bus using runtime-neutral async channels.
///
/// Each subscriber has a buffer bounded by [`ChannelBusConfig::event_buffer_size`].
/// Messages are fan-out to all matching subscribers.
/// When a subscriber's buffer is at its bound, messages are dropped
/// (non-blocking).
pub struct ChannelBus {
    /// Counter for generating unique subscription IDs.
    next_id: AtomicU64,
    /// Active subscribers indexed by ID.
    subscribers: Arc<Atom<RapidHashMap<u64, Subscriber>>>,
    document_observers: Atom<RapidHashMap<u64, ChangePublisher>>,
    /// Whether the bus is closed.
    closed: AtomicBool,
    /// Configuration for the bus.
    config: ChannelBusConfig,
}

impl ChannelBus {
    /// Create a new channel-based event bus with default configuration.
    pub fn new() -> Self {
        Self::with_config(ChannelBusConfig::default())
    }

    /// Create a new channel-based event bus with custom configuration.
    pub fn with_config(config: ChannelBusConfig) -> Self {
        Self {
            next_id: AtomicU64::new(1),
            subscribers: Arc::new(Atom::new(RapidHashMap::new())),
            document_observers: Atom::new(RapidHashMap::new()),
            closed: AtomicBool::new(false),
            config,
        }
    }

    /// Get the number of active subscribers.
    pub fn subscriber_count(&self) -> usize {
        self.subscribers.load().len() + self.document_observers.load().len()
    }

    /// Get the current configuration.
    pub fn config(&self) -> &ChannelBusConfig {
        &self.config
    }
}

impl Default for ChannelBus {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ChannelBus {
    fn drop(&mut self) {
        self.close();
    }
}

impl Bus for ChannelBus {
    fn publish(&self, msg: Message) {
        if self.closed.load(Ordering::Acquire) {
            tracing::debug!(event = %msg.name, "Bus closed, dropping message");
            return;
        }

        if let Some(update) = msg.as_update() {
            self.publish_to_observers(|observer| observer.publish(update));
        }

        self.publish_raw(msg);
    }

    fn publish_batch(&self, messages: Vec<Message>) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        self.publish_to_observers(|observer| {
            observer.publish_batch(messages.iter().filter_map(Message::as_update))
        });
        for message in messages {
            self.publish_raw(message);
        }
    }

    fn subscribe(&self, events: &[EventName]) -> Subscription {
        self.subscribe_raw(events, false)
    }

    fn subscribe_closing_on_overflow(&self, events: &[EventName]) -> Subscription {
        self.subscribe_raw(events, true)
    }

    fn unsubscribe(&self, sub_id: u64) {
        // Explicitly close the channel: removal only drops this map's clone,
        // and the map's own epoch reclamation can keep the original sender
        // alive well after this call returns, so a waiting `recv` would
        // never otherwise see it close.
        self.document_observers.rcu(|old| {
            let mut m = old.clone();
            if let Some(observer) = m.remove(&sub_id) {
                observer.close();
            }
            m
        });
        self.subscribers.unregister(sub_id);
        tracing::debug!(sub_id, "Unsubscribed");
    }

    fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // Same reasoning as `unsubscribe`: close every channel explicitly
        // before dropping the maps that held them.
        self.subscribers.rcu(|old| {
            for subscriber in old.values() {
                subscriber.close();
            }
            RapidHashMap::new()
        });
        let old_observers = self.document_observers.swap(RapidHashMap::new());
        for observer in old_observers.values() {
            observer.close();
        }
        tracing::info!("Event bus closed");
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn subscribe_document_changes(&self) -> DocumentChangeSubscription {
        self.observe_document_changes(None)
    }

    fn subscribe_collection_changes(
        &self,
        collection_ids: Vec<String>,
    ) -> DocumentChangeSubscription {
        self.observe_document_changes(Some(collection_ids.into_iter().collect()))
    }
}

impl ChannelBus {
    fn observe_document_changes(
        &self,
        collections: Option<RapidHashSet<String>>,
    ) -> DocumentChangeSubscription {
        if self.closed.load(Ordering::Acquire) {
            return DocumentChangeSubscription::closed();
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (publisher, subscription) =
            DocumentChangeSubscription::new(id, self.config.event_buffer_size, collections);

        // Re-checked inside the closure: if `close()` clears the map between
        // our check above and this commit, the retry sees `closed` true and
        // skips the insert, so no observer survives a closed bus.
        let inserted = Cell::new(false);
        self.document_observers.rcu(|old| {
            if self.closed.load(Ordering::Acquire) {
                inserted.set(false);
                return old.clone();
            }
            inserted.set(true);
            let mut m = old.clone();
            m.insert(id, publisher.clone());
            m
        });

        if inserted.get() {
            subscription
        } else {
            DocumentChangeSubscription::closed()
        }
    }
}

impl ChannelBus {
    /// Deliver messages to document-change observers, pruning any found closed.
    fn publish_to_observers(&self, mut deliver: impl PublishToObserversCallback) {
        let observers = self.document_observers.load();
        let mut dead: Vec<u64> = Vec::new();
        for (id, observer) in observers.iter() {
            if observer.is_closed() {
                dead.push(*id);
                continue;
            }
            deliver(observer);
        }
        drop(observers);

        if !dead.is_empty() {
            self.document_observers.rcu(|old| {
                let mut m = old.clone();
                for id in &dead {
                    if let Some(subscriber) = m.remove(id) {
                        subscriber.close();
                    }
                }
                m
            });
        }
    }

    fn publish_raw(&self, msg: Message) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        // Collect dead subscriber IDs for lazy cleanup
        let mut dead_subs: Vec<u64> = Vec::new();

        let subscribers = self.subscribers.load();
        let sub_count = subscribers.len();
        let mut delivered = 0;
        let mut dropped = 0;
        let mut buffer_full = 0;

        for (id, subscriber) in subscribers.iter() {
            // Check if subscriber is interested in this event
            let interested = subscriber.events.iter().any(|e| e.matches(&msg.name));
            if !interested {
                continue;
            }

            match subscriber.try_send(msg.clone(), self.config.event_buffer_size) {
                Ok(()) => delivered += 1,
                Err(NotTaken::Full(prev_dropped)) => {
                    // Buffer full - track dropped count for resync signaling
                    tracing::warn!(
                        sub_id = *id,
                        event = %msg.name,
                        total_dropped = prev_dropped + 1,
                        "Subscriber buffer full, dropping message (client may need to resync)"
                    );
                    buffer_full += 1;
                }
                Err(NotTaken::Closed) => {
                    // Subscriber channel closed, mark for cleanup
                    tracing::debug!(
                        sub_id = *id,
                        "Subscriber channel closed, marking for cleanup"
                    );
                    dead_subs.push(*id);
                    dropped += 1;
                }
            }
        }

        // Release the snapshot before the cleanup RCU below.
        drop(subscribers);

        // Lazy cleanup: remove dead subscribers
        if !dead_subs.is_empty() {
            self.subscribers.rcu(|old| {
                let mut m = old.clone();
                for id in &dead_subs {
                    if let Some(subscriber) = m.remove(id) {
                        subscriber.close();
                    }
                }
                m
            });
            tracing::info!(
                cleaned_up = dead_subs.len(),
                remaining = self.subscribers.load().len(),
                "Cleaned up dead subscribers"
            );
        }

        if matches!(
            msg.name,
            EventName::MergeComplete | EventName::ReplicatorCompleted
        ) {
            tracing::debug!(
                event = %msg.name,
                sub_count,
                delivered,
                dropped,
                buffer_full,
                "Published event"
            );
        }
    }

    fn subscribe_raw(&self, events: &[EventName], close_on_overflow: bool) -> Subscription {
        if self.closed.load(Ordering::Acquire) {
            // Return a subscription with a closed channel
            let (_tx, rx) = async_channel::bounded(1);
            return Subscription::new(0, rx);
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        // Unbounded on the queue and bounded by the subscriber's own count:
        // the bound is `config.event_buffer_size`, but an idle subscriber
        // holds no slots at all.
        let (tx, rx) = async_channel::unbounded();

        // Create shared dropped counter for both Subscriber and Subscription
        let dropped_count = Arc::new(LossCounter::default());
        let queued = Arc::new(AtomicUsize::new(0));

        let subscriber = Subscriber {
            queue: tx,
            queued: queued.clone(),
            events: events.to_vec(),
            dropped_count: dropped_count.clone(),
            close_on_overflow,
        };

        // Re-checked inside the closure: see `subscribe_document_changes`.
        let inserted = Cell::new(false);
        self.subscribers.rcu(|old| {
            if self.closed.load(Ordering::Acquire) {
                inserted.set(false);
                return old.clone();
            }
            inserted.set(true);
            let mut m = old.clone();
            m.insert(id, subscriber.clone());
            m
        });

        if !inserted.get() {
            let (_tx, rx) = async_channel::bounded(1);
            return Subscription::new(0, rx);
        }

        tracing::debug!(
            sub_id = id,
            events = ?events,
            buffer_size = self.config.event_buffer_size,
            "New subscription"
        );

        let table: Weak<Atom<RapidHashMap<u64, Subscriber>>> = Arc::downgrade(&self.subscribers);
        let table: Weak<dyn Unregister> = table;
        Subscription::with_dropped_counter(
            id,
            SubscriptionReceiver::new(rx, queued).registered(Registration::new(id, table)),
            dropped_count,
        )
    }
}

impl Unregister for Atom<RapidHashMap<u64, Subscriber>> {
    fn unregister(&self, id: u64) {
        // Most callers unsubscribe explicitly before the drop: skip the map
        // copy when the entry is already gone.
        if !self.load().contains_key(&id) {
            return;
        }
        self.rcu(|old| {
            let mut m = old.clone();
            if let Some(subscriber) = m.remove(&id) {
                subscriber.close();
            }
            m
        });
    }
}

trait PublishToObserversCallback: FnMut(&ChangePublisher) {}

impl<CallbackImplementation> PublishToObserversCallback for CallbackImplementation where
    CallbackImplementation: FnMut(&ChangePublisher) + ?Sized
{
}

#[cfg(test)]
#[path = "../tests/unit/channel_bus.rs"]
mod tests;
