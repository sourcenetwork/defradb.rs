//! Owned P2P errors from the same network completion, without spawning work.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

/// A network completion whose failure belongs to the P2P crate.
#[derive(Clone)]
pub struct Completion<Work>(Work);

impl<Work> Completion<Work> {
    /// Keeps the same future while owning its delivered error.
    pub fn new(work: Work) -> Self {
        Self(work)
    }
}

impl<Work, Value, Failure> Future for Completion<Work>
where
    Work: Future<Output = std::result::Result<Value, Failure>> + Unpin,
    Failure: Into<crate::Error>,
{
    type Output = crate::Result<Value>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx).map_err(Into::into)
    }
}

impl<Work, Value, Failure> futures::future::FusedFuture for Completion<Work>
where
    Work: futures::future::FusedFuture<Output = std::result::Result<Value, Failure>> + Unpin,
    Failure: Into<crate::Error>,
{
    fn is_terminated(&self) -> bool {
        self.0.is_terminated()
    }
}

impl<Value> Completion<edge::Task<Value>> {
    /// Sets the same task's deadline from when it was submitted.
    pub fn within(self, limit: Duration) -> Self {
        Self(self.0.within(limit))
    }

    /// Stops the same task.
    pub fn abort(&self) {
        self.0.abort();
    }

    /// Whether that task has ended.
    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
}
