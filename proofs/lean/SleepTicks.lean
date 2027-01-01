/-!
A worker arms a sleep at a whole-microsecond reading. The duration may end
between ticks or beyond the last representable time. The worker must never
wake early by discarding a fraction or by wrapping the deadline.

Rust: crates/foundation/workers/src/worker/timers.rs sleep, Sleep::poll
Rust: crates/foundation/workers/src/worker/mod.rs deadline_ticks
Rust: crates/foundation/workers/src/pool/deadline.rs delay_on
-/
namespace SleepTicks -- Times are nonnegative; a clock tick is 1000 nanoseconds.

def ticks (ns : Nat) := (ns + 999) / 1000 -- Round the wait up to the first whole tick.
def due (start ns limit : Nat) := min limit (start + ticks ns) -- Saturate at the last clock reading.

-- The tick chosen for a relative wait covers the requested duration.
theorem covers (ns : Nat) : ns ≤ ticks ns * 1000 := by -- A fractional tick cannot be dropped.
  unfold ticks -- Expose the ceiling division.
  omega -- The discarded remainder is at most 999.

-- The chosen tick is the first one that covers the wait.
theorem first (ns earlier : Nat) (h : earlier < ticks ns) : earlier * 1000 < ns := by -- Rule out any earlier tick.
  unfold ticks at h -- Compare the earlier tick with the rounded count.
  omega -- Only a strictly shorter wait fits.

-- A bounded clock cannot go backwards or wrap when the wait is too large.
theorem bounded (start ns limit : Nat) (h : start ≤ limit) : start ≤ due start ns limit ∧ due start ns limit ≤ limit := by -- Start on the clock.
  unfold due -- Both the cap and the true deadline are at least the start.
  omega -- The smaller value is still in range.

end SleepTicks -- Native tests also check readiness at the final tick.
