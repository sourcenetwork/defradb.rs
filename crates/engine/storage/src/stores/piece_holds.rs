//! Which writers run. A sweep of unused pieces asks this about each hold it
//! finds, so a hold whose writer stopped keeps nothing.
//! Model: `proofs/tla/PieceSweep.tla`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;

/// The writers of one store that run now. A restart leaves none.
pub struct PieceWriters {
    live: HopscotchMap<u64, (), RandomState>,
    next: AtomicU64,
}

impl Default for PieceWriters {
    fn default() -> Self {
        Self {
            live: HopscotchMap::with_hasher(RandomState::default()),
            next: AtomicU64::new(0),
        }
    }
}

impl PieceWriters {
    /// A writer that runs until the answer is dropped. Numbers start again after
    /// a restart: an old hold may then count until the new writer ends.
    pub fn begin(self: &Arc<Self>) -> PieceHold {
        let writer = self.next.fetch_add(1, Ordering::Relaxed);
        self.live.insert(writer, ());
        PieceHold {
            writer,
            writers: Arc::clone(self),
        }
    }

    /// Whether the writer a hold names still runs.
    pub fn runs(&self, writer: &str) -> bool {
        writer
            .parse()
            .is_ok_and(|writer: u64| self.live.get(&writer).is_some())
    }
}

/// One running writer. Keep it until the version that names the value is stored.
pub struct PieceHold {
    writer: u64,
    writers: Arc<PieceWriters>,
}

impl PieceHold {
    pub(crate) fn writer(&self) -> String {
        self.writer.to_string()
    }
}

impl std::fmt::Debug for PieceHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PieceHold").field(&self.writer).finish()
    }
}

impl Drop for PieceHold {
    fn drop(&mut self) {
        self.writers.live.remove(&self.writer);
    }
}
