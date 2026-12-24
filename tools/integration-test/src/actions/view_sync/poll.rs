//! Waiting for a node to reach what a view sync step expects.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::scenario::{Failure, FailureKind};

/// How long a view sync wait polls when its step names no timeout.
pub(super) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

/// What one read of the node found.
pub(super) enum Seen {
    /// What the step expects, with the value the step answers.
    Reached(Value),
    /// Not yet, with what was seen, for the message on timeout.
    Not(String),
}

/// One read of the node by a waiting step.
pub(super) trait ReadNode: FnMut() -> crate::Result<Seen> {}

impl<F> ReadNode for F where F: FnMut() -> crate::Result<Seen> {}

/// A step's timeout: `millis`, or [`DEFAULT_TIMEOUT`].
pub(super) fn timeout(millis: Option<u64>) -> Duration {
    millis.map_or(DEFAULT_TIMEOUT, Duration::from_millis)
}

/// Reads with `read` until it reaches what the step expects or `timeout`
/// passes. A read the node cannot answer yet (`unsupported`) ends the wait.
pub(super) fn until<F>(what: &str, timeout: Duration, mut read: F) -> crate::Result<Value>
where
    F: ReadNode,
{
    let deadline = Instant::now() + timeout;
    loop {
        let seen = match read() {
            Ok(Seen::Reached(value)) => return Ok(value),
            Ok(Seen::Not(seen)) => seen,
            Err(failure) if failure.failure_kind() == FailureKind::Unsupported => {
                return Err(failure)
            }
            Err(failure) => failure.to_string(),
        };
        if Instant::now() >= deadline {
            return Err(Failure::operation(format!(
                "{what} not reached within {timeout:?}; last seen {seen}"
            )));
        }
        std::thread::sleep(POLL);
    }
}
