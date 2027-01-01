//! The wait between two rounds of a staged version's fetch
//! (`proofs/tla/ViewFetchWake.tla`).

use std::future::Future;

use p2p::rt::Notify;

/// Lets a peer that connects, or a version pushed again, end the wait.
#[derive(Default)]
pub(super) struct FetchWait(Notify);

impl FetchWait {
    /// Ends the wait, or the next one when none runs: the round running now
    /// may have read the connected peers too early to find the new one.
    pub(super) fn end(&self) {
        self.0.notify_one();
    }

    /// Waits until [`end`](Self::end) is called.
    pub(super) async fn told(&self) {
        self.0.notified().await;
    }

    /// Waits for `sleep`. Returns whether [`end`](Self::end) ended it first.
    pub(super) async fn wait<S>(&self, sleep: S) -> bool
    where
        S: Future<Output = ()>,
    {
        futures_lite::future::or(
            async {
                self.told().await;
                true
            },
            async {
                sleep.await;
                false
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use super::*;

    #[nuclei::test]
    #[mantra_macros::req_test("defra.view.sync.push.large_version")]
    async fn a_wait_ends_when_told() {
        let wait = FetchWait::default();
        let (ended, ()) = futures::future::join(wait.wait(pending()), async { wait.end() }).await;
        assert!(ended);
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.view.sync.push.large_version")]
    async fn being_told_during_a_round_ends_only_the_next_wait() {
        let wait = FetchWait::default();
        wait.end();
        wait.end();
        assert!(wait.wait(pending()).await);
        assert!(!wait.wait(ready(())).await, "the report was used up");
    }
}
