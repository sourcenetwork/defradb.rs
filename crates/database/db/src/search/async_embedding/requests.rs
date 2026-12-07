use std::sync::Arc;

use regolith::sync::Notify;

use super::backlog::{Backlog, Full};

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

    pub(crate) fn reserve(&self, count: usize, cap: usize) -> Result<EmbeddingReservation, Full> {
        self.0.backlog.admit(count, cap)?;
        Ok(EmbeddingReservation {
            requests: self.clone(),
            count,
            committed: false,
        })
    }
}

/// Room for one write's deferred records. Dropping it without committing
/// returns the room; committing keeps it counted and wakes the drain.
pub(crate) struct EmbeddingReservation {
    requests: EmbeddingRequests,
    count: usize,
    committed: bool,
}

impl EmbeddingReservation {
    pub(crate) fn commit(mut self) {
        self.committed = true;
        self.requests.request();
    }
}

impl Drop for EmbeddingReservation {
    fn drop(&mut self) {
        if !self.committed {
            self.requests.backlog().cancelled(self.count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EmbeddingRequests;

    #[test]
    fn a_settled_record_is_not_counted_again_when_the_write_callback_runs_late() {
        let requests = EmbeddingRequests::default();
        let reservation = requests.reserve(1, 2).unwrap();

        requests.backlog().drained(1, 0);
        reservation.commit();

        assert_eq!(requests.backlog().snapshot(2).pending, 0);
    }

    #[test]
    fn dropping_a_reservation_returns_its_room() {
        let requests = EmbeddingRequests::default();
        let reservation = requests.reserve(2, 2).unwrap();
        drop(reservation);

        assert_eq!(requests.backlog().snapshot(2).pending, 0);
        requests.reserve(2, 2).unwrap().commit();
        assert_eq!(requests.backlog().snapshot(2).pending, 2);
    }
}
