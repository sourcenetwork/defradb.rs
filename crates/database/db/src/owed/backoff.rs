//! How long a failing target waits before its next try
//! (`proofs/lean/OwedBackoff.lean`).

use std::time::Duration;

use inputs::Jitter;

/// The full wait after the first failure.
pub(crate) const FIRST: Duration = Duration::from_millis(250);

/// The wait before the next try, picked between half and all of the full wait
/// so targets that failed together do not retry together.
pub(crate) fn delay(failures: u32, cap: Duration, jitter: &Jitter) -> Duration {
    jitter.pause(full(failures, cap))
}

/// [`FIRST`], doubled for each failure after the first, and never past `cap`:
/// the sweep tries every target by then anyway.
pub(crate) fn full(failures: u32, cap: Duration) -> Duration {
    let first = micros(FIRST);
    let doubled = first.saturating_mul(1u64 << failures.saturating_sub(1).min(32));
    Duration::from_micros(doubled.min(micros(cap)))
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}
