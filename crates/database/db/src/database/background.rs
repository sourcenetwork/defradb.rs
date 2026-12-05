//! A database task's completion and its worker-owned stop signal.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

/// Running database work. Dropping its handle leaves it running.
#[derive(Debug)]
#[must_use = "background work runs until aborted; keep the handle to stop it"]
pub struct Background(workers::Background);

impl Background {
    /// Stops the work at its next poll on its worker.
    pub fn abort(&self) {
        self.0.abort();
    }

    /// Whether the work has ended, however it ended.
    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
}

impl From<workers::Background> for Background {
    fn from(task: workers::Background) -> Self {
        Self(task)
    }
}

impl Future for Background {
    type Output = crate::Result<()>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.get_mut().0)
            .poll(context)
            .map(|result| result.map_err(Into::into))
    }
}
