use std::sync::Arc;

use regolith::sync::Notify;

use super::backlog::Backlog;

/// Wakes the embedding drain when a write has deferred work, or when an
/// async-mode write asks the drain to retry work an earlier attempt failed,
/// and counts the backlog both sides share.
#[derive(Clone, Default)]
pub(crate) struct EmbeddingRequests(Arc<Inner>);

#[derive(Default)]
struct Inner {
    wake: Notify,
    backlog: Backlog,
}

impl EmbeddingRequests {
    pub(crate) fn request(&self) {
        self.0.wake.notify_one();
    }

    pub(crate) async fn requested(&self) {
        self.0.wake.notified().await;
    }

    pub(crate) fn backlog(&self) -> &Backlog {
        &self.0.backlog
    }
}
