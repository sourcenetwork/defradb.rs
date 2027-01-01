//! Topic-loop progress, readable without contacting the endpoint thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(super) const PULSE: Duration = Duration::from_secs(2);
const STALL: Duration = Duration::from_secs(10);
const STOPPED: u64 = u64::MAX;
const EXITED: u64 = STOPPED - 1;

/// Observed progress of the endpoint's topic receiver.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TopicWorkerStatus {
    /// Waiting for the first poll.
    Starting,
    /// The receiver is polling, including while the network is quiet.
    Running,
    /// No progress for at least ten seconds, including downstream backpressure.
    Stalled,
    /// The worker ended before shutdown.
    Exited,
    /// The endpoint requested shutdown.
    Stopped,
}

#[derive(Debug)]
pub(super) struct Progress {
    start: Instant,
    // Elapsed milliseconds plus one. Zero means the receiver has not run yet.
    last: AtomicU64,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            last: AtomicU64::new(0),
        }
    }
}

impl Progress {
    pub(super) fn pulse(&self) {
        self.last.fetch_max(
            self.start.elapsed().as_millis() as u64 + 1,
            Ordering::Relaxed,
        );
    }

    pub(super) fn stop(&self) {
        self.last
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
                (last != EXITED).then_some(STOPPED)
            })
            .ok();
    }

    pub(super) fn status(&self) -> TopicWorkerStatus {
        let last = self.last.load(Ordering::Relaxed);
        match last {
            STOPPED => TopicWorkerStatus::Stopped,
            EXITED => TopicWorkerStatus::Exited,
            _ if self
                .start
                .elapsed()
                .saturating_sub(Duration::from_millis(last.saturating_sub(1)))
                >= STALL =>
            {
                TopicWorkerStatus::Stalled
            }
            0 => TopicWorkerStatus::Starting,
            _ => TopicWorkerStatus::Running,
        }
    }
}

pub(super) struct ExitGuard<'a>(pub(super) &'a Progress);

impl Drop for ExitGuard<'_> {
    fn drop(&mut self) {
        self.0.last.fetch_max(EXITED, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_poll_recovers_but_an_exit_survives_shutdown() {
        let mut progress = Progress::default();
        assert_eq!(progress.status(), TopicWorkerStatus::Starting);
        progress.pulse();
        progress.start -= STALL;
        assert_eq!(progress.status(), TopicWorkerStatus::Stalled);
        progress.pulse();
        assert_eq!(progress.status(), TopicWorkerStatus::Running);
        drop(ExitGuard(&progress));
        progress.stop();
        assert_eq!(progress.status(), TopicWorkerStatus::Exited);
    }

    #[test]
    fn shutdown_precedes_cancellation() {
        let progress = Progress::default();
        let guard = ExitGuard(&progress);
        progress.stop();
        progress.pulse();
        drop(guard);
        assert_eq!(progress.status(), TopicWorkerStatus::Stopped);
    }
}
