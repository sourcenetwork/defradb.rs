//! The uploaded values no document names yet. A sweep leaves their pieces.

use std::sync::Arc;
use std::time::Duration;

use pieces::ValueId;
use rapidhash::fast::RandomState;
use regolith::sync::{ArrayQueue, HopscotchMap};
use storage::stores::piece_holds::PieceHold;
use web_time::Instant;

struct Kept {
    /// Empty once let go: the map may keep a removed value for a while.
    hold: ArrayQueue<Arc<PieceHold>>,
    since: Instant,
}

impl Kept {
    /// Lets a sweep at the pieces.
    fn end(&self) {
        drop(self.hold.pop());
    }
}

/// Finished uploads, each kept until its uploader names it or it grows old.
#[derive(Default)]
pub struct KeptUploads {
    values: HopscotchMap<String, Arc<Kept>, RandomState>,
}

impl std::fmt::Debug for KeptUploads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeptUploads").finish_non_exhaustive()
    }
}

fn name(uploader: &str, id: ValueId) -> String {
    format!("{}/{uploader}", id.to_cid())
}

impl KeptUploads {
    /// Keeps the value `uploader` finished. The same value sent again starts afresh.
    pub(crate) fn keep(&self, uploader: &str, id: ValueId, hold: Option<Arc<PieceHold>>) {
        let Some(hold) = hold else {
            return;
        };
        let kept = Kept {
            hold: ArrayQueue::new(1),
            since: Instant::now(),
        };
        drop(kept.hold.push(hold));
        if let Some(older) = self.values.insert(name(uploader, id), Arc::new(kept)) {
            older.end();
        }
    }

    /// Lets go of the value: a document of its uploader names it.
    pub(crate) fn named(&self, uploader: &str, id: ValueId) {
        if let Some(kept) = self.values.remove(&name(uploader, id)) {
            kept.end();
        }
    }

    /// Lets go of every value finished `age` ago or earlier.
    pub(crate) fn end_older(&self, age: Duration) {
        for (name, kept) in self.values.iter() {
            if kept.since.elapsed() >= age {
                // The same value may have been sent again meanwhile, and that one stays.
                self.values
                    .remove_if(&name, |held| Arc::ptr_eq(held, &kept));
                kept.end();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::stores::piece_holds::PieceWriters;

    #[test]
    fn a_value_is_let_go_at_once_though_the_map_is_being_read() {
        let writers = Arc::new(PieceWriters::default());
        let kept = KeptUploads::default();
        let id = ValueId::of(b"value");
        let keep = || kept.keep("ann", id, Some(Arc::new(writers.begin())));
        keep();
        // While someone reads the map, it frees nothing that is removed from it.
        let mut reader = kept.values.iter();
        assert!(reader.next().is_some());

        keep();
        assert!(!writers.runs("0"), "sent again");
        assert!(writers.runs("1"));

        kept.named("ann", id);
        assert!(!writers.runs("1"), "named");

        keep();
        kept.end_older(Duration::ZERO);
        assert!(!writers.runs("2"), "grown old");
        drop(reader);
    }
}
