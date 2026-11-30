//! A filtered parent's replay push, which its chunks wait for before they go.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use regolith::sync::Event;

/// Whether a parent's replay push reached the peer, known once its task ends.
#[derive(Default)]
pub(super) struct ParentLanding {
    ended: Event,
    landed: AtomicBool,
}

impl ParentLanding {
    /// Waits for the parent's push to end, and says whether the peer took every head.
    pub(super) async fn landed(&self) -> bool {
        self.ended.wait().await;
        self.landed.load(Ordering::Acquire)
    }
}

/// Ends a parent's landing when its push task ends, even by a panic or a cancel.
pub(super) struct LandingGuard(Option<Arc<ParentLanding>>);

impl LandingGuard {
    pub(super) fn new(landing: Option<Arc<ParentLanding>>) -> Self {
        Self(landing)
    }

    pub(super) fn landed(&self) {
        if let Some(landing) = &self.0 {
            landing.landed.store(true, Ordering::Release);
        }
    }
}

impl Drop for LandingGuard {
    fn drop(&mut self) {
        if let Some(landing) = &self.0 {
            landing.ended.set();
        }
    }
}
