//! Subscription handle for receiving events.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(feature = "channel")]
use std::sync::Weak;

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
    queued: Arc<LossCounter>,
    /// Taken off the bus when this receiver is dropped; `None` for a
    /// subscription no bus holds.
    _registration: Option<Registration>,
}

#[cfg(feature = "channel")]
impl SubscriptionReceiver {
    pub(crate) fn new(receiver: Receiver<Message>, queued: Arc<LossCounter>) -> Self {
        Self {
            receiver,
            queued,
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

    fn release(&self) {
        self.queued.release();
    }
}

#[cfg(feature = "channel")]
impl std::fmt::Debug for SubscriptionReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubscriptionReceiver")
            .field("queued", &self.queued.queued())
            .finish_non_exhaustive()
    }
}

/// Closing and recording an overflow share one modification order. Once
/// the subscriber leaves the bus, no publisher can add a late loss.
#[derive(Default)]
pub(crate) struct LossCounter(AtomicU64);

impl LossCounter {
    const CLOSED: u64 = 1 << 63;
    // The low 32 bits hold occupied slots. A full queue and its loss must
    // be observed in one update, even if unsubscribe races the publisher.
    const SLOTS: u64 = u32::MAX as u64;
    const LOSS: u64 = 1 << 32;
    const COUNT: u64 = !(Self::CLOSED | Self::SLOTS);

    #[cfg(feature = "channel")]
    pub(crate) fn queued(&self) -> usize {
        (self.0.load(Ordering::Relaxed) & Self::SLOTS) as usize
    }

    #[cfg(feature = "channel")]
    pub(crate) fn release(&self) {
        let _ = self
            .0
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |word| {
                (word & Self::SLOTS != 0).then(|| word - 1)
            });
    }

    #[cfg(feature = "channel")]
    pub(crate) fn reserve(&self, capacity: usize) -> Result<(), super::channel_bus::NotTaken> {
        use super::channel_bus::NotTaken;
        let bound = (capacity as u64).min(Self::SLOTS);
        let previous = self
            .0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |word| {
                if word & Self::CLOSED != 0 {
                    None
                } else if word & Self::SLOTS < bound {
                    Some(word + 1)
                } else if word & Self::COUNT == Self::COUNT {
                    Some(word)
                } else {
                    Some(word + Self::LOSS)
                }
            })
            .map_err(|_| NotTaken::Closed)?;
        if previous & Self::SLOTS < bound {
            Ok(())
        } else {
            Err(NotTaken::Full((previous & Self::COUNT) >> 32))
        }
    }

    #[cfg(feature = "channel")]
    pub(crate) fn close(&self) {
        self.0.fetch_or(Self::CLOSED, Ordering::AcqRel);
    }

    pub(crate) fn count(&self) -> u64 {
        (self.0.load(Ordering::Acquire) & Self::COUNT) >> 32
    }

    fn reset(&self) -> u64 {
        (self.0.fetch_and(!Self::COUNT, Ordering::AcqRel) & Self::COUNT) >> 32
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
    /// Shared counter tracking messages dropped due to buffer overflow.
    /// When non-zero, the client may need to resync to get consistent state.
    dropped_count: Arc<LossCounter>,
}

impl Subscription {
    /// Create a new subscription with the given ID and receiver.
    #[cfg(feature = "channel")]
    pub(crate) fn new(id: u64, receiver: Receiver<Message>) -> Self {
        Self {
            id,
            receiver: SubscriptionReceiver::new(receiver, Arc::default()),
            dropped_count: Arc::default(),
        }
    }

    /// Create a closed subscription for builds without channel support.
    #[cfg(not(feature = "channel"))]
    pub(crate) fn closed() -> Self {
        Self {
            id: 0,
            dropped_count: Arc::default(),
        }
    }

    /// Create a new subscription with a shared dropped counter.
    #[cfg(feature = "channel")]
    pub(crate) fn with_dropped_counter(
        id: u64,
        receiver: SubscriptionReceiver,
        dropped_count: Arc<LossCounter>,
    ) -> Self {
        Self {
            id,
            receiver,
            dropped_count,
        }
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
        self.dropped_count.reset()
    }

    /// Get the current dropped count without resetting.
    pub fn dropped_count(&self) -> u64 {
        self.dropped_count.count()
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
