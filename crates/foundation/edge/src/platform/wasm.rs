//! The runtime on wasm32: the browser's event loop, through
//! wasm-bindgen-futures and browser timers. Nothing is built and nothing is
//! dropped; shutdown stops accepting and drains, and the page's loop goes
//! on. A panic aborts the module, so containment cannot catch it here.

use std::any::Any;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_lite::FutureExt;

pub(crate) use n0_future::time::{Instant, Sleep};

use crate::config::EdgeConfig;
use crate::contain::contain;
use crate::error::EdgeError;
use crate::gate::{Gate, Permit};
use crate::handle::{drain_gate, Drained};
use crate::shared::Shared;

pub(crate) type ErasedValue = Box<dyn Any>;
pub(crate) type ErasedFuture = Pin<Box<dyn Future<Output = ErasedValue>>>;
pub(crate) type ErasedBlocking = Box<dyn FnOnce() -> ErasedValue>;

/// Where network work runs: the browser's event loop.
#[derive(Clone)]
pub(crate) struct Rt;

impl Rt {
    pub(crate) fn spawn(
        &self,
        shared: Arc<Shared>,
        permit: Permit,
        future: ErasedFuture,
    ) -> JoinHandle {
        JoinHandle(n0_future::task::spawn(async move {
            let _permit = permit;
            contain(&shared.stats, AssertUnwindSafe(future).catch_unwind().await)
        }))
    }

    /// One thread runs everything, so blocking work runs as a task.
    pub(crate) fn blocking(
        &self,
        shared: Arc<Shared>,
        permit: Permit,
        work: ErasedBlocking,
    ) -> JoinHandle {
        JoinHandle(n0_future::task::spawn(async move {
            let _permit = permit;
            contain(&shared.stats, catch_unwind(AssertUnwindSafe(work)))
        }))
    }

    pub(crate) fn sleep_until(&self, at: Instant) -> Sleep {
        n0_future::time::sleep_until(at)
    }

    pub(crate) fn poll_sleep(&self, sleep: Pin<&mut Sleep>, cx: &mut Context<'_>) -> Poll<()> {
        sleep.poll(cx)
    }
}

/// A spawned task's completion. Dropping it leaves the task running.
pub(crate) struct JoinHandle(n0_future::task::JoinHandle<crate::Result<ErasedValue>>);

impl JoinHandle {
    pub(crate) fn abort(&self) {
        self.0.abort();
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
}

impl Future for JoinHandle {
    type Output = crate::Result<crate::Result<ErasedValue>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx).map(|joined| {
            joined.map_err(|error| {
                if error.is_panic() {
                    EdgeError::Panicked(error.to_string())
                } else {
                    EdgeError::Cancelled
                }
            })
        })
    }
}

/// The event loop belongs to the page; the owner keeps only how long a
/// shutdown drains.
pub(crate) struct Owner {
    drain: Duration,
    gate: Arc<Gate>,
    shared: Arc<Shared>,
}

impl Owner {
    pub(crate) fn start(
        config: &EdgeConfig,
        gate: &Arc<Gate>,
    ) -> crate::Result<(Arc<Shared>, Self)> {
        let shared = Shared::new(Rt, config.deadline);
        Ok((
            Arc::clone(&shared),
            Self {
                drain: config.drain,
                gate: Arc::clone(gate),
                shared,
            },
        ))
    }

    pub(crate) fn request_stop(&self) {
        self.gate.close();
    }

    pub(crate) async fn finish(&mut self) -> crate::Result<Drained> {
        self.request_stop();
        Ok(drain_gate(&self.gate, &self.shared, self.drain).await)
    }
}
