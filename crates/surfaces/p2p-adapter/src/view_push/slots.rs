//! The turns staged versions take to be fetched
//! (`defra.view.sync.push.fair_fetch`, `proofs/tla/ViewFetchSlots.tla`).

use std::hash::BuildHasher;

use p2p::rt::Semaphore;
use rapidhash::fast::RandomState;

/// The most staged versions fetched, or admitted, at once: the others wait
/// their turn, holding nothing in memory.
pub(super) const MAX_ACTIVE_FETCHES: usize = 16;

/// The most of them that one sender's versions take, so a sender that answers
/// no fetch leaves the rest to the others.
const MAX_SENDER_FETCHES: usize = 4;

/// How many shares the senders are spread over. Two senders whose peer IDs
/// hash alike have one share between them.
const SHARES: usize = 256;

/// The fetch slots, and each sender's share of them.
pub(super) struct FetchSlots {
    shares: Box<[Semaphore]>,
    active: Semaphore,
    hasher: RandomState,
}

impl FetchSlots {
    pub(super) fn new() -> Self {
        Self {
            shares: (0..SHARES)
                .map(|_| Semaphore::new(MAX_SENDER_FETCHES))
                .collect(),
            active: Semaphore::new(MAX_ACTIVE_FETCHES),
            hasher: RandomState::new(),
        }
    }

    /// Waits for a turn for a version `sender` pushed, over once what it
    /// returns is dropped. The share comes first: a version waiting for its
    /// sender's share holds no slot.
    pub(super) async fn turn(&self, sender: &str) -> impl Sized + '_ {
        let share = self.hasher.hash_one(sender) as usize % SHARES;
        // Nothing closes the semaphores, so each wait ends with a permit.
        let share = self.shares[share].acquire().await;
        let slot = self.active.acquire().await;
        (share, slot)
    }
}
