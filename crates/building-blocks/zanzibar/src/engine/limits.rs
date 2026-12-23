use std::sync::atomic::{AtomicUsize, Ordering};

use crate::error::{Error, Result};

/// Maximum active expression evaluations in one permission traversal.
pub const MAX_EVALUATION_DEPTH: usize = 64;
/// Maximum expression visits and relationship candidates per check or batch.
pub const MAX_EVALUATION_STEPS: usize = 10_000;

#[derive(Debug, Default)]
pub(crate) struct EvaluationBudget {
    steps: AtomicUsize,
    depth: AtomicUsize,
}

impl EvaluationBudget {
    #[allow(deprecated, reason = "try_update requires Rust 1.95; MSRV is 1.91")]
    pub(crate) fn charge(&self) -> Result<()> {
        self.steps
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |steps| {
                (steps < MAX_EVALUATION_STEPS).then_some(steps + 1)
            })
            .map(|_| ())
            .map_err(|_| Error::EvaluationLimitExceeded("steps"))
    }

    /// Start the next check with the full step budget. Only sound between
    /// checks: an evaluation in flight holds its depth guard, so resetting
    /// here never reopens a traversal that is still running.
    pub(crate) fn reset_steps(&self) {
        self.steps.store(0, Ordering::Relaxed);
    }

    pub(crate) fn enter(&self) -> Result<EvaluationGuard<'_>> {
        self.charge()?;
        if self.depth.fetch_add(1, Ordering::Relaxed) >= MAX_EVALUATION_DEPTH {
            self.depth.fetch_sub(1, Ordering::Relaxed);
            return Err(Error::EvaluationLimitExceeded("depth"));
        }
        Ok(EvaluationGuard(self))
    }
}

pub(crate) struct EvaluationGuard<'a>(&'a EvaluationBudget);

impl Drop for EvaluationGuard<'_> {
    fn drop(&mut self) {
        self.0.depth.fetch_sub(1, Ordering::Relaxed);
    }
}
