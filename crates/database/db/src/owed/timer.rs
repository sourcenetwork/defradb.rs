//! Where the drain task's timers come from.

use std::future::Future;
use std::time::Duration;

/// Starts the drain's timers: the sweep and each retry's backoff.
pub trait Timer {
    type Sleep: Future<Output = ()> + 'static;

    /// A timer due `after` from now, or `None` when none can start here.
    fn sleep(&mut self, after: Duration) -> Option<Self::Sleep>;
}

/// The pool's clock, which is the store's `Env` clock when the pool has one.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PoolTimer;

#[cfg(not(target_arch = "wasm32"))]
impl Timer for PoolTimer {
    type Sleep = workers::Sleep;

    fn sleep(&mut self, after: Duration) -> Option<Self::Sleep> {
        workers::sleep(after).ok()
    }
}

/// The page's timer on wasm, which the embedder passes in.
#[cfg(target_arch = "wasm32")]
pub(crate) struct PageTimer<T>(pub(crate) T);

#[cfg(target_arch = "wasm32")]
impl<T, F> Timer for PageTimer<T>
where
    T: FnMut(Duration) -> F,
    F: Future<Output = ()> + 'static,
{
    type Sleep = F;

    fn sleep(&mut self, after: Duration) -> Option<Self::Sleep> {
        Some((self.0)(after))
    }
}
