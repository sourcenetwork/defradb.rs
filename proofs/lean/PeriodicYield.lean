-- Rust: crates/foundation/workers/src/worker/timers.rs, every and sleep.
-- The worker measures whole microseconds. If no tick separates two callbacks,
-- a finished job must give its worker a turn before another one can start.
namespace PeriodicYield -- Model the handoff after a completed callback.

def handoff (nanos : Nat) : Bool := decide (nanos / 1000 = 0) -- Sub-tick sleeps are ready immediately.

-- A period below one microsecond always requires a scheduling turn.
theorem subTick (n : Nat) (h : n < 1000) : handoff n = true := by -- Include zero as well as fractional ticks.
  unfold handoff -- Inspect the worker's whole tick count.
  rw [Nat.div_eq_of_lt h] -- No tick elapsed.
  rfl -- The job must yield.

-- Representable periods keep their ordinary timer delay.
theorem timed (n : Nat) (h : 1000 ≤ n) : handoff n = false := by -- A positive tick already has a timer.
  unfold handoff -- Reduce the decision to integer division.
  apply decide_eq_false -- A positive number of ticks cannot be zero.
  omega -- One thousand nanoseconds suffice.

end PeriodicYield -- Native tests bound the first and second polls.
