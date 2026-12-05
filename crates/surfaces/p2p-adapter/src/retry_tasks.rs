//! Retry task completions retain the adapter's error boundary.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

/// Failure recording on the peerstore's worker pool.
#[derive(Debug)]
#[must_use = "background work runs until aborted; keep the handle to stop it"]
pub struct FailureRecorder(workers::Background);

impl FailureRecorder {
    pub fn abort(&self) {
        self.0.abort();
    }
    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
}

impl From<workers::Background> for FailureRecorder {
    fn from(task: workers::Background) -> Self {
        Self(task)
    }
}

impl Future for FailureRecorder {
    type Output = crate::Result<()>;
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.get_mut().0)
            .poll(context)
            .map(|result| result.map_err(Into::into))
    }
}

/// The retry sweep on its existing network edge.
pub struct RetryTask(edge::Task<()>);

impl RetryTask {
    pub fn abort(&self) {
        self.0.abort();
    }
    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
}

impl From<edge::Task<()>> for RetryTask {
    fn from(task: edge::Task<()>) -> Self {
        Self(task)
    }
}

impl Future for RetryTask {
    type Output = crate::Result<()>;
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.get_mut().0)
            .poll(context)
            .map(|result| result.map_err(Into::into))
    }
}
