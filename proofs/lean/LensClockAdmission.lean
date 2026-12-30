/-!
A lens caller needs the engine clock before it can process any input.
A pool can refuse the timer immediately or accept it without running it yet.
Refusal must not publish an engine; dropping the last owner stops an accepted clock.

Rust: crates/foundation/lens/src/engine/clock.rs
`start`, `StopOnDrop`
-/
namespace LensClockAdmission -- A lens caller needs the engine clock before it can process any input.

inductive Start where -- The first poll is nonblocking.
  | waiting -- A queued or running timer has not finished.
  | failed -- The pool already reported a failure.
  | ended -- The periodic task has already stopped.

def admit : Start → Bool -- Decide whether to hand the caller a clock guard.
  | .waiting => true -- No completion is expected from a live periodic job.
  | _ => false -- A completed job cannot advance the epoch.

-- A refused timer must not reach the caller as a usable engine.
theorem refuses : admit .failed = false ∧ admit .ended = false := by -- Neither completion supplies future ticks.
  exact ⟨rfl, rfl⟩ -- Refusal and early termination both stop startup.

-- Startup must not wait for the worker to run an accepted job.
theorem queued : admit .waiting = true := by -- An outstanding handle is enough.
  rfl -- The caller can own the guard now.

def ticking (job : Start) (owners : Nat) : Bool := admit job && decide (owners > 0) -- Stop with the last owner.

-- An accepted timer cannot remain scheduled after all engine owners release it.
theorem released (job : Start) : ticking job 0 = false := by -- No guard remains.
  cases job <;> rfl -- The last release stops every accepted job.

end LensClockAdmission -- Admission requires an outstanding timer that stops with its last owner.
