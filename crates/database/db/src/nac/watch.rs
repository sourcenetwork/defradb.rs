//! News of committed node access control changes, and the count of how often
//! node access control went off.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use regolith::sync::{Notified, Notify};

/// The changes one manager tells about: how often node access control went
/// off, and a wake-up for every listener.
///
/// A listener registers with [`NacWatch::listener`] before it reads the count,
/// so a change that commits between the two is either in the count it reads or
/// wakes it: `Notified` receives `notify_waiters` calls made any time after it
/// was created, even before it is first polled.
#[derive(Clone, Debug)]
pub struct NacWatch {
    inner: Arc<WatchInner>,
}

#[derive(Debug)]
struct WatchInner {
    off_count: AtomicU64,
    changed: Notify,
}

impl NacWatch {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(WatchInner {
                off_count: AtomicU64::new(0),
                changed: Notify::new(),
            }),
        }
    }

    /// Registers a listener first, then reads the count it opens at. Await the
    /// listener to learn of the next committed change.
    pub fn listener(&self) -> NacListener<'_> {
        let changed = self.inner.changed.notified();
        let off_count = self.inner.off_count.load(Ordering::SeqCst);
        NacListener { changed, off_count }
    }

    /// Tells every listener that a change committed. A change that took node
    /// access control off raises the count before the wake-up.
    pub(crate) fn tell(&self, went_off: bool) {
        if went_off {
            self.inner.off_count.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.changed.notify_waiters();
    }
}

/// A listener registered for the next change, and the count it opened at.
#[must_use = "a listener does nothing unless awaited"]
pub struct NacListener<'a> {
    changed: Notified<'a>,
    off_count: u64,
}

impl NacListener<'_> {
    /// How often node access control had gone off when the listener registered.
    pub fn off_count(&self) -> u64 {
        self.off_count
    }
}

impl Future for NacListener<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        Pin::new(&mut self.changed).poll(cx)
    }
}
