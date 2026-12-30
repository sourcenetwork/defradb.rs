//! Admission and drain.
//!
//! A gate admits work until it closes, counting what it admitted, and a
//! closer can wait for that count to reach zero. Gates nest: a scope's gate
//! admits only what its parent also admits, so closing the runtime closes
//! every scope, while closing a scope leaves the runtime and the other
//! scopes accepting.
//!
//! The closed bit and permit count share one atomic word. Admission and
//! close each take effect in one update, so an unsuccessful spawn never
//! appears to a concurrent continuation as work it could continue.

use std::future::poll_fn;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;

use regolith::sync::{Event, Notify};

// The low bit records closure. Each permit owns one unit above it.
const CLOSED: usize = 1;
const PERMIT: usize = 2;

pub(crate) struct Gate {
    parent: Option<Arc<Gate>>,
    state: AtomicUsize,
    drained: Notify,
    closing: Event,
}

impl Gate {
    pub(crate) fn root() -> Arc<Self> {
        Arc::new(Self::under(None))
    }

    pub(crate) fn child(self: &Arc<Self>) -> Arc<Self> {
        Arc::new(Self::under(Some(Arc::clone(self))))
    }

    fn under(parent: Option<Arc<Gate>>) -> Self {
        Self {
            parent,
            state: AtomicUsize::new(0),
            drained: Notify::new(),
            closing: Event::new(),
        }
    }

    /// Admit ordinary work only while this gate and its ancestors are open.
    pub(crate) fn admit(self: &Arc<Self>) -> Option<Permit> {
        self.acquire(false)
    }

    /// A closed gate can continue an admitted request until its last permit drops.
    pub(crate) fn admit_continuation(self: &Arc<Self>) -> Option<Permit> {
        self.acquire(true)
    }

    fn acquire(self: &Arc<Self>, continuation: bool) -> Option<Permit> {
        let parent = match &self.parent {
            Some(parent) => Some(Box::new(parent.acquire(continuation)?)),
            None => None,
        };
        self.state
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |state| {
                if state & CLOSED != 0 && (!continuation || state == CLOSED) {
                    return None;
                }
                state.checked_add(PERMIT)
            })
            .ok()?;
        Some(Permit {
            gate: Arc::clone(self),
            _parent: parent,
        })
    }

    pub(crate) fn close(&self) {
        self.state.fetch_or(CLOSED, Ordering::SeqCst);
        self.closing.set();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.state.load(Ordering::SeqCst) & CLOSED != 0
            || self
                .parent
                .as_ref()
                .is_some_and(|parent| parent.is_closed())
    }

    pub(crate) fn in_flight(&self) -> usize {
        self.state.load(Ordering::SeqCst) / PERMIT
    }

    /// Once closed, zero is permanent: neither admission can increment it.
    pub(crate) async fn drained(&self) {
        loop {
            let notified = self.drained.notified();
            if self.in_flight() == 0 {
                return;
            }
            notified.await;
        }
    }

    /// Completes once this gate or one above it closes.
    pub(crate) async fn closing(self: Arc<Self>) {
        let chain: Vec<Arc<Gate>> =
            std::iter::successors(Some(self), |gate| gate.parent.clone()).collect();
        let mut waits: Vec<_> = chain.iter().map(|gate| gate.closing.wait()).collect();
        poll_fn(|cx| {
            if waits
                .iter_mut()
                .any(|wait| Pin::new(wait).poll(cx).is_ready())
            {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

/// One admitted piece of work. Dropping it, when the work ends however it
/// ends, releases the gate and every gate above it.
pub(crate) struct Permit {
    gate: Arc<Gate>,
    _parent: Option<Box<Permit>>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.gate.state.fetch_sub(PERMIT, Ordering::SeqCst) / PERMIT == 1 {
            self.gate.drained.notify_waiters();
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use regolith::sync::Barrier;

    use crate::{EdgeConfig, EdgeError, EdgeRuntime};

    #[test]
    #[mantra_macros::req_test("defra.node_options.confirmed_continuation")]
    fn a_refused_spawn_cannot_admit_a_continuation() {
        let runtime = EdgeRuntime::start(EdgeConfig::default()).unwrap();
        let edge = runtime.edge().clone();
        let scope = edge.scope();
        let child = scope.edge();
        scope.close();
        let polled = Arc::new(AtomicBool::new(false));
        let start = Barrier::new(2);
        std::thread::scope(|threads| {
            let submitter = threads.spawn(|| {
                futures_lite::future::block_on(start.wait());
                for _ in 0..1024 {
                    let refused = child.spawn(async {});
                    assert_eq!(
                        futures_lite::future::block_on(refused),
                        Err(EdgeError::Closed)
                    );
                }
            });
            futures_lite::future::block_on(start.wait());
            for _ in 0..1024 {
                let marker = Arc::clone(&polled);
                let driver = child.spawn_continuation(async move {
                    marker.store(true, Ordering::Release);
                });
                assert_eq!(
                    futures_lite::future::block_on(driver),
                    Err(EdgeError::Closed)
                );
            }
            submitter.join().unwrap();
        });
        assert!(!polled.load(Ordering::Acquire));
        assert_eq!(child.gate.in_flight(), 0);
        assert_eq!(edge.gate.in_flight(), 0);

        let busy = edge.scope();
        let request = busy.edge().gate.admit().unwrap();
        busy.close();
        let driver = busy.edge().spawn_continuation(async { 7 });
        assert_eq!(edge.block_on(driver).unwrap(), Ok(7));
        assert_eq!(
            edge.block_on(busy.drain(Duration::ZERO)).unwrap().remaining,
            1
        );
        drop(request);
        assert!(edge
            .block_on(busy.drain(Duration::ZERO))
            .unwrap()
            .is_complete());
        runtime.shutdown().unwrap();
    }
}
