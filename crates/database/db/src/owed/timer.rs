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
impl<T> Timer for PageTimer<T>
where
    T: PageSleep,
{
    type Sleep = T::Delay;

    fn sleep(&mut self, after: Duration) -> Option<Self::Sleep> {
        Some((self.0)(after))
    }
}

/// Starts a timer on the page's event loop.
#[cfg(target_arch = "wasm32")]
pub trait PageSleep: FnMut(Duration) -> Self::Delay {
    type Delay: Future<Output = ()> + 'static;
}

#[cfg(target_arch = "wasm32")]
impl<T, F> PageSleep for T
where
    T: FnMut(Duration) -> F + ?Sized,
    F: Future<Output = ()> + 'static,
{
    type Delay = F;
}
