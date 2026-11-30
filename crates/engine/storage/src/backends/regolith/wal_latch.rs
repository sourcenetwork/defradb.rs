use std::sync::Arc;

use regolith::sync::Atom;

use crate::corekv::{Error, IoFailure};

/// The first I/O failure that left regolith's write-ahead log latched.
///
/// regolith exposes the latched log as an ordinary I/O error, so the adapter
/// keeps the first cause itself. Every later writable commit is refused before
/// it reaches regolith, with that cause classed as a refusal for its attempt.
pub(super) struct WalLatch {
    failure: Atom<Option<Arc<IoFailure>>>,
}

impl WalLatch {
    pub(super) fn new() -> Self {
        Self {
            failure: Atom::new(None),
        }
    }

    /// Keep the first commit's I/O cause. Call this before the cause is
    /// classed for the failed commit itself.
    pub(super) fn record(&self, error: &Error) {
        let Error::Io(cause) = error else {
            return;
        };
        debug_assert_eq!(
            cause.commit_outcome(),
            None,
            "the latch keeps the cause before the first commit classes it"
        );
        let candidate = Arc::new(cause.clone());
        loop {
            let current = self.failure.load();
            if current.is_some() {
                return;
            }
            if self
                .failure
                .compare_and_swap(&current, Some(Arc::clone(&candidate)))
                .is_ok()
            {
                return;
            }
        }
    }

    /// A later writable commit's refusal, or `None` before the first failure.
    pub(super) fn refusal(&self) -> Option<Error> {
        self.failure
            .load_clone()
            .map(|cause| Error::Io(cause.as_ref().clone().before_commit()))
    }
}

impl Default for WalLatch {
    fn default() -> Self {
        Self::new()
    }
}
