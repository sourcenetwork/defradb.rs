/-!
A thread drives its local task while a pool owner can abandon the worker or
request a graceful drain. The driver must never wait forever for abandoned
work, discard a completed result or signal the same stop twice.

Rust: crates/foundation/workers/src/pool/driven.rs Driver::block_on, stop
-/
namespace DrivenStop -- One wait on the worker's own thread.

inductive Action where -- How the driver responds between rounds.
  | result -- Deliver the available output.
  | release -- Drop tasks and report shutdown.
  | drive -- Another turn is needed.

def choose (ready finished : Bool) : Action := -- Check completion before the worker's stop predicate.
  if ready then .result else if finished then .release else .drive -- A graceful drain with live work is not finished.

-- A ready result is never replaced by the shutdown error.
theorem ready (finished : Bool) : choose true finished = .result := by -- Either stop state.
  rfl -- The completion check comes first.

-- Pending work cannot cause another turn on an abandoned worker.
theorem stopped : choose false true = .release := by -- Stop without waiting for a wake.
  rfl -- Drop the worker on this thread.

-- Pending work on a live or draining worker still gets its turn.
theorem drain : choose false false = .drive := by -- The caller is still admitted.
  rfl -- Neither terminal condition holds.

def release (present : Bool) (drops : Nat) : Bool × Nat := -- Take an optional worker and account for its release.
  (false, if present then drops + 1 else drops) -- No second drop if the driver was stopped earlier.

-- Dropping the driver after a forced stop cannot release its worker twice.
theorem once (drops : Nat) : release (release true drops).1 (release true drops).2 = (false, drops + 1) := by -- Stop then destructor.
  rfl -- The second take sees no worker.

end DrivenStop -- A bounded native test also covers the real wake path.
