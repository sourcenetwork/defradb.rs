//! Subscription handle for receiving events.

#[cfg(feature = "channel")]
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
#[cfg(feature = "channel")]
use std::sync::{Arc, Weak};

#[cfg(feature = "channel")]
use async_channel::Receiver;

#[cfg(feature = "channel")]
use crate::event::Message;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TryRecvError {
    #[error("event subscription is empty")]
    Empty,
    #[error("event subscription is disconnected")]
    Disconnected,
}

/// Where a bus keeps its subscribers, as far as a subscription needs: it
/// removes its own entry when its last handle is dropped.
#[cfg(feature = "channel")]
pub(crate) trait Unregister: Send + Sync {
    /// Remove subscriber `id` and close its queue; absent is fine.
    fn unregister(&self, id: u64);
}

/// A raw subscription's place on its bus. Dropping it takes the subscriber
/// off the bus, so every way a subscription ends (a refused open, a client
/// that disconnects, a stream that completes) releases it without waiting for
/// a later publish to find its closed queue.
///
/// It holds the bus's table weakly: a subscription must not keep the
/// subscribers' senders alive past the bus, or dropping the bus would no
/// longer end the receivers it still holds.
#[cfg(feature = "channel")]
pub(crate) struct Registration {
    id: u64,
    bus: Weak<dyn Unregister>,
}

#[cfg(feature = "channel")]
impl Registration {
    pub(crate) fn new(id: u64, bus: Weak<dyn Unregister>) -> Self {
        Self { id, bus }
    }
}

#[cfg(feature = "channel")]
impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(bus) = self.bus.upgrade() {
            bus.unregister(self.id);
        }
    }
}

/// The receiving half of a raw event subscription.
///
/// The bus accepts a message only while the subscription holds fewer than its
/// configured buffer size, so a subscriber
/// queues at most that many and allocates only for the ones it queues, never
/// for the bound. Taking a message releases its slot, which is what lets the
/// next one in.
#[cfg(feature = "channel")]
pub struct SubscriptionReceiver {
    receiver: Receiver<Message>,
    /// Messages accepted for this subscription and not yet taken.
    queued: Arc<AtomicUsize>,
    /// Shared with the bus for the lifetime of the queue, including after conversion.
    dropped_count: Arc<AtomicU64>,
    /// Taken off the bus when this receiver is dropped; `None` for a
    /// subscription no bus holds.
    _registration: Option<Registration>,
}

#[cfg(feature = "channel")]
impl SubscriptionReceiver {
    pub(crate) fn new(
        receiver: Receiver<Message>,
        queued: Arc<AtomicUsize>,
        dropped_count: Arc<AtomicU64>,
    ) -> Self {
        Self {
            receiver,
            queued,
            dropped_count,
            _registration: None,
        }
    }

    /// This receiver, whose drop takes `registration`'s subscriber off its bus.
    pub(crate) fn registered(mut self, registration: Registration) -> Self {
        self._registration = Some(registration);
        self
    }

    /// Receive the next message.
    ///
    /// Returns `None` if the subscription is closed.
    pub async fn recv(&self) -> Option<Message> {
        let message = self.receiver.recv().await.ok()?;
        self.release();
        Some(message)
    }

    /// Try to receive a message without blocking.
    pub fn try_recv(&self) -> crate::Result<Message> {
        let message = self.receiver.try_recv().map_err(|error| match error {
            async_channel::TryRecvError::Empty => TryRecvError::Empty,
            async_channel::TryRecvError::Closed => TryRecvError::Disconnected,
        })?;
        self.release();
        Ok(message)
    }

    /// Read how many messages this subscription lost, including before conversion.
    pub fn dropped_count(&self) -> u64 {
        self.dropped_count.load(Ordering::Relaxed)
    }

    /// Return and clear the drop count. A nonzero count calls for a resync.
    pub fn check_and_reset_dropped(&self) -> u64 {
        self.dropped_count.swap(0, Ordering::Relaxed)
    }

    fn release(&self) {
        let _ = self
            .queued
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |queued| {
                queued.checked_sub(1)
            });
    }
}

#[cfg(feature = "channel")]
impl std::fmt::Debug for SubscriptionReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubscriptionReceiver")
            .field("queued", &self.queued.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

/// Subscription to events from the event bus.
///
/// Provides access to a channel of messages and the subscription ID
/// for unsubscribing. The number of buffered messages is bounded, so a
/// subscriber that never reads cannot exhaust memory.
///
/// When the `channel` feature is disabled, this is a stub that never receives messages.
pub struct Subscription {
    /// Unique subscription identifier.
    id: u64,
    /// Receiver channel for messages.
    #[cfg(feature = "channel")]
    receiver: SubscriptionReceiver,
}

impl Subscription {
    /// Create a new subscription with the given ID and receiver.
    #[cfg(feature = "channel")]
    pub(crate) fn new(id: u64, receiver: Receiver<Message>) -> Self {
        Self::with_receiver(
            id,
            SubscriptionReceiver::new(
                receiver,
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicU64::new(0)),
            ),
        )
    }

    /// Create a closed subscription for builds without channel support.
    #[cfg(not(feature = "channel"))]
    pub(crate) fn closed() -> Self {
        Self { id: 0 }
    }

    #[cfg(feature = "channel")]
    pub(crate) fn with_receiver(id: u64, receiver: SubscriptionReceiver) -> Self {
        Self { id, receiver }
    }

    /// Get the subscription ID.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Receive the next message.
    ///
    /// Returns `None` if the subscription is closed.
    #[cfg(feature = "channel")]
    pub async fn recv(&mut self) -> Option<Message> {
        self.receiver.recv().await
    }

    /// Try to receive a message without blocking.
    ///
    /// Returns `Ok(msg)` if a message is available,
    /// `Err(TryRecvError::Empty)` if no message is available,
    /// or `Err(TryRecvError::Disconnected)` if the subscription is closed.
    #[cfg(feature = "channel")]
    pub fn try_recv(&mut self) -> crate::Result<Message> {
        self.try_take()
    }

    /// [`try_recv`](Self::try_recv) through a shared reference: a handle
    /// several threads poll needs no lock around it, and each message goes
    /// to exactly one of them.
    #[cfg(feature = "channel")]
    pub fn try_take(&self) -> crate::Result<Message> {
        self.receiver.try_recv()
    }

    /// Convert into the underlying receiver, which reads with
    /// [`SubscriptionReceiver::recv`] and [`SubscriptionReceiver::try_recv`].
    #[cfg(feature = "channel")]
    pub fn into_receiver(self) -> SubscriptionReceiver {
        self.receiver
    }

    /// Check if any messages have been dropped due to buffer overflow.
    ///
    /// Returns the number of messages dropped since the last check.
    /// Resets the counter to zero after reading.
    ///
    /// When this returns a non-zero value, the client should consider
    /// re-fetching the full state to ensure consistency.
    pub fn check_and_reset_dropped(&self) -> u64 {
        #[cfg(feature = "channel")]
        {
            self.receiver.check_and_reset_dropped()
        }
        #[cfg(not(feature = "channel"))]
        {
            0
        }
    }

    /// Get the current dropped count without resetting.
    pub fn dropped_count(&self) -> u64 {
        #[cfg(feature = "channel")]
        {
            self.receiver.dropped_count()
        }
        #[cfg(not(feature = "channel"))]
        {
            0
        }
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[path = "subscription_tests.rs"]
mod tests;
