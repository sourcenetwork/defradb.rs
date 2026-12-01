use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;

const IDLE: u8 = 0;
const RUNNING: u8 = 1;
const REARMED: u8 = 3;

pub(crate) struct Settlements(HopscotchMap<String, Arc<AtomicU8>, RandomState>);

pub(super) struct Owner {
    state: Arc<AtomicU8>,
    released: bool,
}

impl Default for Settlements {
    fn default() -> Self {
        Self(HopscotchMap::with_hasher(RandomState::default()))
    }
}

impl Settlements {
    pub(super) fn request(&self, collection: &str) -> Option<Owner> {
        let state = self.0.get(collection).unwrap_or_else(|| {
            self.0
                .get_or_insert(collection.to_owned(), Arc::new(AtomicU8::new(IDLE)))
        });
        if state.fetch_or(REARMED, Ordering::AcqRel) != IDLE {
            return None;
        }
        Some(Owner {
            state,
            released: false,
        })
    }
}

impl Owner {
    pub(super) fn begin(&self) {
        self.state.store(RUNNING, Ordering::Release);
    }

    pub(super) fn finish(&mut self) -> bool {
        self.released = self
            .state
            .compare_exchange(RUNNING, IDLE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        self.released
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if !self.released {
            self.state.store(IDLE, Ordering::Release);
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/definition/reindex_settlement.rs"]
mod tests;
