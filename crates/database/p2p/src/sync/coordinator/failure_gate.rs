//! Per-coordinator rate-limiting gates for broadcast failure summary logs.
//!
//! Expected fire-and-forget failures (transport closed, topics full, no peers)
//! and unexpected failures (signing, codec, internal errors) each have their
//! own summary window on the coordinator, so neither another node in the same
//! process nor an expected transport failure can suppress an unexpected error.

use std::time::Duration;

use kovan::Atom;
use web_time::Instant;

/// Summary window for per-coordinator broadcast failure logs.
pub const BROADCAST_FAILURE_SUMMARY_WINDOW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GateState {
    next_emit_ms: u64,
    suppressed: u64,
}

#[derive(Debug)]
pub(crate) struct BroadcastFailureGate {
    base: Instant,
    state: Atom<GateState>,
}

impl BroadcastFailureGate {
    pub(crate) fn new() -> Self {
        Self {
            base: Instant::now(),
            state: Atom::new(GateState::default()),
        }
    }

    pub(crate) fn admit_now(&self, window: Duration) -> Option<u64> {
        let now_ms = u64::try_from(self.base.elapsed().as_millis()).unwrap_or(u64::MAX);
        let window_ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX);
        self.admit(now_ms, window_ms)
    }

    /// Atomically either advance the summary window and return the exact count
    /// of suppressed failures from the prior window, or increment the current
    /// window's suppressed count and return `None`.
    pub(crate) fn admit(&self, now_ms: u64, window_ms: u64) -> Option<u64> {
        loop {
            let current = self.state.load();
            if now_ms >= current.next_emit_ms {
                let next = GateState {
                    next_emit_ms: now_ms.saturating_add(window_ms),
                    suppressed: 0,
                };
                if self.state.compare_and_swap(&current, next).is_ok() {
                    return Some(current.suppressed);
                }
            } else {
                let next = GateState {
                    next_emit_ms: current.next_emit_ms,
                    suppressed: current.suppressed.saturating_add(1),
                };
                if self.state.compare_and_swap(&current, next).is_ok() {
                    return None;
                }
            }
        }
    }
}

/// Separate rate-limit windows for expected vs unexpected broadcast failures
/// owned by one [`super::SyncCoordinator`].
#[derive(Debug)]
pub(crate) struct BroadcastFailureGates {
    expected: BroadcastFailureGate,
    unexpected: BroadcastFailureGate,
}

impl Default for BroadcastFailureGates {
    fn default() -> Self {
        Self::new()
    }
}

impl BroadcastFailureGates {
    pub(crate) fn new() -> Self {
        Self {
            expected: BroadcastFailureGate::new(),
            unexpected: BroadcastFailureGate::new(),
        }
    }

    pub(crate) fn admit(&self, expected: bool, window: Duration) -> Option<u64> {
        if expected {
            self.expected.admit_now(window)
        } else {
            self.unexpected.admit_now(window)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_emits_first_suppresses_inside_window_and_reports_count_after_window() {
        let gate = BroadcastFailureGate::new();

        assert_eq!(gate.admit(0, 60_000), Some(0));
        assert_eq!(gate.admit(1, 60_000), None);
        assert_eq!(gate.admit(30_000, 60_000), None);
        assert_eq!(gate.admit(59_999, 60_000), None);
        assert_eq!(gate.admit(60_000, 60_000), Some(3));
        assert_eq!(gate.admit(60_001, 60_000), None);
        assert_eq!(gate.admit(120_000, 60_000), Some(1));
    }

    #[test]
    fn expected_window_never_suppresses_unexpected_failures() {
        let gates = BroadcastFailureGates::new();
        let window = Duration::from_secs(60);

        assert_eq!(gates.admit(true, window), Some(0));
        assert_eq!(gates.admit(true, window), None);
        // An unexpected error immediately after an expected failure still emits.
        assert_eq!(gates.admit(false, window), Some(0));
        assert_eq!(gates.admit(false, window), None);
    }

    #[test]
    fn separate_coordinators_have_independent_gates() {
        let node_a = BroadcastFailureGates::new();
        let node_b = BroadcastFailureGates::new();
        let window = Duration::from_secs(60);

        assert_eq!(node_a.admit(true, window), Some(0));
        assert_eq!(node_a.admit(true, window), None);
        assert_eq!(node_b.admit(true, window), Some(0));
    }
}
