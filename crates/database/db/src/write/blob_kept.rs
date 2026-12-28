//! The uploaded values no document names yet. A sweep leaves their pieces.

use std::sync::Arc;
use std::time::Duration;

use pieces::ValueId;
use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;
use storage::stores::piece_holds::PieceHold;
use web_time::Instant;

struct Kept {
    /// Dropping it lets a sweep at the pieces.
    _hold: Arc<PieceHold>,
    since: Instant,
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
            _hold: hold,
            since: Instant::now(),
        };
        self.values.insert(name(uploader, id), Arc::new(kept));
    }

    /// Lets go of the value: a document of its uploader names it.
    pub(crate) fn named(&self, uploader: &str, id: ValueId) {
        self.values.remove(&name(uploader, id));
    }

    /// Lets go of every value finished `age` ago or earlier.
    pub(crate) fn end_older(&self, age: Duration) {
        for (name, kept) in self.values.iter() {
            if kept.since.elapsed() >= age {
                self.values.remove(&name);
            }
        }
    }
}
