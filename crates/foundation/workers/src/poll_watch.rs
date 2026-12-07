//! What tells the stuck-poll monitor that a worker is polling: a flag per
//! worker, how many are set, and a wake when one is set from none.
//!
//! The monitor rests while no worker polls: there is nothing to time. A
//! worker that starts polling from idle wakes every monitor, so a poll that
//! never returns is still found within the scan period; while a poll runs the
//! monitor scans at that period as it always did.
//!
//! A monitor asks about every worker but its own: its own flag is set by the
//! poll that carries it, and a worker standing still is not work to find. A
//! worker that is stuck cannot run its own scan, so the other watcher's
//! answer still counts it.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use regolith::sync::Notify;

pub(crate) struct PollWatch {
    running: Box<[AtomicBool]>,
    count: AtomicUsize,
    started: Arc<Notify>,
    closed: AtomicBool,
}

/// One worker's polling, marked for as long as the guard lives.
pub(crate) struct Polling {
    watch: Arc<PollWatch>,
    index: usize,
}

impl PollWatch {
    pub(crate) fn new(workers: usize) -> Arc<PollWatch> {
        Arc::new(PollWatch {
            running: (0..workers).map(|_| AtomicBool::new(false)).collect(),
            count: AtomicUsize::new(0),
            started: Arc::new(Notify::new()),
            closed: AtomicBool::new(false),
        })
    }

    /// Worker `index` begins a turn; it may be inside a poll from now until
    /// the guard drops.
    pub(crate) fn begin(self: &Arc<Self>, index: usize) -> Polling {
        if !self.running[index].swap(true, Ordering::AcqRel)
            && self.count.fetch_add(1, Ordering::AcqRel) == 0
        {
            // Every waiter: two workers run the scan when no driver does, and
            // one of them may be the worker that is stuck.
            self.started.notify_waiters();
        }
        Polling {
            watch: Arc::clone(self),
            index,
        }
    }

    /// Whether a worker other than `except` (any worker, for `None`) is
    /// polling now.
    pub(crate) fn running_except(&self, except: Option<usize>) -> bool {
        let polling = self.count.load(Ordering::Acquire);
        match except {
            Some(index) => polling > usize::from(self.running[index].load(Ordering::Acquire)),
            None => polling > 0,
        }
    }

    /// Woken when a worker starts polling with no monitor watching, and when
    /// the pool stops. Held by the waiter, so a wait outlives the pool's own
    /// state.
    pub(crate) fn started(&self) -> Arc<Notify> {
        Arc::clone(&self.started)
    }

    /// The pool stopped: a monitor waiting for a poll to start ends instead.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.started.notify_waiters();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

impl Drop for Polling {
    fn drop(&mut self) {
        if self.watch.running[self.index].swap(false, Ordering::AcqRel) {
            self.watch.count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Wake, Waker};

    struct Count(AtomicUsize);

    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn counter() -> (Arc<Count>, Waker) {
        let count = Arc::new(Count(AtomicUsize::new(0)));
        (count.clone(), Waker::from(count))
    }

    #[test]
    fn a_worker_polling_away_from_the_monitor_is_seen_and_its_own_poll_is_not() {
        let watch = PollWatch::new(2);
        assert!(!watch.running_except(None));
        assert!(!watch.running_except(Some(0)));

        let polling = watch.begin(0);
        assert!(watch.running_except(None));
        assert!(watch.running_except(Some(1)), "the monitor on 1 sees 0");
        assert!(
            !watch.running_except(Some(0)),
            "a monitor's own poll is no work to find"
        );
        drop(polling);
        assert!(!watch.running_except(None), "one begin is matched once");
    }

    #[test]
    fn only_the_first_poll_from_idle_wakes() {
        let watch = PollWatch::new(2);
        let (woken, waker) = counter();
        let started = watch.started();
        let mut waiter = std::pin::pin!(started.notified());
        let mut cx = Context::from_waker(&waker);
        assert!(waiter.as_mut().poll(&mut cx).is_pending());

        let first = watch.begin(1);
        assert_eq!(woken.0.load(Ordering::SeqCst), 1);
        let second = watch.begin(0);
        assert_eq!(
            woken.0.load(Ordering::SeqCst),
            1,
            "a poll starting while others run needs no wake"
        );
        drop(second);
        drop(first);
        // A monitor waits on a fresh `notified()` each pass, as the drivers
        // do: the grant above was consumed by the waiter that took it.
        let _third = watch.begin(0);
        assert_eq!(woken.0.load(Ordering::SeqCst), 1);
        let mut again = std::pin::pin!(started.notified());
        assert!(
            matches!(again.as_mut().poll(&mut cx), std::task::Poll::Pending),
            "a fresh waiter is granted by the next wake, not the last one"
        );
        drop(_third);
        let _fourth = watch.begin(0);
        assert!(
            matches!(again.as_mut().poll(&mut cx), std::task::Poll::Ready(())),
            "idle again, woken again"
        );
    }

    #[test]
    fn closing_wakes_a_monitor_waiting_for_a_poll() {
        let watch = PollWatch::new(1);
        let (woken, waker) = counter();
        let started = watch.started();
        let mut waiter = std::pin::pin!(started.notified());
        let mut cx = Context::from_waker(&waker);
        assert!(waiter.as_mut().poll(&mut cx).is_pending());
        watch.close();
        assert!(watch.is_closed());
        assert_eq!(woken.0.load(Ordering::SeqCst), 1);
    }
}
